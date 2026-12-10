//! The character on the controller's body. The scene's hiker is a prefab
//! of the three skinned parts the import made (body, head, hair) with one
//! `Animator` for the placement (ADR-0087): the body carries it, and the
//! head and hair are posed by it, taking its pose and `Transform` every
//! tick. `Hiker` is on the body, next to the `Animator`.
//!
//! **The clips carry the body** (ADR-0088): the `Animator` has
//! `root_motion = "controller"` and the controller's capsule a `MovedBy`
//! naming it, so each tick the engine's first-person controller moves the
//! capsule, through the character physics, by the ground the clips
//! covered the tick before, and the feet stay planted. WASD and Shift no
//! longer set the speed: the controller's `velocity` is what the player
//! asks for, and the hiker picks clips from it.
//!
//! `hiker_system` (after "physics", before "animation") does three things,
//! from the lowest-id `FirstPerson` body:
//!
//! - **Places it**: feet on the ground under the capsule (`feet` below its
//!   centre). The capsule's round bottom stands on a slope uphill of the
//!   feet, so they float or sink a few centimetres there (no foot IK,
//!   hiker P5).
//! - **Turns it** by the clips' own turn, then toward where the player
//!   asks to go, at most `turn_rate` radians a second, so A, S and D turn
//!   the hiker round rather than strafing it (spun, not a turn clip: M2,
//!   hiker P1, P4).
//! - **Picks its clip** ([`Hiker::next`]): from standing, `walk_start` or
//!   `run_start`, then the loop when the start ends (it ends on the loop's
//!   first frame, so that's a cut); between walk and run, a crossfade in
//!   step (`Animator.sync`); letting go, `walk_stop` or `run_stop`, begun
//!   in step with the loop (see [`Hiker::next`]), then the idle when it
//!   ends (on the idle's first frame). The loops play at the asked speed
//!   over their own, clamped, which the clips' motion follows.
//!
//! Clips are named as the import named them, from the `Animator`'s set.

use engine_anim::{clip_info, Animator, RootMotion};
use engine_controller::FirstPerson;
use engine_core::entity_label;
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
    WalkStart,
    Walk,
    WalkStop,
    RunStart,
    Run,
    RunStop,
}

impl Gait {
    /// Going, or getting going.
    fn moving(self) -> bool {
        matches!(
            self,
            Gait::WalkStart | Gait::Walk | Gait::RunStart | Gait::Run
        )
    }

    fn running(self) -> bool {
        matches!(self, Gait::RunStart | Gait::Run | Gait::RunStop)
    }

    /// Whether its clip plays once (a start or a stop) rather than loops.
    pub fn once(self) -> bool {
        matches!(
            self,
            Gait::WalkStart | Gait::WalkStop | Gait::RunStart | Gait::RunStop
        )
    }
}

/// What the player's asking for, by speed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Want {
    Stand,
    Walk,
    Run,
}

/// A change of clip: to `gait`, starting `time` seconds in, crossfaded
/// over `fade` seconds (0 cuts), in step with the clip before if `sync`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Switch {
    pub gait: Gait,
    pub time: f32,
    pub fade: f32,
    pub sync: bool,
}

