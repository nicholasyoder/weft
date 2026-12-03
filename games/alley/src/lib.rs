//! The second vertical slice: a back alley at dusk, built from Poly
//! Haven's CC0 "hidden_alley" collection and walked in first person. See
//! `ROADMAP.md` next to this crate.
//!
//! The binary is the engine's shared CLI over [`game`] (ADR-0029): `alley`
//! plays, and `alley run|test|inspect|replay|render|mix|import|package|mcp`
//! are the documented `engine` subcommands and MCP tools, over this game's
//! registry. At M0 the game has no components or systems of its own: the
//! first-person controller and camera are the engine's (engine-controller,
//! ADR-0046), and everything else is scene data.

use std::path::Path;

use engine_cli::Game;
use engine_scene::{ComponentRegistry, SystemRegistry};

/// Engine-cli's base components, which include the first-person
/// controller. The game's own (the errand's doors and key, the rat) go
/// here from M3.
pub fn components() -> ComponentRegistry {
    engine_cli::registry::components()
}

/// Engine-cli's base systems.
pub fn systems() -> SystemRegistry {
    engine_cli::registry::systems()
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
