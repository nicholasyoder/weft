//! The vertical slice: a small sunlit campsite built from CC0 scanned
//! assets, walked in first person. See `ROADMAP.md` next to this crate.
//!
//! The binary is the engine's shared CLI over [`game`] (ADR-0029): `campsite`
//! plays, and `campsite run|test|inspect|replay|render|mix|import|package|mcp` are
//! the documented `engine` subcommands and MCP tools, over this game's own
//! registry.

pub mod birdsong;
pub mod day_cycle;
pub mod fire;
pub mod firewood;
pub mod first_person;

use std::path::Path;

use birdsong::Birdsong;
use day_cycle::DayCycle;
use engine_cli::registry::{dump, load};
use engine_cli::Game;
use engine_scene::{ComponentRegistry, SystemRegistry};
use fire::{EmberLog, Fire, FireCrackle, FireLight, FireParticles, FirePrompt};
use firewood::{Firewood, FirewoodCounter, FirewoodPrompt, Gatherer};
use first_person::{FirstPerson, FirstPersonCamera};

/// Engine-cli's base components plus this game's.
pub fn components() -> ComponentRegistry {
    let mut components = engine_cli::registry::components();
    components.register("FirstPerson", load::<FirstPerson>, dump::<FirstPerson>);
    components.register(
        "FirstPersonCamera",
        load::<FirstPersonCamera>,
        dump::<FirstPersonCamera>,
    );
    components.register("Birdsong", load::<Birdsong>, dump::<Birdsong>);
    components.register("Firewood", load::<Firewood>, dump::<Firewood>);
    components.register("Gatherer", load::<Gatherer>, dump::<Gatherer>);
    components.register(
        "FirewoodPrompt",
        load::<FirewoodPrompt>,
        dump::<FirewoodPrompt>,
    );
    components.register(
        "FirewoodCounter",
        load::<FirewoodCounter>,
        dump::<FirewoodCounter>,
    );
    components.register("Fire", load::<Fire>, dump::<Fire>);
    components.register("FireLight", load::<FireLight>, dump::<FireLight>);
    components.register(
        "FireParticles",
        load::<FireParticles>,
        dump::<FireParticles>,
    );
    components.register("FireCrackle", load::<FireCrackle>, dump::<FireCrackle>);
    components.register("DayCycle", load::<DayCycle>, dump::<DayCycle>);
    components.register("EmberLog", load::<EmberLog>, dump::<EmberLog>);
    components.register("FirePrompt", load::<FirePrompt>, dump::<FirePrompt>);
    components
}

/// Engine-cli's base systems plus this game's.
pub fn systems() -> SystemRegistry {
    let mut systems = engine_cli::registry::systems();
    systems.register("first_person", first_person::first_person_system);
    systems.register(
        "first_person_camera",
        first_person::first_person_camera_system,
    );
    systems.register("birdsong", birdsong::birdsong_system);
    systems.register("firewood", firewood::firewood_system);
    systems.register("day_cycle", day_cycle::day_cycle_system);
    systems.register("fire", fire::fire_system);
    systems
}

/// Both registries, for code that loads a scene directly.
pub fn registry() -> (ComponentRegistry, SystemRegistry) {
    (components(), systems())
}

/// The campsite as an `engine_cli::Game`: its registries, the default scene
/// and asset store (absolute, so the binary works from any directory), a
/// 1280×720 default for `render` and `play`, an MCP server over stdio as
/// `campsite mcp`, and `NOTES.md` (controls and credits) for `campsite
/// package`. A packaged binary swaps the scene and store for its package's
/// own (ADR-0044).
pub fn game() -> Game {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    Game::new("campsite", components, systems)
        .with_about("Campsite vertical slice: plays by default; also the engine CLI over the game's registry")
        .with_default_scene(root.join("scenes/campsite.toml"))
        .with_assets_dir(root.join("assets"))
        .with_resolution(1280, 720)
        .with_mcp(engine_mcp::serve_stdio)
        .with_notes(root.join("NOTES.md"))
}
