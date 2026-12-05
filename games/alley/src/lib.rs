//! The second vertical slice: a back alley at dusk, built from Poly
//! Haven's CC0 "hidden_alley" collection and walked in first person. See
//! `ROADMAP.md` next to this crate.
//!
//! The binary is the engine's shared CLI over [`game`] (ADR-0029): `alley`
//! plays, and `alley run|test|inspect|replay|render|mix|import|package|mcp`
//! are the documented `engine` subcommands and MCP tools, over this game's
//! registry. The first-person controller and camera are the engine's
//! (engine-controller, ADR-0046); the game's own are the dusk-to-night
//! fade ([`nightfall`]), the errand ([`errand`]: keys, locked doors
//! and their movers) and the rat along the west wall ([`rat`]).

pub mod errand;
pub mod nightfall;
pub mod rat;

use std::path::Path;

use engine_cli::registry::{dump, load};
use engine_cli::Game;
use engine_scene::{ComponentRegistry, SystemRegistry};
use errand::{Door, Errand, ErrandKey, ErrandPrompt};
use nightfall::{LightsOn, Nightfall};
use rat::Rat;

/// Engine-cli's base components, which include the first-person
/// controller, plus the fade's, the errand's and the rat's.
pub fn components() -> ComponentRegistry {
    let mut components = engine_cli::registry::components();
    components.register("Nightfall", load::<Nightfall>, dump::<Nightfall>);
    components.register("LightsOn", load::<LightsOn>, dump::<LightsOn>);
    components.register("Errand", load::<Errand>, dump::<Errand>);
    components.register("ErrandKey", load::<ErrandKey>, dump::<ErrandKey>);
    components.register("Door", load::<Door>, dump::<Door>);
    components.register("ErrandPrompt", load::<ErrandPrompt>, dump::<ErrandPrompt>);
    components.register("Rat", load::<Rat>, dump::<Rat>);
    // What the errand's and the rat's systems skip an entity without
    // (ADR-0064), so a scene that leaves one out fails to load.
    components.require("ErrandKey", &["Transform"]);
    components.require("Door", &["Transform"]);
    components.require("ErrandPrompt", &["Text"]);
    components.require("Rat", &["Transform", "Animator"]);
    components
}

/// Engine-cli's base systems plus the fade's, the errand's and the rat's.
pub fn systems() -> SystemRegistry {
    let mut systems = engine_cli::registry::systems();
    systems.register("nightfall", nightfall::nightfall_system);
    systems.register("errand", errand::errand_system);
    systems.register("rat", rat::rat_system);
    systems
}

/// Both registries, for code that loads a scene directly.
pub fn registry() -> (ComponentRegistry, SystemRegistry) {
    (components(), systems())
}

/// The alley as an `engine_cli::Game`: its registries, the default scene
/// and asset store (absolute, so the binary works from any directory), a
/// 1280×720 default for `render` and `play`, an MCP server over stdio as
/// `alley mcp`, and `NOTES.md` (controls and credits) for `alley package`.
pub fn game() -> Game {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    Game::new("alley", components, systems)
        .with_about(
            "Alley vertical slice: plays by default; also the engine CLI over the game's registry",
        )
        .with_default_scene(root.join("scenes/alley.toml"))
        .with_assets_dir(root.join("assets"))
        .with_resolution(1280, 720)
        .with_mcp(engine_mcp::serve_stdio)
        .with_notes(root.join("NOTES.md"))
}
