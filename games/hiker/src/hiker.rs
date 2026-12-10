//! The character on the controller's body. The scene's hiker is a prefab
//! of the three skinned parts the import made (body, head, hair) with one
//! `Animator` for the placement (ADR-0087): the body carries it, and the
//! head and hair are posed by it, taking its pose and `Transform` every
//! tick. `Hiker` is on the body, next to the `Animator`. `hiker_system`
//! (after "physics", before "animation") does three things to it, from
//! the lowest-id `FirstPerson` body:
//!
//! - **Places it**: feet on the ground under the capsule (`feet` below its
//!   centre). The capsule's round bottom stands on a slope uphill of the
//!   feet, so they float or sink a few centimetres there (no foot IK,
//!   hiker P5).
//! - **Turns it** toward where the body is going, at most `turn_rate`
//!   radians a second, so A, S and D turn the hiker round rather than
//!   strafing it. It's turned on the spot by rotating the model, with no
//!   turn clip (hiker P4, P9).
//! - **Picks its clip** by the body's speed: `idle`, `walk` or `run`, with
//!   a little hysteresis, crossfaded over `fade` seconds, the new clip
//!   from its start (no phase matching, hiker P4). Walking and running
//!   play at the body's speed over the clip's own ground speed, clamped,
//!   so the feet roughly keep pace while it speeds up and slows down
//!   (the clips are in place: no root motion, hiker P1).
//!
//! Clips are named as the import named them (`idle`, `walk`, `run`), from
//! the `Animator`'s set.
//!
//! The speed is `FirstPerson::velocity`, what the player is pushing with,
//! not what got through: walking into a trunk walks on the spot.

use engine_anim::Animator;
use engine_controller::FirstPerson;
use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::Transform;
use glam::{EulerRot, Quat, Vec3};
use serde::{Deserialize, Serialize};

/// What the hiker is doing, as far as its clip goes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Gait {
    #[default]
    Idle,
    Walk,
    Run,
}

/// The hiker, on the entity with its `Animator`. Every value must be
/// finite, the speeds, `turn_rate` and `fade` positive
/// (`SCENE_COMPONENT_ERROR` otherwise).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "HikerFields")]
pub struct Hiker {
    /// The clips' names in the `Animator`'s set: `idle`, `walk` and `run`
    /// by default, as the import names Rocketbox's.
    pub idle: String,
    pub walk: String,
    pub run: String,
    /// Metres a second the walk and run clips cover on the ground, as
    /// they were before their root motion was taken out (rocketbox.toml).
    pub walk_speed: f32,
    pub run_speed: f32,
    /// Radians a second the model turns toward where it's going.
    pub turn_rate: f32,
    /// Seconds a clip change crossfades over.
    pub fade: f32,
    /// Metres from the body's centre down to the soles: the capsule's
    /// half-height and radius, and rapier's skin.
    pub feet: f32,
    /// Written by `hiker_system`: the clip it chose last.
    pub gait: Gait,
}

impl engine_cli::registry::Named for Hiker {
    const NAME: &'static str = "Hiker";
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HikerFields {
    #[serde(default = "default_idle")]
    idle: String,
    #[serde(default = "default_walk")]
    walk: String,
    #[serde(default = "default_run")]
    run: String,
    #[serde(default = "default_walk_speed")]
    walk_speed: f32,
    #[serde(default = "default_run_speed")]
    run_speed: f32,
    #[serde(default = "default_turn_rate")]
    turn_rate: f32,
    #[serde(default = "default_fade")]
    fade: f32,
    #[serde(default = "default_feet")]
    feet: f32,
    #[serde(default)]
    gait: Gait,
}

fn default_idle() -> String {
    "idle".to_string()
}
fn default_walk() -> String {
    "walk".to_string()
}
fn default_run() -> String {
    "run".to_string()
}
fn default_walk_speed() -> f32 {
    1.40
}
fn default_run_speed() -> f32 {
    3.07
}
fn default_turn_rate() -> f32 {
    9.0
}
fn default_fade() -> f32 {
    0.25
}
fn default_feet() -> f32 {
    0.915
}

impl TryFrom<HikerFields> for Hiker {
    type Error = String;

