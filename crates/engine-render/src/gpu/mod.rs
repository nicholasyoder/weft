mod ambient_occlusion;
mod clusters;
mod combustion;
mod core;
mod cull;
mod extract;
mod faults;
mod fire_solids;
mod fluids;
mod frame;
mod lighting;
mod liquid;
mod liquid_draw;
mod live_cache;
mod optics;
mod particles_gpu;
mod pipelines;
mod post;
mod probes;
mod queue;
mod resources;
mod ribbons;
mod rivers;
mod see_through;
mod shadows;
mod sky;
mod steps;
mod streams;
#[cfg(test)]
mod test_support;
mod timing;
mod ui;
mod uniforms;
mod view_models;
mod water;

use std::num::NonZeroUsize;
use std::path::Path;
use std::time::Instant;

pub use self::combustion::FireStats;
use self::core::supported_msaa_counts;
use self::extract::extract_scene;
pub(crate) use self::faults::GpuFaults;
use self::lighting::{IblResources, LightingBindings};
pub use self::liquid::LiquidStats;
use self::particles_gpu::ParticleResources;
use self::pipelines::PipelineCache;
use self::post::PostResources;
use self::probes::ProbeResources;
pub(crate) use self::resources::{bc7_format, level_layout, rgba_format};
use self::resources::{copy_out, AssetCaches, SharedResources};
pub use self::rivers::LiveWaterGrid;
use self::shadows::ShadowResources;
use self::sky::SkyResources;
pub(crate) use self::timing::lap;
use self::timing::GpuTimer;
pub(crate) use self::timing::Pending;
use self::ui::UiResources;
use crate::batch::{DrawBuffers, RenderStats};
use crate::drawables::DrawableCache;
use crate::error::RenderError;
use crate::terrain::TerrainGpu;
use crate::timing::{CpuTimes, FrameTiming};
use engine_core::EnvironmentSettings;

pub(crate) use self::core::GraphicsCore;
pub use self::fluids::MAX_DECALS;
pub(crate) use self::lighting::MAX_LIGHTS;
pub use self::probes::MAX_LIGHT_PROBES;
pub(crate) use self::queue::GpuQueue;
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

