//! The smallest game that's its own repository (ADR-0118): one component and
//! one system of its own, over the engine's, in an `engine_cli::Game`.

use std::path::Path;

use engine_cli::registry::{dump, load, Named};
use engine_cli::Game;
use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::Transform;
use engine_render::Material;
use engine_scene::{ComponentRegistry, SystemRegistry};
use serde::{Deserialize, Serialize};

/// Rises at `speed` metres a second, and glows once it's over `glow_above`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Riser {
    pub speed: f32,
    pub glow_above: f32,
}

impl Named for Riser {
    const NAME: &'static str = "Riser";
}

pub fn rise(args: &mut SystemArgs) -> Result<(), SystemError> {
    for (_, (riser, transform, material)) in args
        .world
        .query::<(&Riser, &mut Transform, &mut Material)>()
        .iter()
    {
        transform.position.y += riser.speed * args.dt;
        if transform.position.y > riser.glow_above {
            material.emissive = [2.0, 0.4, 0.1];
        }
    }
    Ok(())
}

pub fn components() -> ComponentRegistry {
    let mut components = engine_cli::registry::components();
    components.register("Riser", load::<Riser>, dump::<Riser>);
    components.require("Riser", &["Transform", "Material"]);
    components
}

pub fn systems() -> SystemRegistry {
    let mut systems = engine_cli::registry::systems();
    systems.register("rise", rise);
    systems
}

pub fn game() -> Game {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    Game::new("external-game", components, systems)
        .with_about("A game outside weft's workspace")
        .with_default_scene(root.join("scenes/main.toml"))
        .with_assets_dir(root.join("assets"))
        .with_mcp(engine_mcp::serve_stdio)
}