    fn try_from(f: HikerFields) -> Result<Self, String> {
        for (name, value) in [
            ("walk_speed", f.walk_speed),
            ("run_speed", f.run_speed),
            ("turn_rate", f.turn_rate),
            ("fade", f.fade),
        ] {
            if !(value.is_finite() && value > 0.0) {
                return Err(format!(
                    "Hiker {name} must be a finite, positive number (got {value})"
                ));
            }
        }
        if f.run_speed <= f.walk_speed {
            return Err(format!(
                "Hiker run_speed ({}) must be more than walk_speed ({})",
                f.run_speed, f.walk_speed
            ));
        }
        if !f.feet.is_finite() {
            return Err(format!(
                "Hiker feet must be a finite number (got {})",
                f.feet
            ));
        }
        Ok(Hiker {
            idle: f.idle,
            walk: f.walk,
            run: f.run,
            walk_speed: f.walk_speed,
            run_speed: f.run_speed,
            turn_rate: f.turn_rate,
            fade: f.fade,
            feet: f.feet,
            gait: f.gait,
        })
    }
}

/// Below this (m/s) the hiker stands; above `START` it walks. The
/// controller's first tick of walking is 0.13 m/s.
const STOP: f32 = 0.05;
const START: f32 = 0.1;
/// Half the gap around the walk-run midpoint where the gait holds.
const RUN_BAND: f32 = 0.15;

impl Hiker {
    /// The gait for `speed`, given the one it's in: stopping and starting,
    /// and walking and running, switch a little apart, so a speed on the
    /// boundary doesn't flicker between clips.
    pub fn choose(&self, speed: f32) -> Gait {
        let middle = 0.5 * (self.walk_speed + self.run_speed);
        let moving = match self.gait {
            Gait::Idle => speed > START,
            _ => speed >= STOP,
        };
        if !moving {
            return Gait::Idle;
        }
        let running = match self.gait {
            Gait::Run => speed > middle - RUN_BAND,
            _ => speed > middle + RUN_BAND,
        };
        if running {
            Gait::Run
        } else {
            Gait::Walk
        }
    }

    pub fn clip(&self, gait: Gait) -> &str {
        match gait {
            Gait::Idle => &self.idle,
            Gait::Walk => &self.walk,
            Gait::Run => &self.run,
        }
    }

