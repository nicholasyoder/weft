mod core;
mod extract;
mod faults;
mod frame;
mod lighting;
mod particles_gpu;
mod pipelines;
mod post;
mod probes;
mod resources;
mod shadows;
mod sky;
#[cfg(test)]
mod test_support;
mod ui;
mod uniforms;

use std::num::NonZeroUsize;
use std::path::Path;

use self::core::supported_msaa_counts;
use self::extract::extract_scene;
pub(crate) use self::faults::GpuFaults;
use self::lighting::{IblResources, LightingBindings};
use self::particles_gpu::ParticleResources;
use self::pipelines::PipelineCache;
use self::post::PostResources;
use self::probes::ProbeResources;
use self::resources::{read_back, AssetCaches, SharedResources};
use self::shadows::ShadowResources;
use self::sky::SkyResources;
use self::ui::UiResources;
use crate::batch::{DrawBuffers, RenderStats};
use crate::drawables::DrawableCache;
use crate::error::RenderError;
use crate::terrain::TerrainGpu;
use engine_core::EnvironmentSettings;

pub(crate) use self::core::GraphicsCore;
pub(crate) use self::lighting::MAX_LIGHTS;
pub use self::probes::MAX_LIGHT_PROBES;
pub use self::shadows::{LOCAL_SHADOW_SIZE, MAX_LOCAL_SHADOW_VIEWS, MAX_SINGLE_VIEW_CONE_DEGREES};

/// The offscreen output format `render_scene` reads back. The 3D passes
/// never write it directly — see `HDR_FORMAT`.
const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// The main pass's color target: linear scene radiance, unclamped, so
/// values above 1.0 survive until the tone-map pass maps them into the
/// output format (rendering design doc, step 1). `Rgba16Float` is
/// renderable, blendable, and sampleable in WebGPU core, so it needs no
/// optional feature — lavapipe included.
const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// Fixed capacity for the mesh/texture/skin/font caches below — bounds
/// long-running `engine play`/`--watch` sessions with hot-reloaded assets
/// (previously unbounded `HashMap`s, a real leak risk). Revisit if a real
/// workload needs tuning; no fixture today approaches this many distinct
/// live assets, so eviction never triggers in tests.
const CACHE_CAPACITY: NonZeroUsize = NonZeroUsize::new(256).unwrap();
/// Everything device-dependent, built once and reused across frames:
/// shaders, layouts and pipelines, size-keyed frame targets, and every
/// mesh, texture and sampler resource. Persisting this (instead of
/// rebuilding it on every call, as the pre-Phase-8 code did) is what makes
/// a real-time loop viable: mesh and texture uploads stop happening every
/// single frame.
///
/// Each subsystem owns its resources, in its own module, and takes the
/// device and queue (and whatever it shares with others) as arguments, so
/// a frame (`draw_with`) borrows each part separately.
pub struct RenderContext {
    // Rust drops struct fields in declaration order (top to bottom) — the
    // opposite of local-variable drop order (reverse declaration), which is
    // what the pre-Phase-8 single-function `render()` relied on implicitly
    // (device/instance declared first, so dropped last). `core` is
    // declared *last* here purely as a defensive precaution so every GPU
    // resource above (which depends on `core.device`) is still dropped
    // before it, matching that same safe ordering — not a confirmed fix for
    // any specific bug (the actual SIGSEGV root-caused during this phase
    // was the `set_object_name`/debug-labels issue fixed in
    // `make_instance`; see ADR-0010), just no reason to risk the opposite.
    /// What the last frames drew from, kept across frames (ADR-0058): the
    /// drawables, their GPU state, the frame's tables and each view's
    /// batches. Taken out of `self` while a frame draws from it.
    drawable_cache: DrawableCache,
    /// The frame's draw buffers (ADR-0055), grown and never shrunk (the
    /// light probes' captures have their own, `ProbeResources`).
    main_draws: Option<DrawBuffers>,
    /// What the last frame drew.
    stats: RenderStats,
    /// Which `Camera.msaa` sample counts this device can draw the main
    /// pass at (ADR-0032), checked before any pipeline is built for one.
    msaa_supported: Vec<u32>,
    shared: SharedResources,
    assets: AssetCaches,
    pipelines: PipelineCache,
    lighting: LightingBindings,
    shadows: ShadowResources,
    ibl: IblResources,
    probes: ProbeResources,
    /// Heightmap terrain (ADR-0070): its layout, shader, textures, chunk
    /// meshes and geometries.
    terrain: TerrainGpu,
    sky: SkyResources,
    particles: ParticleResources,
    post: PostResources,
    ui: UiResources,
    core: GraphicsCore,
}

