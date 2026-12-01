//! The vertical slice: a small sunlit campsite built from CC0 scanned
//! assets, walked in first person. See `ROADMAP.md` next to this crate.

pub mod first_person;

use std::path::Path;

use engine_cli::diagnostics::CliError;
use first_person::{FirstPerson, FirstPersonCamera};

/// Engine-cli's base registry plus this game's components and systems.
pub fn registry() -> (
    engine_scene::ComponentRegistry,
    engine_scene::SystemRegistry,
) {
    use engine_cli::registry::{dump, load};

    let mut components = engine_cli::registry::components();
    components.register("FirstPerson", load::<FirstPerson>, dump::<FirstPerson>);
    components.register(
        "FirstPersonCamera",
        load::<FirstPersonCamera>,
        dump::<FirstPersonCamera>,
    );

    let mut systems = engine_cli::registry::systems();
    systems.register("first_person", first_person::first_person_system);
    systems.register(
        "first_person_camera",
        first_person::first_person_camera_system,
    );
    (components, systems)
}

/// Opens a window and plays `scene` live.
pub fn play(scene: &Path, assets_dir: &Path, max_ticks: Option<u64>) -> Result<(), CliError> {
    let (components, systems) = registry();
    engine_cli::live::play(
        scene,
        1,
        assets_dir,
        &components,
        &systems,
        1280,
        720,
        wgpu::Backends::PRIMARY,
        max_ticks,
    )
}

/// Runs `scene` headless for `ticks` and writes a PNG. This duplicates
/// `engine_cli::render_scene` only because that function can't take a
/// game's own registry (logged in this crate's ROADMAP.md pain points).
pub fn render(
    scene: &Path,
    assets_dir: &Path,
    ticks: u64,
    width: u32,
    height: u32,
    to: &Path,
) -> Result<(), CliError> {
    let (components, systems) = registry();
    let (mut sim, _) = engine_scene::load(scene, 1, &components, &systems)
        .map_err(|e| CliError::from_scene_error(scene, &e))?;
    sim.resources
        .insert(engine_core::AssetsDir(assets_dir.to_path_buf()));
    sim.run(ticks)
        .map_err(|(name, e)| CliError::from_system_error(&name, sim.tick, &e))?;
    let environment = sim
        .resources
        .required::<engine_core::EnvironmentSettings>()
        .clone();
    engine_render::render_scene_to_png(&sim.world, width, height, assets_dir, to, environment)
        .map_err(|e| CliError::from_render_error(&e))
}
