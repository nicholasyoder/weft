//! Gathering firewood, M3's first step. Logs (`Firewood`, placed from the
//! `firewood` prefab in `scenes/props.toml`) lie around the clearing with
//! sensor colliders: the camera's ray finds them, and the player walks
//! through them (no step-up, P24). Looking at one within the player's
//! `Gatherer::reach` shows the `FirewoodPrompt` text; a fresh press of E
//! despawns it and counts it in the `FirewoodCounter` text.
//!
//! The player's progress is the dumped `Gatherer` component, so `inspect`
//! shows it, and `Gatherer::all_gathered` is what the fire step waits on.
//!
//! E needs a fresh press, like the jump in `first_person`: holding it picks
//! up one log, not every log the view sweeps across. In batch commands
//! there's no `Input`, so nothing is picked up, but the prompt still
//! follows the view (a `render` looking at a log shows it).

use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::{Input, KeyCode, Transform};
use engine_physics::PhysicsState;
use engine_render::{Camera, Text};
use serde::{Deserialize, Serialize};

use crate::first_person::{FirstPerson, FirstPersonCamera};

/// Marks a log that can be picked up. It needs a `Collider` (a sensor, so
/// it doesn't block the walk) for the camera's ray to find it.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Firewood {}

impl engine_cli::registry::Named for Firewood {
    const NAME: &'static str = "Firewood";
}

/// The player's firewood: how far it reaches and how much it has. Sits on
/// the `FirstPerson` body.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gatherer {
    /// Metres from the eye to the nearest point of a log the player can
    /// pick up: about arm's length plus a step.
    #[serde(default = "default_reach")]
    pub reach: f32,
    /// Logs picked up so far.
    #[serde(default)]
    pub gathered: u32,
    /// Logs in the scene at the start: `gathered` plus the ones still
    /// lying around. Kept up to date every tick.
    #[serde(default)]
    pub total: u32,
    /// Whether E was held last tick: a pickup needs a fresh press.
    #[serde(default)]
    pub use_held: bool,
}

fn default_reach() -> f32 {
    2.0
}

impl Default for Gatherer {
    fn default() -> Self {
        Self {
            reach: default_reach(),
            gathered: 0,
            total: 0,
            use_held: false,
        }
    }
}

impl engine_cli::registry::Named for Gatherer {
    const NAME: &'static str = "Gatherer";
}

impl Gatherer {
    /// Every log is picked up (and there was at least one): the fire can
    /// be lit.
    pub fn all_gathered(&self) -> bool {
        self.total > 0 && self.gathered == self.total
    }

    /// The counter's text.
    pub fn counter(&self) -> String {
        format!("Firewood {}/{}", self.gathered, self.total)
    }
}

/// Marks the `Text` that says E picks up the log in view. Its content is
/// emptied when there's nothing to pick up.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FirewoodPrompt {}

impl engine_cli::registry::Named for FirewoodPrompt {
    const NAME: &'static str = "FirewoodPrompt";
}

/// The prompt's text. The HUD font is ASCII-only (P30), hence no dash.
pub const PROMPT: &str = "[E] Pick up firewood";

/// Marks the `Text` showing the `Gatherer`'s count.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FirewoodCounter {}

impl engine_cli::registry::Named for FirewoodCounter {
    const NAME: &'static str = "FirewoodCounter";
}

/// Finds the log in view, picks it up on a fresh E, and updates the HUD.
/// Must run after "first_person_camera", so the ray leaves this tick's eye
/// along this tick's view, and after "physics", whose query state it casts
/// against. A despawned log leaves physics at the next step and the
/// renderer at the next frame.
pub fn firewood_system(args: &mut SystemArgs) -> Result<(), SystemError> {
    let mut players: Vec<(hecs::Entity, Gatherer)> = args
        .world
        .query::<(&FirstPerson, &Gatherer)>()
        .iter()
        .map(|(e, (_, g))| (e, *g))
        .collect();
    players.sort_by_key(|(e, _)| e.to_bits());
    let Some((player, mut gatherer)) = players.into_iter().next() else {
        return Ok(());
    };

    let eye = args
        .world
        .query::<(&FirstPersonCamera, &Transform, &Camera)>()
        .iter()
        .map(|(e, (_, t, c))| (e, t.position, c.target))
        .min_by_key(|(e, ..)| e.to_bits())
        .map(|(_, position, target)| (position, (target - position).normalize_or_zero()));

    let in_view = match (eye, args.resources.get::<PhysicsState>()) {
        (Some((origin, direction)), Some(state)) if direction != glam::Vec3::ZERO => state
            .cast_ray(origin, direction, gatherer.reach, Some(player))
            .map(|hit| hit.entity)
            .filter(|&e| args.world.get::<&Firewood>(e).is_ok()),
        _ => None,
    };

    let pressed = args
        .resources
        .get::<Input>()
        .is_some_and(|input| input.is_held(KeyCode::E));
    let fresh = pressed && !gatherer.use_held;
    gatherer.use_held = pressed;

    let mut picked = false;
    if let (true, Some(log)) = (fresh, in_view) {
        args.world
            .despawn(log)
            .map_err(|e| SystemError::new("FIREWOOD_DESPAWN", e.to_string()))?;
        gatherer.gathered += 1;
        picked = true;
    }
    let lying = args.world.query::<&Firewood>().iter().count() as u32;
    gatherer.total = gatherer.gathered + lying;

    if let Ok(mut g) = args.world.get::<&mut Gatherer>(player) {
        *g = gatherer;
    }
    let prompt = if in_view.is_some() && !picked {
        PROMPT
    } else {
        ""
    };
    for (_, (_, text)) in args.world.query::<(&FirewoodPrompt, &mut Text)>().iter() {
        if text.content != prompt {
            text.content = prompt.to_owned();
        }
    }
    let counter = gatherer.counter();
    for (_, (_, text)) in args.world.query::<(&FirewoodCounter, &mut Text)>().iter() {
        if text.content != counter {
            text.content.clone_from(&counter);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_gathered_needs_every_log_and_at_least_one() {
        let mut g = Gatherer::default();
        assert!(!g.all_gathered());
        g.total = 4;
        g.gathered = 3;
        assert!(!g.all_gathered());
        g.gathered = 4;
        assert!(g.all_gathered());
        assert_eq!(g.counter(), "Firewood 4/4");
    }
}
