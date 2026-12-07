//! The engine's registries plus the toy components and systems that
//! scenarios and test scenes use to move, count and despawn things without
//! physics or assets: `Position`, `Velocity`, `DespawnAfter`, `Fuse`, and
//! the `movement`, `despawn-after` and `panic` systems. Only the `engine-testbed`
//! binary and tests use it: `engine` and the games don't accept them.

use engine_core::scheduler::{SystemArgs, SystemError};
use engine_scene::{ComponentRegistry, SystemRegistry};

use crate::registry::{self, dump, load};
use crate::scenarios::basic::{movement_system, Position, Velocity};
use crate::scenarios::despawn_demo::{despawn_after_system, DespawnAfter};
use crate::scenarios::scripted_demo::Fuse;
use crate::Game;

pub fn components() -> ComponentRegistry {
    let mut registry = registry::components();
    registry.register("Position", load::<Position>, dump::<Position>);
    registry.register("Velocity", load::<Velocity>, dump::<Velocity>);
    registry.register("DespawnAfter", load::<DespawnAfter>, dump::<DespawnAfter>);
    registry.register("Fuse", load::<Fuse>, dump::<Fuse>);
    registry
}

pub fn systems() -> SystemRegistry {
    let mut registry = registry::systems();
    registry.register("movement", movement_system);
    registry.register("despawn-after", despawn_after_system);
    registry.register("panic", panic_system);
    registry
}

/// A system with a bug, to test that a panic is still a structured error.
fn panic_system(_args: &mut SystemArgs) -> Result<(), SystemError> {
    panic!("the testbed's panic system ran");
}

/// The `engine-testbed` binary's `Game`.
pub fn game() -> Game {
    Game::new("engine-testbed", components, systems)
}
