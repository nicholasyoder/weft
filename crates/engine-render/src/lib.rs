mod batch;
mod components;
mod drawables;
mod error;
mod gpu;
mod ibl;
pub mod mesh;
mod mipmap;
mod particles;
mod sun;
mod terrain;
mod text;
mod window;

use std::path::Path;

pub use batch::{PassStats, RenderStats};
pub use components::{
    AlphaMode, Camera, Impostor, Light, LightKind, LightProbe, LodLevel, Material, MeshKind,
    MeshLod, MeshRef, Text, Tonemap, DEFAULT_MSAA, DEFAULT_SHADOW_DISTANCE, LOD_FADE,
    LOD_MIN_RATIO, MAX_IMPOSTOR_VIEWS, MAX_LOD_LEVELS,
};
pub use engine_core::{EnvironmentSettings, Haze, HazeColor};
pub use error::RenderError;
pub use gpu::{
    render_scene, render_scene_with_context, RenderContext, LOCAL_SHADOW_SIZE, MAX_LIGHT_PROBES,
    MAX_LOCAL_SHADOW_VIEWS, MAX_SINGLE_VIEW_CONE_DEGREES,
};
pub use particles::{particles_step, EmitterShape, ParticleEmitter, MAX_PARTICLES};
pub use window::WindowRenderer;

/// Renders `world` and writes it to `path` as a PNG, returning what the
/// frame drew (ADR-0055). The only entry point `engine-cli` needs —
/// pixel-buffer and `image`-crate details stay inside this crate.
/// `assets_dir` is where `MeshKind::Asset`/textured `Material` content
/// hashes are resolved from.
pub fn render_scene_to_png(
    world: &hecs::World,
    width: u32,
    height: u32,
    assets_dir: &Path,
    path: &Path,
    environment: EnvironmentSettings,
) -> Result<RenderStats, RenderError> {
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN)?;
    let image = render_scene_with_context(&mut ctx, world, width, height, assets_dir, environment)?;
    image.save(path).map_err(|e| RenderError::EncodeFailed {
        path: path.display().to_string(),
        source: e,
    })?;
    Ok(ctx.last_stats())
}
