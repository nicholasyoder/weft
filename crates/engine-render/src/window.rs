use std::sync::Arc;
use std::time::Instant;

use crate::error::RenderError;
use crate::gpu::{self, GraphicsCore, RenderContext};
use crate::timing::{CpuTimes, FrameTiming};

/// Live windowed presentation: acquires a swapchain frame, draws into it via
/// the shared `RenderContext`, and presents — no CPU pixel readback at all,
/// unlike `render_scene`/`render_scene_with_context`'s offscreen path. That
/// (not just context reuse) is the perf-relevant difference for a real-time
/// loop.
pub struct WindowRenderer {
    ctx: RenderContext,
    surface: wgpu::Surface<'static>,
    surface_format: wgpu::TextureFormat,
    width: u32,
    height: u32,
    /// The last acquire found the surface lost and reconfigured it; a
    /// second loss in a row is an error, not another skipped frame.
    lost: bool,
}

impl WindowRenderer {
    pub fn new(
        window: Arc<winit::window::Window>,
        width: u32,
        height: u32,
        backends: wgpu::Backends,
    ) -> Result<Self, RenderError> {
        let (core, surface) = GraphicsCore::new_windowed(window, backends)?;
        let caps = surface.get_capabilities(&core.adapter);
        let surface_format = caps
            .formats
            .iter()
            .copied()
            .find(|f| f.is_srgb())
            .or_else(|| caps.formats.first().copied())
            .ok_or_else(|| {
                RenderError::SurfaceCreateFailed(
                    "the window surface supports no texture formats on this GPU adapter".into(),
                )
            })?;
        gpu::check_size(&core.device, width, height)?;
        let ctx = RenderContext::from_core(core)?;

        let mut renderer = Self {
            ctx,
            surface,
            surface_format,
            width,
            height,
            lost: false,
        };
        renderer.configure_surface();
        Ok(renderer)
    }

    fn configure_surface(&mut self) {
        self.surface.configure(
            self.ctx.device(),
            &wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                format: self.surface_format,
                color_space: wgpu::SurfaceColorSpace::Auto,
                width: self.width.max(1),
                height: self.height.max(1),
                present_mode: wgpu::PresentMode::Fifo,
                alpha_mode: wgpu::CompositeAlphaMode::Auto,
                view_formats: vec![],
                desired_maximum_frame_latency: 2,
            },
        );
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.width = width;
        self.height = height;
        // A size past the GPU's limit can't be configured; the next
        // `render` reports it (`RENDER_INVALID_SIZE`).
        if gpu::check_size(self.ctx.device(), width, height).is_ok() {
            self.configure_surface();
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// The times of the frames whose GPU work has finished since the last
    /// call, oldest first (ADR-0075): a frame's GPU times arrive a frame
    /// or two after it's presented, and this never waits for them. A frame
    /// skipped (an occluded or outdated surface) has none.
    pub fn take_frame_timings(&mut self) -> Vec<FrameTiming> {
        self.ctx.collect_timings()
    }

    /// Times frames on the GPU, or stops ([`RenderContext::set_gpu_timing`]).
    pub fn set_gpu_timing(&mut self, enabled: bool) {
        self.ctx.set_gpu_timing(enabled);
    }

    /// The time of the worlds the next frames draw, which the wind follows
    /// ([`RenderContext::set_sim_time`]).
    pub fn set_sim_time(&mut self, seconds: f64) {
        self.ctx.set_sim_time(seconds);
    }

    /// What the worlds' fluids are ([`RenderContext::set_fluids`]).
    pub fn set_fluids(&mut self, fluids: engine_core::Fluids) {
        self.ctx.set_fluids(fluids);
    }

    /// Scales the screen sizes levels of detail are chosen by
    /// ([`RenderContext::set_detail`]).
    pub fn set_detail(&mut self, detail: crate::Detail) -> Result<(), RenderError> {
        self.ctx.set_detail(detail)
    }

    /// What GPU times come from ([`RenderContext::gpu_timestamps`]).
    pub fn gpu_timestamps(&self) -> Option<&'static str> {
        self.ctx.gpu_timestamps()
    }

    /// Extracts the camera/drawables from `world` exactly like
    /// `render_scene` does, draws into the next surface frame, and presents.
    /// `Timeout`/`Occluded` (transient — e.g. a minimized window) are
    /// treated as "skip this frame," not an error. `Outdated` (a resize
    /// racing the acquire) reconfigures the surface and skips the frame;
    /// so does `Lost`, once — lost again on the next frame, it's an error.
    /// Anything else that isn't a clean acquire is surfaced as a
    /// `RenderError` rather than silently swallowed.
    pub fn render(
        &mut self,
        world: &hecs::World,
        assets_dir: &std::path::Path,
        environment: engine_core::EnvironmentSettings,
    ) -> Result<(), RenderError> {
        let (faults, device) = self.ctx.faults_and_device();
        faults.guard(&device, || {
            self.render_frame(world, assets_dir, environment)
        })
    }

    fn render_frame(
        &mut self,
        world: &hecs::World,
        assets_dir: &std::path::Path,
        environment: engine_core::EnvironmentSettings,
    ) -> Result<(), RenderError> {
        gpu::check_size(self.ctx.device(), self.width, self.height)?;
        let start = Instant::now();
        let mut since = start;
        let surface_texture = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) => t,
            wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Outdated => {
                self.configure_surface();
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Lost if !self.lost => {
                self.lost = true;
                self.configure_surface();
                return Ok(());
            }
            other => {
                return Err(RenderError::SurfaceAcquireFailed(format!("{other:?}")));
            }
        };
        self.lost = false;
        let mut cpu = CpuTimes {
            acquire: Some(gpu::lap(&mut since)),
            ..CpuTimes::default()
        };
        let view = surface_texture
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let (command_buffer, pending) = gpu::draw_to_surface(
            &mut self.ctx,
            world,
            &view,
            self.surface_format,
            self.width,
            self.height,
            assets_dir,
            environment,
            (&mut cpu, &mut since),
        )?;
        self.ctx.queue().submit(std::iter::once(command_buffer));
        self.ctx.queue().present(surface_texture);
        cpu.submit = gpu::lap(&mut since);
        cpu.total = since.duration_since(start).as_secs_f64() * 1e3;
        self.ctx.frame_submitted(pending, cpu);
        Ok(())
    }
}