    /// The clip's playback rate: a moving clip at the body's speed over
    /// its own, within reason.
    pub fn playback(&self, gait: Gait, speed: f32) -> f32 {
        match gait {
            Gait::Idle => 1.0,
            Gait::Walk => (speed / self.walk_speed).clamp(0.5, 1.25),
            Gait::Run => (speed / self.run_speed).clamp(0.7, 1.25),
        }
    }
}

/// The yaw (radians about +Y) that turns the model, which faces +Z, to
/// face `direction` on the ground.
fn facing(direction: Vec3) -> f32 {
    direction.x.atan2(direction.z)
}

/// `from` turned toward `to` by at most `step` radians, the short way.
fn turn_toward(from: f32, to: f32, step: f32) -> f32 {
    let tau = std::f32::consts::TAU;
    let delta = (to - from + std::f32::consts::PI).rem_euclid(tau) - std::f32::consts::PI;
    from + delta.clamp(-step, step)
}

/// Places, turns and animates every `Hiker` from the lowest-id
/// `FirstPerson` body. Runs after "physics" (this tick's position) and
/// before "animation" (which samples the clip it writes and poses the
/// other parts with it).
pub fn hiker_system(args: &mut SystemArgs) -> Result<(), SystemError> {
    let mut bodies: Vec<_> = args
        .world
        .query::<(&FirstPerson, &Transform)>()
        .iter()
        .map(|(e, (fp, t))| (e, fp.velocity, t.position))
        .collect();
    bodies.sort_by_key(|(e, ..)| e.to_bits());
    let Some(&(_, velocity, position)) = bodies.first() else {
        return Ok(());
    };
    let speed = velocity.length();
    let heading = Vec3::new(velocity.x, 0.0, velocity.y);

    for (_, (hiker, transform, animator)) in args
        .world
        .query::<(&mut Hiker, &mut Transform, &mut Animator)>()
        .iter()
    {
        transform.position = position - Vec3::Y * hiker.feet;
        if speed > STOP {
            let (yaw, _, _) = transform.rotation.to_euler(EulerRot::YXZ);
            let yaw = turn_toward(yaw, facing(heading), hiker.turn_rate * args.dt);
            transform.rotation = Quat::from_rotation_y(yaw);
        }

        let gait = hiker.choose(speed);
        let clip = hiker.clip(gait);
        if animator.clip != clip {
            animator.clip = clip.to_string();
            animator.time = 0.0;
            animator.fade = hiker.fade;
        }
        animator.speed = hiker.playback(gait, speed);
        hiker.gait = gait;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hiker(gait: Gait) -> Hiker {
        Hiker {
            idle: default_idle(),
            walk: default_walk(),
            run: default_run(),
            walk_speed: default_walk_speed(),
            run_speed: default_run_speed(),
            turn_rate: default_turn_rate(),
            fade: default_fade(),
            feet: default_feet(),
            gait,
        }
    }

    #[test]
    fn the_gait_follows_the_speed_with_hysteresis() {
        assert_eq!(hiker(Gait::Idle).choose(0.08), Gait::Idle);
        assert_eq!(hiker(Gait::Walk).choose(0.08), Gait::Walk);
        assert_eq!(hiker(Gait::Walk).choose(0.03), Gait::Idle);
        assert_eq!(hiker(Gait::Idle).choose(0.13), Gait::Walk);
        assert_eq!(hiker(Gait::Idle).choose(1.4), Gait::Walk);
        // Walk and run switch either side of 2.235 m/s.
        assert_eq!(hiker(Gait::Walk).choose(2.3), Gait::Walk);
        assert_eq!(hiker(Gait::Walk).choose(2.4), Gait::Run);
        assert_eq!(hiker(Gait::Run).choose(2.2), Gait::Run);
        assert_eq!(hiker(Gait::Run).choose(2.0), Gait::Walk);
        assert_eq!(hiker(Gait::Idle).choose(3.07), Gait::Run);
        assert_eq!(hiker(Gait::Run).choose(0.0), Gait::Idle);
    }

    #[test]
    fn moving_clips_play_at_the_bodys_pace() {
        let h = hiker(Gait::Walk);
        assert_eq!(h.playback(Gait::Walk, 1.4), 1.0);
        assert_eq!(h.playback(Gait::Walk, 0.2), 0.5);
        assert!((h.playback(Gait::Run, 3.07) - 1.0).abs() < 1e-6);
        assert_eq!(h.playback(Gait::Idle, 0.0), 1.0);
    }

    #[test]
    fn it_turns_the_short_way_at_its_rate() {
        use std::f32::consts::PI;
        // Facing +Z, going +X: a quarter turn left (positive yaw).
        assert!((facing(Vec3::X) - PI / 2.0).abs() < 1e-6);
        assert!((turn_toward(0.0, PI / 2.0, 0.1) - 0.1).abs() < 1e-6);
        // From just left of behind to just right of it: across ±π.
        let yaw = turn_toward(PI - 0.1, -PI + 0.1, 0.05);
        assert!((yaw - (PI - 0.05)).abs() < 1e-5, "{yaw}");
        assert!((turn_toward(0.3, 0.35, 1.0) - 0.35).abs() < 1e-6);
    }

    #[test]
    fn bad_values_fail_to_load_naming_the_field() {
        let json = |extra: &str| format!(r#"{{"idle": "i"{extra}}}"#);
        let hiker = serde_json::from_str::<Hiker>(&json("")).unwrap();
        assert_eq!(
            (&*hiker.idle, &*hiker.walk, &*hiker.run),
            ("i", "walk", "run")
        );
        for (extra, field) in [
            (r#", "fade": 0.0"#, "fade"),
            (r#", "turn_rate": -1.0"#, "turn_rate"),
            (r#", "run_speed": 1.0"#, "run_speed"),
        ] {
            let err = serde_json::from_str::<Hiker>(&json(extra))
                .unwrap_err()
                .to_string();
            assert!(err.contains(field), "{extra}: {err}");
        }
        assert!(serde_json::from_str::<Hiker>(&json(r#", "flutter": 1"#)).is_err());
    }
}
