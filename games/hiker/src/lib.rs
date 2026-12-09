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
//! The game's own code is a deliberately thin third-person controller
//! around the engine's first-person one (engine-controller, ADR-0046),
//! whose `FirstPerson` body already does camera-relative WASD, Shift,
//! Space, gravity and stepping through the character physics: its yaw and
//! pitch are the camera's orbit here. [`hiker`] puts the character's model
//! on that body, turns it to face where it goes and picks its clip by
//! speed; [`orbit`] puts the camera behind it. What they can't do well is
//! the slice's pain-point log.

pub mod hiker;
pub mod orbit;

use std::path::Path;

use engine_cli::registry::{dump, load};
use engine_cli::Game;
use engine_scene::{ComponentRegistry, SystemRegistry};
use hiker::Hiker;
use orbit::OrbitCamera;

/// The trail's components (engine-cli's base, which include the
/// first-person controller, plus the trail's own) and the hiker's.
pub fn components() -> ComponentRegistry {
    let mut components = trail::components();
    components.register("Hiker", load::<Hiker>, dump::<Hiker>);
    components.register("OrbitCamera", load::<OrbitCamera>, dump::<OrbitCamera>);
    components
        .require("Hiker", &["Transform", "Animator"])
        .require("OrbitCamera", &["Transform", "Camera"]);
    components
}

/// The trail's systems plus the hiker's.
pub fn systems() -> SystemRegistry {
    let mut systems = trail::systems();
    systems.register("hiker", hiker::hiker_system);
    systems.register("orbit_camera", orbit::orbit_camera_system);
    systems
}

/// Both registries, for code that loads a scene directly.
pub fn registry() -> (ComponentRegistry, SystemRegistry) {
    (components(), systems())
}

/// The hiker as an `engine_cli::Game`: its registries, the default scene
/// and asset store (absolute, so the binary works from any directory), a
/// 1280×720 default for `render` and `play`, an MCP server over stdio as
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
        .with_mcp(engine_mcp::serve_stdio)
        .with_notes(root.join("NOTES.md"))
}
