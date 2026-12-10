pub mod gate;
pub mod hud;
pub mod moving_platform;

use std::path::Path;

use gate::Gate;
use hud::Pickup;
use moving_platform::MovingPlatform;

/// The sandbox's own extended registry: engine-cli's base components/systems
/// (which include the third-person controller and camera the player and
/// camera use, ADR-0090) plus the sandbox's pickups, platforms and gate. Exposed separately from `play` so
/// tests can build a `Sim`/dispatch scripts against the exact same
/// registrations the real game uses, without needing a window.
pub fn registry() -> (
    engine_scene::ComponentRegistry,
    engine_scene::SystemRegistry,
) {
    use engine_cli::registry::{dump, load};

    let mut components = engine_cli::registry::components();
    components.register("Pickup", load::<Pickup>, dump::<Pickup>);
    components.register(
        "MovingPlatform",
        load::<MovingPlatform>,
        dump::<MovingPlatform>,
    );
    components.register("Gate", load::<Gate>, dump::<Gate>);

    let mut systems = engine_cli::registry::systems();
    systems.register("hud", hud::hud_system);
    systems.register("moving_platform", moving_platform::moving_platform_system);

    (components, systems)
}

/// Opens a window and runs `scene` live, with the sandbox's own extended
/// registry ([`registry`]). The one place the registry-building +
/// `Game::play` call is joined, so both `main.rs` and
/// `tests/play.rs` share it (same "one core fn, thin wrappers" shape
/// ADR-0007 established for engine-cli itself).
pub fn play(
    scene: &Path,
    assets_dir: &Path,
    max_ticks: Option<u64>,
) -> Result<(), engine_cli::diagnostics::CliError> {
    let game = engine_cli::Game::new("sandbox", || registry().0, || registry().1);
    game.play(
        scene,
        1,
        assets_dir,
        1024,
        768,
        wgpu::Backends::PRIMARY,
        max_ticks,
        (false, false),
        engine_cli::Detail::default(),
    )?;
    Ok(())
}