/// Fixed capacity for the font and particle-texture caches, of which a
/// scene has a handful: it bounds long-running `engine play`/`--watch`
/// sessions with hot-reloaded assets. Meshes' and materials' caches grow
/// with the scene instead (`live_cache`, ADR-0132).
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
    /// GPU-driven culling (ADR-0085), when the device can draw that way
    /// and it's on (`set_gpu_culling`); `None` culls on the CPU.
    cull: Option<cull::GpuCull>,
    gpu_culling: bool,
    /// Whether lights and decals are found by cluster (`set_clustering`).
    clustering: bool,
    /// Whether magnified `Optic` lenses with `OpticMode::PictureInPicture`
    /// render a secondary PiP pass (`set_optic_pip`); `false` falls back to
    /// single-pass `FovZoom` without modifying scene components.
    optic_pip: bool,
    /// What the scene's fluids are (`set_fluids`, ADR-0110).
    fluids: engine_core::Fluids,
    /// Whether the last frame was culled on the GPU (`None` before one).
    culled_on_gpu: Option<bool>,
    /// Whether the main pass draws cutouts and crossfades depth first
    /// (`set_depth_prepass`).
    depth_prepass: bool,
    /// The factor on the camera's screen sizes (`set_detail`, ADR-0092).
    detail: crate::Detail,
    /// Alternate viewpoint (`set_camera`, ADR-0093): `None` uses the scene's
    /// single `Camera` entity.
    camera: Option<crate::RenderCamera>,
    /// The sim's time, in seconds, of the world the next frame draws: what
    /// the wind's motion follows (ADR-0082). 0 until set.
    sim_time: f64,
    /// The last frame's times, offscreen (ADR-0075).
    last_timing: Option<FrameTiming>,
    /// How many shadow targets the last frame had, timed or not.
    shadow_targets: usize,
    /// Timestamp queries around and inside the frame's passes.
    timer: GpuTimer,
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
    /// Dedicated particle uniform/bind-group state for the PiP optic pass.
    optic_particles: ParticleResources,
    /// Live water (ADR-0116), and boxes of liquid (ADR-0117).
    rivers: rivers::Rivers,
    liquids: liquid::Liquids,
    /// What burns (ADR-0130).
    fires: combustion::Fires,
    /// What's drawn over the opaque scene (ADR-0107).
    see_through: see_through::SeeThrough,
    /// See-through state for the PiP optic pass (built lazily on first use).
    optic_see_through: see_through::SeeThrough,
    /// Optical sights and cached PiP target.
    optics: optics::OpticResources,
    /// The view models' draw buffers (ADR-0122).
    view_model_draws: Option<DrawBuffers>,
    /// What the see-through meshes and the view models add to
    /// `stats.main`, kept apart since the GPU's counts replace those.
    apart_stats: crate::batch::PassStats,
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
        let optic_particles = ParticleResources::new(device);
        let optics = optics::OpticResources::new(device);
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
            cull: cull::GpuCull::supported(device).then(|| cull::GpuCull::new(device)),
            gpu_culling: true,
            clustering: true,
            optic_pip: true,
            fluids: engine_core::Fluids::default(),
            culled_on_gpu: None,
            depth_prepass: true,
            detail: crate::Detail::default(),
            camera: None,
            sim_time: 0.0,
            last_timing: None,
            shadow_targets: 0,
            timer: GpuTimer::new(device, queue),
            msaa_supported: supported_msaa_counts(&core.adapter, device),
            assets: AssetCaches::new(queue),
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
            optic_particles,
            rivers: rivers::Rivers::default(),
            liquids: liquid::Liquids::default(),
            fires: combustion::Fires::default(),
            see_through: see_through::SeeThrough::default(),
            optic_see_through: see_through::SeeThrough::default(),
            optics,
            view_model_draws: None,
            apart_stats: crate::batch::PassStats::default(),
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

    /// The last offscreen frame's CPU and GPU times (ADR-0075).
    pub fn last_timing(&self) -> Option<&FrameTiming> {
        self.last_timing.as_ref()
    }

    /// Times this context's frames on the GPU with timestamp queries, or
    /// stops (ADR-0075). On by default, where the adapter can.
    pub fn set_gpu_timing(&mut self, enabled: bool) {
        self.timer.set_enabled(enabled);
    }

    /// Sets the sim's time, in seconds, of the worlds the next frames draw
    /// (ADR-0082): the wind's motion follows it, so a frame is a pure
    /// function of the world and its time. `tick × dt` of the `Sim` the
    /// world is from; 0 until set.
    pub fn set_sim_time(&mut self, seconds: f64) {
        self.sim_time = seconds;
    }

    /// Scales every screen size the camera's levels of detail are chosen
    /// by (ADR-XXXX): meshes', impostors', terrain chunks' and scatter
    /// cells'. `Detail::Scale(1.0)`, the default, draws what the importer
    /// budgeted for. `RENDER_INVALID_DETAIL` for a scale that isn't finite
    /// and positive.
    pub fn set_detail(&mut self, detail: crate::Detail) -> Result<(), RenderError> {
        self.detail = detail.validate()?;
        Ok(())
    }

    /// The detail setting (`set_detail`).
    pub fn detail(&self) -> crate::Detail {
        self.detail
    }

    /// Sets an alternate viewpoint for subsequent frames (ADR-0093): a named
    /// `Camera` entity or an explicit position/target override, without
    /// mutating the world. `None` restores the scene's single `Camera`.
    pub fn set_camera(&mut self, camera: Option<crate::RenderCamera>) -> Result<(), RenderError> {
        if let Some(ref cam) = camera {
            cam.validate()?;
        }
        if self.camera != camera {
            self.camera = camera;
            self.forget_views();
        }
        Ok(())
    }

    /// The active camera override (`set_camera`).
    pub fn camera(&self) -> Option<&crate::RenderCamera> {
        self.camera.as_ref()
    }

    /// What this context's GPU times come from: `"passes"`, `"sections"`
    /// (also inside the main pass), or `None` when GPU timing is off or
    /// the adapter has no timestamp queries
    /// ([`crate::RenderTiming::gpu_timestamps`]).
    pub fn gpu_timestamps(&self) -> Option<&'static str> {
        self.timer.source()
    }

    /// Culls on the GPU (ADR-0085), the default where the device can, or
    /// on the CPU. Both draw the same frame; the GPU's levels of detail
    /// can differ from the CPU's for a crossfade's weight right at a
    /// rounding step. Forgets what the shadow layers hold.
    pub fn set_gpu_culling(&mut self, on: bool) {
        self.gpu_culling = on;
        self.forget_views();
    }

    /// [`check_size`] of this device.
    pub(crate) fn check_size(&self, width: u32, height: u32) -> Result<(), RenderError> {
        check_size(&self.core.device, width, height)
    }

    /// The profiles the worlds' decals and drops name (ADR-0110): a sim's
    /// `Fluids`. The built-in ones until set.
    pub fn set_fluids(&mut self, fluids: engine_core::Fluids) {
        self.fluids = fluids;
    }

    /// Finds the lights and decals that reach each fragment by cluster
    /// (ADR-0109), the default, or has every fragment look at all of them.
    /// Both draw the same frame, to the last bits of a float: the second is
    /// what the first is checked against.
    pub fn set_clustering(&mut self, on: bool) {
        self.clustering = on;
    }

    /// Enables or disables Picture-in-Picture dual-render for magnified `Optic`
    /// scopes (default `true`). When `false`, PiP scopes fall back to
    /// single-pass `FovZoom` without modifying scene components.
    pub fn set_optic_pip(&mut self, enabled: bool) {
        self.optic_pip = enabled;
    }

    /// Whether Picture-in-Picture dual-render is enabled for magnified optics.
    pub fn optic_pip(&self) -> bool {
        self.optic_pip
    }

    /// Draws the main pass's cutouts and crossfades depth first, then
    /// shades only the samples they left in front (ADR-0085): the default.
    /// Off, they're shaded as they're drawn and tested after. Both draw
    /// the same frame but for a sample where two surfaces meet at one
    /// depth.
    pub fn set_depth_prepass(&mut self, on: bool) {
        self.depth_prepass = on;
    }

    /// Uploads BC7-compressed textures as they're stored (ADR-0106), the
    /// default where the device can, or decoded to RGBA8, as on one that
    /// can't: the same texels, in four times the memory. Applies to
    /// textures not yet loaded, so set it before the first frame.
    pub fn set_texture_compression(&mut self, on: bool) {
        self.core.queue.set_block_compression(on);
    }

    /// Whether BC7 textures are uploaded as they're stored.
    pub fn texture_compression(&self) -> bool {
        self.core.queue.block_compression()
    }

    /// Whether the last frame was culled on the GPU: a frame too large for
    /// its buffers' bindings is culled on the CPU instead.
    pub fn last_culled_on_gpu(&self) -> bool {
        self.culled_on_gpu == Some(true)
    }

    /// Whether frames are culled on the GPU (`set_gpu_culling`, and the
    /// device can).
    pub fn gpu_culling(&self) -> bool {
        self.gpu_culling && self.cull.is_some()
    }

    /// Reads what the GPU's culling counted for the frame just drawn
    /// (ADR-0085) into the stats, when it culled it: the camera's and the
    /// shadow views' counts, and which shadow views it drew, whose GPU
    /// times (`gpu`) are then left out like a kept layer's.
    fn read_culled_stats(
        &mut self,
        gpu: Option<&mut crate::timing::GpuTimes>,
    ) -> Result<(), RenderError> {
        let Some(cull) = self.cull.as_mut() else {
            return Ok(());
        };
        cull.want_stats = false;
        let Some(culled) = cull.read_stats(&self.core.device)? else {
            return Ok(());
        };
        self.stats.main = culled.main;
        self.stats.main.add(&self.apart_stats);
        self.stats.shadow = culled.shadow;
        self.shadows.passes_drawn = culled.shadow_drawn.iter().filter(|&&d| d).count() as u32;
        if let Some(gpu) = gpu {
            for (time, drawn) in gpu.shadow_views.iter_mut().zip(&culled.shadow_drawn) {
                if let (false, Some(t)) = (drawn, *time) {
                    gpu.shadow -= t;
                    *time = None;
                }
            }
        }
        Ok(())
    }

    /// Forgets what each view saw and what each shadow layer holds, as a
    /// camera that moved would (ADR-0075): the next frame culls every view
    /// and draws every shadow view again. Changes nothing drawn.
    pub fn forget_views(&mut self) {
        self.drawable_cache.views.clear();
        self.shadows.forget_layers();
        self.rivers.again = true;
        self.fires.again = true;
    }

    /// What the last frame's liquids in three dimensions held, the foot of
    /// live water's fall first and then each `LiquidBox` (ADR-0117): read
    /// back from the GPU and waited for.
    pub fn measure_liquids(&self) -> Result<Vec<LiquidStats>, RenderError> {
        let gpu = (&self.core.device, &self.core.queue);
        let mut out: Vec<_> = self.rivers.measure(gpu.0, gpu.1)?.into_iter().collect();
        out.extend(self.liquids.measure(gpu.0, gpu.1)?);
        Ok(out)
    }

    /// What the last frame's fires held that were awake, by entity (ADR-0130): read back
    /// from the GPU and waited for.
    pub fn measure_fires(&self) -> Result<Vec<FireStats>, RenderError> {
        self.fires
            .measure(&self.core.device, &self.core.queue, None)
    }

    /// The same of the part of each that's from `low` to `high` in the
    /// world.
    pub fn measure_fires_in(
        &self,
        low: glam::Vec3,
        high: glam::Vec3,
    ) -> Result<Vec<FireStats>, RenderError> {
        self.fires
            .measure(&self.core.device, &self.core.queue, Some([low, high]))
    }

    /// The coarsest grid of the last frame's live water, with what the finer
    /// ones found in it (ADR-0116): read back from the GPU and waited for.
    /// `None` without any.
    pub fn measure_live_water(&self) -> Result<Option<LiveWaterGrid>, RenderError> {
        self.rivers
            .measure_grid(&self.core.device, &self.core.queue)
    }

    /// A window's frame was submitted: its CPU times, and its timestamps
    /// to read when the GPU is done (`collect_timings`).
    pub(crate) fn frame_submitted(&mut self, pending: Option<Pending>, cpu: CpuTimes) {
        self.timer.submitted(pending, cpu);
    }

    /// A window's frames whose GPU work has finished since the last call,
    /// oldest first. Doesn't wait.
    pub(crate) fn collect_timings(&mut self) -> Vec<FrameTiming> {
        self.timer.collect(&self.core.device)
    }

    pub(crate) fn device(&self) -> &wgpu::Device {
        &self.core.device
    }

    pub(crate) fn queue(&self) -> &GpuQueue {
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
    let mut cpu = CpuTimes::default();
    let start = Instant::now();
    let mut since = start;
    let mut scene = extract_scene(
        world,
        width,
        height,
        environment,
        &mut ctx.drawable_cache,
        &mut ctx.terrain.geometries,
        Some(assets_dir),
        ctx.camera.as_ref(),
    )?;
    scene.lod_scale *= ctx.detail.factor(height);
    fluids::extract(world, &ctx.fluids, ctx.sim_time, &mut scene)?;
    cpu.extract = lap(&mut since);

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
    ctx.timer.begin_frame();
    // The GPU's counts (ADR-0085) come back with the image.
    if let Some(cull) = ctx.cull.as_mut() {
        cull.want_stats = true;
    }
    ctx.draw(
        &mut encoder,
        &mut scene,
        &color_view,
        COLOR_FORMAT,
        width,
        height,
        assets_dir,
        (&mut cpu, &mut since),
    )?;
    let readback = copy_out(
        &ctx.core.device,
        &mut encoder,
        &color_texture,
        width,
        height,
    );
    let pending = ctx.timer.finish(&mut encoder, ctx.shadow_targets);
    ctx.core.queue.submit(std::iter::once(encoder.finish()));
    cpu.submit = lap(&mut since);
    let image = readback.read(&ctx.core.device)?;
    check_drawn(&image)?;
    cpu.readback = Some(lap(&mut since));
    cpu.total = since.duration_since(start).as_secs_f64() * 1e3;
    let mut gpu = match pending {
        Some(pending) => Some(ctx.timer.read(&ctx.core.device, pending)?),
        None => None,
    };
    ctx.read_culled_stats(gpu.as_mut())?;
    ctx.last_timing = Some(FrameTiming { cpu, gpu });
    Ok(image)
}