impl RenderContext {
    pub fn new_headless(backends: wgpu::Backends) -> Result<Self, RenderError> {
        Self::from_core(GraphicsCore::new_headless(backends)?)
    }

    pub(crate) fn from_core(core: GraphicsCore) -> Result<Self, RenderError> {
        let (faults, device) = (core.faults.clone(), core.device.clone());
        faults.guard(&device, move || Self::build(core))
    }

    fn build(core: GraphicsCore) -> Result<Self, RenderError> {
        let device = &core.device;
        let queue = &core.queue;
        let shared = SharedResources::new(device, queue);
        let shadows = ShadowResources::new(device);
        let ibl = IblResources::new(device, queue);
        let probes = ProbeResources::new(device);
        let lighting = LightingBindings::new(device, &shadows, &ibl, &probes);
        let sky = SkyResources::new(device);
        let particles = ParticleResources::new(device);
        let pipelines = PipelineCache::new(
            device,
            &shared,
            &lighting.layout,
            &sky.bind_group_layout,
            &particles.bind_group_layout,
        );
        Ok(Self {
            drawable_cache: DrawableCache::default(),
            main_draws: None,
            stats: RenderStats::default(),
            msaa_supported: supported_msaa_counts(&core.adapter, device),
            assets: AssetCaches::new(device),
            terrain: TerrainGpu::new(device, &shared.draw_layout, &lighting.layout),
            post: PostResources::new(device),
            ui: UiResources::new(device, queue, &shared.texture_layout)?,
            shared,
            pipelines,
            lighting,
            shadows,
            ibl,
            probes,
            sky,
            particles,
            core,
        })
    }

    /// The `Camera.msaa` sample counts this context's adapter can render
    /// the main pass at (ADR-0032). Always includes 1 and 4.
    pub fn supported_msaa(&self) -> &[u32] {
        &self.msaa_supported
    }

    /// What the last frame drew (ADR-0055): mesh draw calls, instances and
    /// culled drawables, per kind of pass.
    pub fn last_stats(&self) -> RenderStats {
        self.stats
    }

    pub(crate) fn device(&self) -> &wgpu::Device {
        &self.core.device
    }

    pub(crate) fn queue(&self) -> &wgpu::Queue {
        &self.core.queue
    }

    /// What [`GpuFaults::guard`] needs, for a caller that can't lend the
    /// whole context to it.
    pub(crate) fn faults_and_device(&self) -> (GpuFaults, wgpu::Device) {
        (self.core.faults.clone(), self.core.device.clone())
    }

    /// Runs `work` with this context's GPU faults turned into errors
    /// ([`GpuFaults::guard`]).
    pub(crate) fn guard<T>(
        &mut self,
        work: impl FnOnce(&mut Self) -> Result<T, RenderError>,
    ) -> Result<T, RenderError> {
        let (faults, device) = self.faults_and_device();
        faults.guard(&device, || work(self))
    }
}

/// Renders `world` at `width`x`height` and returns the pixels. Builds a
/// fresh, one-shot `RenderContext` every call — the right tradeoff for a
/// single PNG export, but not for a real-time loop (see
/// `render_scene_with_context` / `WindowRenderer` for the persisted-context
/// path a live loop should use instead).
pub fn render_scene(
    world: &hecs::World,
    width: u32,
    height: u32,
    assets_dir: &Path,
    environment: EnvironmentSettings,
) -> Result<image::RgbaImage, RenderError> {
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN)?;
    render_scene_with_context(&mut ctx, world, width, height, assets_dir, environment)
}

