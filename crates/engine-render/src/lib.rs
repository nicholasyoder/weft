mod batch;
mod beam;
mod camera;
mod components;
mod detail;
mod drawables;
mod error;
mod gpu;
mod ibl;
pub mod mesh;
mod mipmap;
mod particles;
mod sequence;
mod sun;
mod sway;
mod terrain;
mod text;
mod timing;
mod window;

use std::path::Path;

use serde::Serialize;

pub use batch::{PassStats, RenderStats};
pub use beam::{beams_step, Beam};
pub use camera::{RenderCamera, CAMERA_OVERRIDE_LABEL};
pub use components::{
    AlphaMode, Camera, Impostor, Light, LightKind, LightProbe, LodLevel, Material, MeshKind,
    MeshLod, MeshRef, Text, Tonemap, ViewModel, DEFAULT_MSAA, DEFAULT_SHADOW_DISTANCE, LOD_FADE,
    LOD_MIN_RATIO, MAX_IMPOSTOR_VIEWS, MAX_LOD_LEVELS,
};
pub use detail::Detail;
pub use engine_core::{
    AmbientOcclusion, AmbientOcclusionQuality, Anchor, EnvironmentSettings, FocalPlane, Haze,
    HazeColor, HudQuad, Optic, OpticKind, OpticMode, ReticleKind, Sway, SwayPivot, ViewportSize,
    Wind, DEFAULT_OPTIC_RESOLUTION, MAX_OPTIC_MAGNIFICATION, MAX_OPTIC_RESOLUTION,
    MIN_OPTIC_RESOLUTION,
};
pub use error::RenderError;
pub use gpu::{
    render_scene, render_scene_with_context, FireStats, LiquidStats, LiveWaterGrid, RenderContext,
    LOCAL_SHADOW_SIZE, MAX_DECALS, MAX_LIGHT_PROBES, MAX_LOCAL_SHADOW_VIEWS,
    MAX_SINGLE_VIEW_CONE_DEGREES,
};
pub use particles::{
    particles_step, EmitterShape, EmitterTrack, EmitterTrackSummary, ParticleBlend,
    ParticleEmitter, SimulationSpace, MAX_PARTICLES,
};
pub use sequence::{is_video, numbered_pattern, Sequence};
pub use timing::{
    median, round_ms, CpuTimes, FrameTiming, FrameTotal, GpuTimes, MainSections, RenderTiming,
};
pub use window::WindowRenderer;

/// How [`render_scene_to_png`] renders (ADR-0075): `frames` frames of the
/// same world on one context, the last one saved, so the frames after the
/// first show what a frame costs once pipelines and assets are uploaded.
/// With `moving`, each frame first forgets what the views saw
/// ([`RenderContext::forget_views`]), as a moving camera would. `gpu`
/// (the default) times frames on the GPU too
/// ([`RenderContext::set_gpu_timing`]). `detail` scales the screen sizes
/// levels of detail are chosen by ([`RenderContext::set_detail`]).
#[derive(Debug, Clone, PartialEq)]
pub struct FrameRepeat {
    pub frames: u32,
    pub moving: bool,
    pub gpu: bool,
    pub detail: Detail,
    pub camera: Option<RenderCamera>,
}

impl Default for FrameRepeat {
    fn default() -> Self {
        Self {
            frames: 1,
            moving: false,
            gpu: true,
            detail: Detail::default(),
            camera: None,
        }
    }
}

/// What `engine render` reports about a frame: what it drew, and how long
/// it took. Serialized as `stats`, the timing under `stats.timing`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RenderReport {
    #[serde(flatten)]
    pub stats: RenderStats,
    pub timing: RenderTiming,
}

/// Renders `world` and writes it to `path` as a PNG, returning what the
/// frame drew (ADR-0055) and how long it took (ADR-0075). The only entry
/// point `engine-cli` needs — pixel-buffer and `image`-crate details stay
/// inside this crate. `assets_dir` is where `MeshKind::Asset`/textured
/// `Material` content hashes are resolved from. Renders `repeat.frames`
/// frames (at least one); the image and the stats are the last one's.
/// `sim_time` is the world's time in seconds (`tick × dt`), which the wind
/// follows (ADR-0082), and `fluids` what its decals and drops are of
/// (ADR-0110).
#[allow(clippy::too_many_arguments)]
pub fn render_scene_to_png(
    world: &hecs::World,
    width: u32,
    height: u32,
    assets_dir: &Path,
    path: &Path,
    environment: EnvironmentSettings,
    sim_time: f64,
    fluids: engine_core::Fluids,
    repeat: FrameRepeat,
) -> Result<RenderReport, RenderError> {
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN)?;
    ctx.set_gpu_timing(repeat.gpu);
    ctx.set_detail(repeat.detail)?;
    ctx.set_camera(repeat.camera)?;
    ctx.set_sim_time(sim_time);
    ctx.set_fluids(fluids);
    let mut timings = Vec::new();
    let mut image = None;
    for _ in 0..repeat.frames.max(1) {
        if repeat.moving {
            ctx.forget_views();
        }
        let frame = environment.clone();
        image = Some(render_scene_with_context(
            &mut ctx, world, width, height, assets_dir, frame,
        )?);
        timings.extend(ctx.last_timing().cloned());
    }
    let image = image.expect("at least one frame");
    image.save(path).map_err(|e| RenderError::EncodeFailed {
        path: path.display().to_string(),
        source: e,
    })?;
    Ok(RenderReport {
        stats: ctx.last_stats(),
        timing: RenderTiming::summarise(&timings, repeat.moving, ctx.gpu_timestamps()),
    })
}
