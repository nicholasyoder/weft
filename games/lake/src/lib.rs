//! The fifth vertical slice: a lake under a hillside, to wade into, float
//! things on and drop things in, and a stream that falls into it. See `ROADMAP.md` next to this crate.
//!
//! The binary is the engine's shared CLI over [`game`] (ADR-0029): `lake`
//! plays, and `lake run|test|inspect|replay|render|mix|import|package|mcp`
//! are the documented `engine` subcommands and MCP tools, over this game's
//! own registry. The water, what floats and who wades are the engine's
//! (ADR-0111, ADR-0112).

pub mod stones;
pub mod underwater;

use std::path::Path;

use engine_cli::registry::{dump, load};
use engine_cli::Game;
use engine_scene::{ComponentRegistry, SystemRegistry};
use stones::{Adrift, Hoisted, StoneThrower};
use underwater::HeardUnder;

/// Engine-cli's base components plus this game's.
pub fn components() -> ComponentRegistry {
    let mut components = engine_cli::registry::components();
    components.register("Hoisted", load::<Hoisted>, dump::<Hoisted>);
    components.register("StoneThrower", load::<StoneThrower>, dump::<StoneThrower>);
    components.register("Adrift", load::<Adrift>, dump::<Adrift>);
    components.register("HeardUnder", load::<HeardUnder>, dump::<HeardUnder>);
    components.require(
        "Adrift",
        &["Transform", "RigidBody", "Collider", "Buoyancy", "Ribbon"],
    );
    components.require("HeardUnder", &["AudioSource"]);
    components.require("Hoisted", &["Transform", "RigidBody", "Collider"]);
    components.require("StoneThrower", &["Transform", "FirstPerson"]);
    components
}

/// Engine-cli's base systems plus this game's.
pub fn systems() -> SystemRegistry {
    let mut systems = engine_cli::registry::systems();
    systems.register("stones", stones::stones_system);
    systems.register("underwater", underwater::underwater_system);
    systems
}

/// The lake as an `engine_cli::Game`: its registries, the default scene and
/// asset store (absolute, so the binary works from any directory), an MCP
/// server over stdio as `lake mcp`, and `NOTES.md` for `lake package`.
pub fn game() -> Game {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    Game::new("lake", components, systems)
        .with_about(
            "Lake vertical slice: plays by default; also the engine CLI over the game's registry",
        )
        .with_default_scene(root.join("scenes/lake.toml"))
        .with_assets_dir(root.join("assets"))
        .with_resolution(1280, 720)
        .with_mcp(engine_mcp::serve_stdio)
        .with_notes(root.join("NOTES.md"))
}