/// Like `render_scene`, but reuses an existing `RenderContext` (device,
/// pipelines, mesh/texture caches) instead of building a new one — the path
/// a caller rendering many frames (a live loop, a batch of scenes) should
/// use. Not itself called by `WindowRenderer` — windowed presentation has
/// no CPU pixel readback at all (see `WindowRenderer::render`), which is
/// the actual perf-relevant difference; this fn's `read_back` stall is fine
/// once per `engine render` invocation, not fine per frame.
pub fn render_scene_with_context(
    ctx: &mut RenderContext,
    world: &hecs::World,
    width: u32,
    height: u32,
    assets_dir: &Path,
    environment: EnvironmentSettings,
) -> Result<image::RgbaImage, RenderError> {
    ctx.guard(|ctx| render_offscreen(ctx, world, width, height, assets_dir, environment))
}

fn render_offscreen(
    ctx: &mut RenderContext,
    world: &hecs::World,
    width: u32,
    height: u32,
    assets_dir: &Path,
    environment: EnvironmentSettings,
) -> Result<image::RgbaImage, RenderError> {
    check_size(&ctx.core.device, width, height)?;
    let scene = extract_scene(
        world,
        width,
        height,
        environment,
        &mut ctx.drawable_cache,
        &mut ctx.terrain.geometries,
        Some(assets_dir),
    )?;

    let color_texture = ctx.core.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("weft-color-target"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: COLOR_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let color_view = color_texture.create_view(&wgpu::TextureViewDescriptor::default());

    let mut encoder = ctx
        .core
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("weft-render-encoder"),
        });
    ctx.draw(
        &mut encoder,
        &scene,
        &color_view,
        COLOR_FORMAT,
        width,
        height,
        assets_dir,
    )?;
    read_back(
        &ctx.core.device,
        &ctx.core.queue,
        encoder,
        &color_texture,
        width,
        height,
    )
}

/// `RENDER_INVALID_SIZE` unless each side is from 1 to the device's
/// largest 2D texture: a zero side has no aspect ratio, and a target past
/// the limit can't be created.
pub(crate) fn check_size(
    device: &wgpu::Device,
    width: u32,
    height: u32,
) -> Result<(), RenderError> {
    let max = device.limits().max_texture_dimension_2d;
    if (1..=max).contains(&width) && (1..=max).contains(&height) {
        Ok(())
    } else {
        Err(RenderError::InvalidSize { width, height, max })
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_to_surface(
    ctx: &mut RenderContext,
    world: &hecs::World,
    color_view: &wgpu::TextureView,
    color_format: wgpu::TextureFormat,
    width: u32,
    height: u32,
    assets_dir: &Path,
    environment: EnvironmentSettings,
) -> Result<wgpu::CommandBuffer, RenderError> {
    let scene = extract_scene(
        world,
        width,
        height,
        environment,
        &mut ctx.drawable_cache,
        &mut ctx.terrain.geometries,
        Some(assets_dir),
    )?;
    let mut encoder = ctx
        .core
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("weft-window-render-encoder"),
        });
    ctx.draw(
        &mut encoder,
        &scene,
        color_view,
        color_format,
        width,
        height,
        assets_dir,
    )?;
    Ok(encoder.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> RenderContext {
        RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap()
    }

    fn render(ctx: &mut RenderContext) -> Result<image::RgbaImage, RenderError> {
        let mut world = hecs::World::new();
        world.spawn(test_support::camera_at(glam::Vec3::new(0.0, 0.0, 5.0)));
        render_scene_with_context(
            ctx,
            &world,
            16,
            16,
            Path::new("assets"),
            EnvironmentSettings::default(),
        )
    }

    #[test]
    fn a_gpu_error_nothing_checked_for_is_an_error_not_a_panic() {
        let mut ctx = context();
        let result = ctx.guard(|ctx| {
            // A buffer past every device's limit.
            let _ = ctx.device().create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: u64::MAX,
                usage: wgpu::BufferUsages::VERTEX,
                mapped_at_creation: false,
            });
            Ok(())
        });
        let error = result.unwrap_err();
        assert!(matches!(error, RenderError::GpuError(_)), "{error}");
        // Reported once; the context still draws.
        render(&mut ctx).unwrap();
    }

    #[test]
    fn a_lost_device_is_an_error_on_every_later_render() {
        let mut ctx = context();
        render(&mut ctx).unwrap();
        ctx.device().destroy();
        for _ in 0..2 {
            let error = render(&mut ctx).unwrap_err();
            assert_eq!(error.code(), "RENDER_DEVICE_LOST", "{error}");
        }
    }
}