/// `RENDER_DEVICE_LOST` for a frame the GPU never drew. The tone-map pass
/// writes an alpha of 1 over every pixel and nothing after it lowers one,
/// so a pixel with less came back from a submission the driver dropped:
/// a ring reset after another job ran too long (ADR-0079) gave frames of
/// all zeros, alpha too, with no error from wgpu.
fn check_drawn(image: &image::RgbaImage) -> Result<(), RenderError> {
    match image.pixels().position(|p| p.0[3] != u8::MAX) {
        None => Ok(()),
        Some(i) => {
            let (x, y) = (i as u32 % image.width(), i as u32 / image.width());
            Err(RenderError::DeviceLost(format!(
                "the frame came back undrawn (pixel {x},{y} has alpha {}): the GPU dropped its work, \
                 most likely in a driver reset",
                image.get_pixel(x, y).0[3]
            )))
        }
    }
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

/// Records a frame into `color_view`, returning its commands and, when
/// it's timed on the GPU, its timestamps to read once it's submitted
/// (`RenderContext::frame_submitted`). Its CPU times go into `cpu` from
/// `since`.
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
    (cpu, since): (&mut CpuTimes, &mut Instant),
) -> Result<(wgpu::CommandBuffer, Option<Pending>), RenderError> {
    let mut scene = extract_scene(
        world,
        width,
        height,
        environment,
        &mut ctx.drawable_cache,
        &mut ctx.terrain.geometries,
        Some(assets_dir),
        ctx.camera.as_ref(),
    )?;
    scene.lod_scale *= ctx.detail.factor(height);
    fluids::extract(world, &ctx.fluids, ctx.sim_time, &mut scene)?;
    cpu.extract = lap(since);
    let mut encoder = ctx
        .core
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("weft-window-render-encoder"),
        });
    ctx.timer.begin_frame();
    ctx.draw(
        &mut encoder,
        &mut scene,
        color_view,
        color_format,
        width,
        height,
        assets_dir,
        (cpu, since),
    )?;
    let pending = ctx.timer.finish(&mut encoder, ctx.shadow_targets);
    Ok((encoder.finish(), pending))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> RenderContext {
        RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap()
    }

    #[test]
    fn a_frame_with_any_pixel_not_opaque_was_never_drawn() {
        let drawn = image::RgbaImage::from_pixel(4, 3, image::Rgba([0, 0, 0, 255]));
        assert!(check_drawn(&drawn).is_ok());
        let undrawn = image::RgbaImage::new(4, 3);
        let err = check_drawn(&undrawn).unwrap_err();
        assert_eq!(err.code(), "RENDER_DEVICE_LOST");
        let mut one = drawn.clone();
        one.put_pixel(2, 1, image::Rgba([10, 20, 30, 0]));
        let err = check_drawn(&one).unwrap_err();
        assert!(err.to_string().contains("pixel 2,1"), "{err}");
    }

    #[test]
    fn a_texture_larger_than_an_upload_chunk_lands_whole_in_bounded_submissions() {
        let ctx = context();
        let (device, queue) = (&ctx.core.device, &ctx.core.queue);
        // 2048 x 2600 RGBA8 is 20.3 MB: two bands, each submitted apart.
        let (width, height) = (2048u32, 2600u32);
        let pixels: Vec<u8> = (0..width * height)
            .flat_map(|i| {
                let (x, y) = (i % width, i / width);
                [x as u8, (x >> 8) as u8 ^ y as u8, (y >> 8) as u8, 255]
            })
            .collect();
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("weft-test-banded"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let before = queue.stats();
        queue.write_texture(
            texture.as_image_copy(),
            &pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * width),
                rows_per_image: Some(height),
            },
            size,
        );
        let mut encoder = device.create_command_encoder(&Default::default());
        let readback = copy_out(device, &mut encoder, &texture, width, height);
        queue.submit(std::iter::once(encoder.finish()));
        let image = readback.read(device).unwrap();
        assert!(image.as_raw() == &pixels, "the bands didn't land in place");
        let after = queue.stats();
        assert!(after.chunks > before.chunks, "{after:?}");
        assert!(after.largest <= queue::UPLOAD_CHUNK, "{after:?}");
    }

    #[test]
    fn a_buffer_made_through_the_queue_holds_its_contents_padded_to_a_word() {
        let ctx = context();
        let (device, queue) = (&ctx.core.device, &ctx.core.queue);
        let contents: Vec<u8> = (1..=10).collect();
        let buffer = queue.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("weft-test-odd"),
            contents: &contents,
            usage: wgpu::BufferUsages::COPY_SRC,
        });
        assert_eq!(buffer.size(), 12);
        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-test-odd-read"),
            size: 12,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(&buffer, 0, &read, 0, 12);
        queue.submit(std::iter::once(encoder.finish()));
        let bytes = resources::map_readback(device, &read).unwrap();
        assert_eq!(bytes[..10], contents[..]);
        assert_eq!(bytes[10..], [0, 0]);
    }

    fn timed_context() -> RenderContext {
        context()
    }

    fn untimed_context() -> RenderContext {
        let mut ctx = context();
        ctx.set_gpu_timing(false);
        ctx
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
    fn a_frame_is_timed_on_the_cpu_and_on_the_gpu_when_asked_and_the_adapter_can() {
        let mut ctx = timed_context();
        let timed = render(&mut ctx).unwrap();
        let timing = ctx.last_timing().unwrap().clone();
        assert!(timing.cpu.total > 0.0);
        assert!(timing.cpu.readback.is_some() && timing.cpu.acquire.is_none());
        assert_eq!(timing.gpu.is_some(), ctx.gpu_timestamps().is_some());
        if let Some(gpu) = &timing.gpu {
            assert!(gpu.frame >= gpu.main, "{gpu:?}");
            assert_eq!(gpu.ui, None);
        }

        // Without timestamp queries, or not asked: no GPU times, the same
        // pixels.
        let mut unsupported = timed_context();
        unsupported.timer = GpuTimer::without_queries();
        unsupported.set_gpu_timing(true);
        for mut untimed in [unsupported, untimed_context()] {
            assert_eq!(untimed.gpu_timestamps(), None);
            let pixels = render(&mut untimed).unwrap();
            let timing = untimed.last_timing().unwrap();
            assert!(timing.gpu.is_none());
            assert!(timing.cpu.total > 0.0);
            assert_eq!(pixels, timed);
        }
    }

    #[test]
    fn forgetting_the_views_redraws_every_shadow_view_and_changes_nothing_drawn() {
        let mut ctx = timed_context();
        let mut world = hecs::World::new();
        world.spawn(test_support::camera_at(glam::Vec3::new(0.0, 2.0, 5.0)));
        world.spawn(test_support::sun());
        world.spawn(test_support::cube_at(glam::Vec3::ZERO));
        let frame = |ctx: &mut RenderContext| {
            let env = EnvironmentSettings::default();
            let image =
                render_scene_with_context(ctx, &world, 32, 32, Path::new("assets"), env).unwrap();
            (image, ctx.last_stats(), ctx.last_timing().unwrap().clone())
        };
        let (first, stats, _) = frame(&mut ctx);
        assert_eq!(stats.shadow.views, 4);
        // Unchanged, the shadow layers hold their depth and aren't drawn.
        let (still, still_stats, timing) = frame(&mut ctx);
        if let Some(gpu) = &timing.gpu {
            assert_eq!(gpu.shadow_views, vec![None; 4]);
        }
        ctx.forget_views();
        let (moved, moved_stats, timing) = frame(&mut ctx);
        if let Some(gpu) = &timing.gpu {
            assert!(gpu.shadow_views.iter().all(Option::is_some), "{gpu:?}");
        }
        assert_eq!((&still, &moved), (&first, &first));
        assert_eq!((still_stats, moved_stats), (stats, stats));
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