/// The hiker, on the entity with its `Animator`. Every value must be
/// finite, the speeds, `turn_rate` and `fade` positive
/// (`SCENE_COMPONENT_ERROR` otherwise).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "HikerFields")]
pub struct Hiker {
    /// The clips' names in the `Animator`'s set, as the import names
    /// Rocketbox's by default.
    pub idle: String,
    pub walk: String,
    pub run: String,
    pub walk_start: String,
    pub walk_stop: String,
    pub run_start: String,
    pub run_stop: String,
    /// Metres a second the walk and run clips cover on the ground
    /// (`engine import` reports each clip's `root_motion.speed`).
    pub walk_speed: f32,
    pub run_speed: f32,
    /// Radians a second the model turns toward where it's asked to go.
    pub turn_rate: f32,
    /// Seconds a clip change crossfades over, where it isn't a cut.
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
    #[serde(default = "default_walk_start")]
    walk_start: String,
    #[serde(default = "default_walk_stop")]
    walk_stop: String,
    #[serde(default = "default_run_start")]
    run_start: String,
    #[serde(default = "default_run_stop")]
    run_stop: String,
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
fn default_walk_start() -> String {
    "walk_start".to_string()
}
fn default_walk_stop() -> String {
    "walk_stop".to_string()
}
fn default_run_start() -> String {
    "run_start".to_string()
}
fn default_run_stop() -> String {
    "run_stop".to_string()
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
            walk_start: f.walk_start,
            walk_stop: f.walk_stop,
            run_start: f.run_start,
            run_stop: f.run_stop,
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
/// How far into the walk (seconds) a stop can still begin in step: the
/// stop's first 0.55 s are the walk's first half-cycle, within 3.5 cm
/// joint for joint on average (measured on Rocketbox's clips). Later in
/// the cycle the stop waits for the walk to come round (at most 0.52 s).
const WALK_STOP_IN_STEP: f32 = 0.55;
/// The same for the run: its stop matches the run's first 0.05 s only.
const RUN_STOP_IN_STEP: f32 = 0.05;
/// The short crossfade into a stop begun in step, over poses within a few
/// centimetres of each other.
const STEP_FADE: f32 = 0.1;

impl Hiker {
    /// What `speed` asks for, given the gait it's in: stopping and
    /// starting, and walking and running, switch a little apart, so a
    /// speed on the boundary doesn't flicker between clips.
    pub fn want(&self, speed: f32) -> Want {
        let middle = 0.5 * (self.walk_speed + self.run_speed);
        let moving = if self.gait.moving() {
            speed >= STOP
        } else {
            speed > START
        };
        if !moving {
            return Want::Stand;
        }
        let running = if self.gait.running() {
            speed > middle - RUN_BAND
        } else {
            speed > middle + RUN_BAND
        };
        if running {
            Want::Run
        } else {
            Want::Walk
        }
    }

    /// The clip change, if any, from the current gait toward `want`, with
    /// the current clip `time` seconds in and `ended` (a start or a stop
    /// played to its end). Rocketbox's starts end on their loop's first
    /// frame and its stops on the idle's, so those switches cut.
    pub fn next(&self, want: Want, time: f32, ended: bool) -> Option<Switch> {
        let to = |gait, time, fade, sync| {
            Some(Switch {
                gait,
                time,
                fade,
                sync,
            })
        };
        let fade = self.fade;
        match (self.gait, want) {
            (Gait::Idle, Want::Walk) => to(Gait::WalkStart, 0.0, fade, false),
            (Gait::Idle, Want::Run) => to(Gait::RunStart, 0.0, fade, false),
            (Gait::WalkStart | Gait::RunStart, Want::Stand) => to(Gait::Idle, 0.0, fade, false),
            (Gait::WalkStart, _) if ended => to(Gait::Walk, 0.0, 0.0, false),
            (Gait::RunStart, _) if ended => to(Gait::Run, 0.0, 0.0, false),
            (Gait::Walk, Want::Run) => to(Gait::Run, 0.0, fade, true),
            (Gait::Run, Want::Walk) => to(Gait::Walk, 0.0, fade, true),
            (Gait::Walk, Want::Stand) if time <= WALK_STOP_IN_STEP => {
                to(Gait::WalkStop, time, STEP_FADE, false)
            }
            (Gait::Run, Want::Stand) if time <= RUN_STOP_IN_STEP => {
                to(Gait::RunStop, time, STEP_FADE, false)
            }
            (Gait::WalkStop | Gait::RunStop, Want::Walk) => to(Gait::Walk, 0.0, fade, false),
            (Gait::WalkStop | Gait::RunStop, Want::Run) => to(Gait::Run, 0.0, fade, false),
            (Gait::WalkStop | Gait::RunStop, Want::Stand) if ended => {
                to(Gait::Idle, 0.0, 0.0, false)
            }
            _ => None,
        }
    }

    pub fn clip(&self, gait: Gait) -> &str {
        match gait {
            Gait::Idle => &self.idle,
            Gait::WalkStart => &self.walk_start,
            Gait::Walk => &self.walk,
            Gait::WalkStop => &self.walk_stop,
            Gait::RunStart => &self.run_start,
            Gait::Run => &self.run,
            Gait::RunStop => &self.run_stop,
        }
    }

    /// The clip's playback rate: a loop at the asked speed over its own,
    /// within reason; a start, a stop and the idle as they are.
    pub fn playback(&self, gait: Gait, speed: f32) -> f32 {
        match gait {
            Gait::Walk => (speed / self.walk_speed).clamp(0.5, 1.25),
            Gait::Run => (speed / self.run_speed).clamp(0.7, 1.25),
            _ => 1.0,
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
/// other parts with it). Reads the clips' lengths from the store; without
/// one (nothing is sampled then), a start or a stop counts as ended.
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

    let hikers: Vec<hecs::Entity> = args
        .world
        .query::<(&Hiker, &Transform, &Animator)>()
        .iter()
        .map(|(e, _)| e)
        .collect();
    for entity in hikers {
        let (mut hiker, mut transform, mut animator, motion) = {
            let mut q = args
                .world
                .query_one::<(&Hiker, &Transform, &Animator, Option<&RootMotion>)>(entity)
                .expect("entity came from a query over these components");
            let (h, t, a, m) = q.get().expect("entity has them");
            (h.clone(), *t, a.clone(), m.copied().unwrap_or_default())
        };

        transform.position = position - Vec3::Y * hiker.feet;
        // The clips' own turn the tick before (ADR-0088), which the pose
        // is drawn ahead by, then toward where the player's going.
        let (mut yaw, _, _) = transform.rotation.to_euler(EulerRot::YXZ);
        yaw += motion.turn;
        if speed > STOP {
            yaw = turn_toward(yaw, facing(heading), hiker.turn_rate * args.dt);
        }
        transform.rotation = Quat::from_rotation_y(yaw);

        let named = |e: SystemError| {
            let label = entity_label(args.world, entity);
            SystemError::new(e.code, format!("entity {label}'s Hiker: {}", e.message))
                .with_entity(label)
        };
        // A start or a stop has ended once its clock reaches its length.
        let ended = if hiker.gait.once() {
            let info = clip_info(args.resources, &animator, &animator.clip).map_err(named)?;
            info.is_none_or(|c| animator.time >= c.duration)
        } else {
            false
        };
        let want = hiker.want(speed);
        if let Some(switch) = hiker.next(want, animator.time, ended) {
            animator.clip = hiker.clip(switch.gait).to_string();
            animator.time = switch.time;
            animator.fade = switch.fade;
            animator.sync = switch.sync;
            animator.looping = !switch.gait.once();
            hiker.gait = switch.gait;
        }
        animator.speed = hiker.playback(hiker.gait, speed);

        if let Ok(mut t) = args.world.get::<&mut Transform>(entity) {
            *t = transform;
        }
        if let Ok(mut a) = args.world.get::<&mut Animator>(entity) {
            *a = animator;
        }
        if let Ok(mut h) = args.world.get::<&mut Hiker>(entity) {
            *h = hiker;
        }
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
            walk_start: default_walk_start(),
            walk_stop: default_walk_stop(),
            run_start: default_run_start(),
            run_stop: default_run_stop(),
            walk_speed: default_walk_speed(),
            run_speed: default_run_speed(),
            turn_rate: default_turn_rate(),
            fade: default_fade(),
            feet: default_feet(),
            gait,
        }
    }

    #[test]
    fn what_the_speed_asks_for_has_hysteresis() {
        assert_eq!(hiker(Gait::Idle).want(0.08), Want::Stand);
        assert_eq!(hiker(Gait::Walk).want(0.08), Want::Walk);
        assert_eq!(hiker(Gait::WalkStart).want(0.08), Want::Walk);
        assert_eq!(hiker(Gait::WalkStop).want(0.08), Want::Stand);
        assert_eq!(hiker(Gait::Walk).want(0.03), Want::Stand);
        assert_eq!(hiker(Gait::Idle).want(0.13), Want::Walk);
        assert_eq!(hiker(Gait::Idle).want(1.4), Want::Walk);
        // Walk and run switch either side of 2.235 m/s.
        assert_eq!(hiker(Gait::Walk).want(2.3), Want::Walk);
        assert_eq!(hiker(Gait::Walk).want(2.4), Want::Run);
        assert_eq!(hiker(Gait::Run).want(2.2), Want::Run);
        assert_eq!(hiker(Gait::Run).want(2.0), Want::Walk);
        assert_eq!(hiker(Gait::Idle).want(3.07), Want::Run);
        assert_eq!(hiker(Gait::Run).want(0.0), Want::Stand);
    }

    #[test]
    fn starts_lead_into_the_loops_and_stops_into_the_idle() {
        let gait = |h: Hiker, want, time, ended| h.next(want, time, ended).map(|s| s.gait);
        assert_eq!(
            gait(hiker(Gait::Idle), Want::Walk, 3.0, false),
            Some(Gait::WalkStart)
        );
        assert_eq!(
            gait(hiker(Gait::Idle), Want::Run, 3.0, false),
            Some(Gait::RunStart)
        );
        assert_eq!(gait(hiker(Gait::Idle), Want::Stand, 3.0, false), None);
        // A start plays to its end, then the loop from its top, cut.
        assert_eq!(gait(hiker(Gait::WalkStart), Want::Walk, 0.5, false), None);
        let into_walk = hiker(Gait::WalkStart)
            .next(Want::Walk, 0.967, true)
            .unwrap();
        assert_eq!(
            (into_walk.gait, into_walk.time, into_walk.fade),
            (Gait::Walk, 0.0, 0.0)
        );
        assert_eq!(
            gait(hiker(Gait::RunStart), Want::Run, 0.633, true),
            Some(Gait::Run)
        );
        // Let go during a start: back to the idle.
        assert_eq!(
            gait(hiker(Gait::WalkStart), Want::Stand, 0.2, false),
            Some(Gait::Idle)
        );
        // Walk and run cross in step.
        let up = hiker(Gait::Walk).next(Want::Run, 0.4, false).unwrap();
        assert!(up.sync && up.gait == Gait::Run && up.fade > 0.0);
        assert!(hiker(Gait::Run).next(Want::Walk, 0.4, false).unwrap().sync);
        // A stop begins in step: early in the walk at the walk's time,
        // late in it once the walk comes round.
        let stop = hiker(Gait::Walk).next(Want::Stand, 0.3, false).unwrap();
        assert_eq!(
            (stop.gait, stop.time, stop.sync),
            (Gait::WalkStop, 0.3, false)
        );
        assert_eq!(gait(hiker(Gait::Walk), Want::Stand, 0.8, false), None);
        assert_eq!(gait(hiker(Gait::Run), Want::Stand, 0.4, false), None);
        assert_eq!(
            gait(hiker(Gait::Run), Want::Stand, 0.01, false),
            Some(Gait::RunStop)
        );
        // A stop plays to its end, then the idle, cut; asked to go again,
        // it walks.
        assert_eq!(gait(hiker(Gait::WalkStop), Want::Stand, 1.0, false), None);
        let idle = hiker(Gait::WalkStop).next(Want::Stand, 2.0, true).unwrap();
        assert_eq!((idle.gait, idle.fade), (Gait::Idle, 0.0));
        assert_eq!(
            gait(hiker(Gait::RunStop), Want::Walk, 0.5, false),
            Some(Gait::Walk)
        );
        assert!(Gait::WalkStop.once() && !Gait::Walk.once() && !Gait::Idle.once());
    }

    #[test]
    fn loops_play_at_the_asked_pace() {
        let h = hiker(Gait::Walk);
        assert_eq!(h.playback(Gait::Walk, 1.4), 1.0);
        assert_eq!(h.playback(Gait::Walk, 0.2), 0.5);
        assert!((h.playback(Gait::Run, 3.07) - 1.0).abs() < 1e-6);
        assert_eq!(h.playback(Gait::Idle, 0.0), 1.0);
        assert_eq!(h.playback(Gait::WalkStart, 0.3), 1.0);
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
            (&*hiker.idle, &*hiker.walk, &*hiker.run, &*hiker.walk_stop),
            ("i", "walk", "run", "walk_stop")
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
