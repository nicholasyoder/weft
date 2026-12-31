//! The fourth vertical slice: a realistic rigged character, a Microsoft
//! Rocketbox hiker, walked in third person on the trail's hillside. See
//! `ROADMAP.md` next to this crate and ADR-0086.
//!
//! The binary is the engine's shared CLI over [`game`] (ADR-0029): `hiker`
//! plays, and `hiker run|test|inspect|replay|render|mix|import|package|mcp`
//! are the documented `engine` subcommands and MCP tools, over this game's
//! registry. The world is the trail's (`scenes/hillside.toml` and
//! `scenes/kit` are links to the trail's generated libraries), so the
//! registry starts from the trail's, which knows its firs' `Perch`.
//!
//! The game has no code of its own now: the character is the engine's
//! third-person controller (engine-controller, ADR-0090), a `ThirdPerson`
//! capsule carried by the hiker's clips (`MovedBy`, ADR-0088) that places
//! and turns the hiker's model, a `StateMachine` in the scene that chooses
//! and mixes the clips (ADR-0100), and a `ThirdPersonCamera` behind it. The
//! scene sets them up; what they can't do well is the slice's pain-point
//! log.

use std::path::Path;

use engine_cli::Game;
use engine_scene::{ComponentRegistry, SystemRegistry};

/// The trail's components: engine-cli's base, which include the
/// controllers, plus the trail's own.
pub fn components() -> ComponentRegistry {
    trail::components()
}

/// The trail's systems.
pub fn systems() -> SystemRegistry {
    trail::systems()
}

/// Both registries, for code that loads a scene directly.
pub fn registry() -> (ComponentRegistry, SystemRegistry) {
    (components(), systems())
}

/// The hiker as an `engine_cli::Game`: its registries, the default scene
/// and asset store (absolute, so the binary works from any directory), a
/// 1280×720 default for `render` and `play`, a detail of 0.8 (its 50°
/// camera would otherwise draw every level 1.24× further out than the
/// trail's 60° one, ADR-0092), an MCP server over stdio as
/// `hiker mcp`, and `NOTES.md` (controls and credits) for `hiker package`.
pub fn game() -> Game {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    Game::new("hiker", components, systems)
        .with_about(
            "Hiker vertical slice: plays by default; also the engine CLI over the game's registry",
        )
        .with_default_scene(root.join("scenes/hiker.toml"))
        .with_assets_dir(root.join("assets"))
        .with_resolution(1280, 720)
        .with_detail(engine_cli::Detail::Scale(0.8))
        .with_mcp(engine_mcp::serve_stdio)
        .with_notes(root.join("NOTES.md"))
}
