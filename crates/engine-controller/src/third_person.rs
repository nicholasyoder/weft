//! Third-person movement, gait and camera (ADR-0090), beside the
//! first-person controller (ADR-0046).
//!
//! - [`ThirdPerson`] sits on the player body, a kinematic capsule. WASD
//!   asks to go relative to the camera's view, Shift runs (in any
//!   direction: the body faces where it goes), Space jumps. The body, or
//!   the `model` it carries, turns toward where it's asked to go at
//!   `turn_rate`. With a `MovedBy` the body is carried by its animator's
//!   clips (ADR-0088), whose own turn the facing takes too, and turned
//!   any further about the foot they stand it on (ADR-0096); without one it
//!   moves at its steered speed. `velocity` is what got through: walking
//!   into a trunk, it's zero.
//! - [`Locomotion`] sits on the entity with the `Animator` that the body
//!   carries (its `model`, or the body itself) and names the clips the
//!   gait is chosen from: idle, walk and run, and optionally their starts
//!   and stops. The body's system chooses the clip each tick from what the
//!   player asks for (standing, walking, running) and whether the way is
//!   blocked, and hands starts and stops over when they end (`clip_info`).
//!   Standing and facing away from where the camera looks, it turns on the
//!   spot by the turn clips it names, if any (ADR-0096).
//! - [`ThirdPersonCamera`] sits on the `Camera`. Its yaw and pitch turn
//!   with the mouse and the arrow keys and its distance zooms with the
//!   wheel (in `third_person`, before the body moves, so the move is
//!   relative to this tick's view); `third_person_camera`, after
//!   "physics", puts it behind the body and keeps it out of geometry by
//!   sweeping a sphere from the pivot: pulled in at once, let back out
//!   eased, and the zoom eased.
//!
//! Like the first-person controller, nothing moves in a batch command
//! without `Input`.

use std::f32::consts::{FRAC_PI_2, FRAC_PI_3, FRAC_PI_4, PI, TAU};

use engine_anim::{
    clip_info, moved_by, turn_left_in_clip, Animator, FootIk, RootMotion, RootMotionMode,
    StateMachine, Steer,
};
use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::{entity_label, AssetsDir, Camera, Input, SceneName, Transform};
use engine_physics::{water_time, PhysicsError, PhysicsState, Waters};
use glam::{Quat, Vec2, Vec3};
use serde::{Deserialize, Serialize};

use crate::common::{body_filter, body_shape, ground_under, steer, wading, Controls, Rates};
use crate::PITCH_LIMIT;

/// Which way a model faces before it's turned.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModelForward {
    /// +Z, glTF's forward and what `engine import` keeps.
    #[default]
    #[serde(rename = "+z")]
    PlusZ,
    #[serde(rename = "-z")]
    MinusZ,
}

/// The third-person body, on a kinematic capsule (`RigidBody`,
/// `Collider` and `Transform`). Every value must be finite; speeds,
/// accelerations, `jump_height` and `gravity` must be non-negative and
/// `turn_rate` positive (`SCENE_COMPONENT_ERROR`). Step-up height and slope
/// limits live on the body's `CharacterSettings` component (ADR-0094).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "ThirdPersonFields")]
pub struct ThirdPerson {
    /// Metres a second walking and, with Shift, running. With a
    /// `MovedBy` the clips carry the body; these then only set the
    /// loops' playback (the asked speed over the gait's) and should be
    /// the clips' own (`engine import` reports `root_motion.speed`).
    pub walk_speed: f32,
    pub run_speed: f32,
    /// m/s² toward the asked speed, on the ground.
    pub acceleration: f32,
    /// m/s² stopping or reversing, on the ground.
    pub deceleration: f32,
    /// m/s² of steering in the air.
    pub air_acceleration: f32,
    pub jump_height: f32,
    pub gravity: f32,
    /// Radians a second the facing turns toward where it's asked to go.
    pub turn_rate: f32,
    /// The entity, by its scene name, placed on the body and turned to
    /// face its way every tick: a character's model (with its `Animator`
    /// and `Locomotion`). Without one the body itself turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Where the model's origin sits from the body's centre, in the
    /// facing's frame: `[0, -0.915, 0]` puts a model's feet at the bottom
    /// of a 1.8 m capsule.
    pub model_offset: Vec3,
    /// The way the model (or the body's mesh) faces unturned.
    pub model_forward: ModelForward,
    /// Where it faces: radians about +Y, 0 toward −Z (as a view's yaw).
    pub facing: f32,
    /// The velocity the player asks for, steered toward the keys' at the
    /// accelerations, world X/Z, m/s.
    pub wish: Vec2,
    /// What got through last tick, world X/Z, m/s: zero against a wall.
    pub velocity: Vec2,
    pub vertical: f32,
    pub grounded: bool,
    pub jump_held: bool,
    /// Whether Shift was held.
    pub running: bool,
    /// Whether the way the player asks to go is blocked head-on by
    /// something it can't climb, within a few centimetres.
    pub blocked: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ThirdPersonFields {
    #[serde(default = "default_walk_speed")]
    walk_speed: f32,
    #[serde(default = "default_run_speed")]
    run_speed: f32,
    #[serde(default = "default_acceleration")]
    acceleration: f32,
    #[serde(default = "default_deceleration")]
    deceleration: f32,
    #[serde(default = "default_air_acceleration")]
    air_acceleration: f32,
    #[serde(default = "default_jump_height")]
    jump_height: f32,
    #[serde(default = "default_gravity")]
    gravity: f32,
    #[serde(default = "default_body_turn_rate")]
    turn_rate: f32,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    model_offset: Vec3,
    #[serde(default)]
    model_forward: ModelForward,
    #[serde(default)]
    facing: f32,
    #[serde(default)]
    wish: Vec2,
    #[serde(default)]
    velocity: Vec2,
    #[serde(default)]
    vertical: f32,
    #[serde(default)]
    grounded: bool,
    #[serde(default)]
    jump_held: bool,
    #[serde(default)]
    running: bool,
    #[serde(default)]
    blocked: bool,
}

fn default_walk_speed() -> f32 {
    1.4
}
fn default_run_speed() -> f32 {
    3.5
}
fn default_acceleration() -> f32 {
    8.0
}
fn default_deceleration() -> f32 {
    12.0
}
fn default_air_acceleration() -> f32 {
    2.0
}
fn default_jump_height() -> f32 {
    0.4
}
fn default_gravity() -> f32 {
    9.81
}
fn default_body_turn_rate() -> f32 {
    9.0
}

impl TryFrom<ThirdPersonFields> for ThirdPerson {
    type Error = String;

    fn try_from(f: ThirdPersonFields) -> Result<Self, String> {
        let body = ThirdPerson {
            walk_speed: f.walk_speed,
            run_speed: f.run_speed,
            acceleration: f.acceleration,
            deceleration: f.deceleration,
            air_acceleration: f.air_acceleration,
            jump_height: f.jump_height,
            gravity: f.gravity,
            turn_rate: f.turn_rate,
            model: f.model,
            model_offset: f.model_offset,
            model_forward: f.model_forward,
            facing: f.facing,
            wish: f.wish,
            velocity: f.velocity,
            vertical: f.vertical,
            grounded: f.grounded,
            jump_held: f.jump_held,
            running: f.running,
            blocked: f.blocked,
        };
        body.validate()?;
        Ok(body)
    }
}

impl Default for ThirdPerson {
    fn default() -> Self {
        serde_json::from_str("{}").expect("the defaults are valid")
    }
}

impl ThirdPerson {
    /// Every value finite, the speeds, accelerations, `jump_height` and
    /// `gravity` non-negative, `turn_rate` positive and `model` not empty.
    /// The error names the field.
    pub fn validate(&self) -> Result<(), String> {
        for (name, value) in [
            ("walk_speed", self.walk_speed),
            ("run_speed", self.run_speed),
            ("acceleration", self.acceleration),
            ("deceleration", self.deceleration),
            ("air_acceleration", self.air_acceleration),
            ("jump_height", self.jump_height),
            ("gravity", self.gravity),
        ] {
            if !(value.is_finite() && value >= 0.0) {
                return Err(format!(
                    "ThirdPerson {name} must be a finite, non-negative number (got {value})"
                ));
            }
        }
        if !(self.turn_rate.is_finite() && self.turn_rate > 0.0) {
            return Err(format!(
                "ThirdPerson turn_rate must be a finite, positive number (got {})",
                self.turn_rate
            ));
        }
        for (name, value) in [
            ("model_offset.x", self.model_offset.x),
            ("model_offset.y", self.model_offset.y),
            ("model_offset.z", self.model_offset.z),
            ("facing", self.facing),
            ("wish.x", self.wish.x),
            ("wish.y", self.wish.y),
            ("velocity.x", self.velocity.x),
            ("velocity.y", self.velocity.y),
            ("vertical", self.vertical),
        ] {
            if !value.is_finite() {
                return Err(format!(
                    "ThirdPerson {name} must be a finite number (got {value})"
                ));
            }
        }
        if self.model.as_deref() == Some("") {
            return Err("ThirdPerson model must name an entity (or be left out)".to_string());
        }
        Ok(())
    }

    fn jump_speed(&self) -> f32 {
        (2.0 * self.gravity * self.jump_height).sqrt()
    }

    /// The rotation that turns the model (or the body) to its facing.
    pub fn rotation(&self) -> Quat {
        let turn = match self.model_forward {
            ModelForward::PlusZ => PI,
            ModelForward::MinusZ => 0.0,
        };
        Quat::from_rotation_y(self.facing + turn)
    }
}

/// The facing (yaw, 0 toward −Z) of a direction on the ground.
fn facing_of(direction: Vec3) -> f32 {
    (-direction.x).atan2(-direction.z)
}

/// The turn from `from` to `to`, the short way, within ±π.
fn angle_between(from: f32, to: f32) -> f32 {
    (to - from + PI).rem_euclid(TAU) - PI
}

/// `from` turned toward `to` by at most `step` radians, the short way,
/// and kept within ±π.
fn turn_toward(from: f32, to: f32, step: f32) -> f32 {
    let delta = angle_between(from, to);
    let turned = from + delta.clamp(-step, step);
    if turned.abs() > PI {
        (turned + PI).rem_euclid(TAU) - PI
    } else {
        turned
    }
}

/// The camera that orbits the (lowest-id) `ThirdPerson` body. Every value
/// must be finite; `0 < min_distance <= distance <= max_distance`,
/// `min_pitch < max_pitch` within ±1.5, a positive `radius`, and
/// non-negative `zoom_per_line`, `let_out` and `zoom_time`
/// (`SCENE_COMPONENT_ERROR`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "ThirdPersonCameraFields")]
pub struct ThirdPersonCamera {
    /// The view's yaw, radians about +Y, 0 looking down −Z; WASD moves
    /// relative to it.
    pub yaw: f32,
    /// The view's pitch, radians, negative looking down.
    pub pitch: f32,
    pub min_pitch: f32,
    pub max_pitch: f32,
    /// Radians of turn per raw mouse count.
    pub mouse_sensitivity: f32,
    /// Radians a second from the arrow keys.
    pub turn_rate: f32,
    /// Metres from the pivot back to the camera, with nothing in the way;
    /// the wheel zooms it between `min_distance` and `max_distance`.
    pub distance: f32,
    pub min_distance: f32,
    pub max_distance: f32,
    /// The share of the distance one line of scroll away from the player
    /// brings the camera in (a line back undoes it).
    pub zoom_per_line: f32,
    /// Metres from the body's centre up to the pivot the camera orbits.
    pub pivot: f32,
    /// Metres the camera sits right of the pivot (negative: left).
    pub shoulder: f32,
    /// The sphere swept from the pivot to the camera, metres: what's
    /// kept clear around the camera (its near plane).
    pub radius: f32,
    /// Seconds the camera takes to ease back out once what pulled it in
    /// is out of the way (a time constant: 63% of the way in that time);
    /// 0 is at once. Pulling in is always at once.
    pub let_out: f32,
    /// Seconds the zoom eases over, as `let_out`.
    pub zoom_time: f32,
    /// Written by the systems: the eased distance, and how far short of it
    /// the camera is pulled in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zoomed: Option<f32>,
    pub pulled_in: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ThirdPersonCameraFields {
    #[serde(default)]
    yaw: f32,
    #[serde(default = "default_pitch")]
    pitch: f32,
    #[serde(default = "default_min_pitch")]
    min_pitch: f32,
    #[serde(default = "default_max_pitch")]
    max_pitch: f32,
    #[serde(default = "default_mouse_sensitivity")]
    mouse_sensitivity: f32,
    #[serde(default = "default_turn_rate")]
    turn_rate: f32,
    #[serde(default = "default_distance")]
    distance: f32,
    #[serde(default = "default_min_distance")]
    min_distance: f32,
    #[serde(default = "default_max_distance")]
    max_distance: f32,
    #[serde(default = "default_zoom_per_line")]
    zoom_per_line: f32,
    #[serde(default = "default_pivot")]
    pivot: f32,
    #[serde(default = "default_shoulder")]
    shoulder: f32,
    #[serde(default = "default_radius")]
    radius: f32,
    #[serde(default = "default_let_out")]
    let_out: f32,
    #[serde(default = "default_zoom_time")]
    zoom_time: f32,
    #[serde(default)]
    zoomed: Option<f32>,
    #[serde(default)]
    pulled_in: f32,
}

fn default_pitch() -> f32 {
    -0.2
}
fn default_min_pitch() -> f32 {
    -1.0
}
fn default_max_pitch() -> f32 {
    0.6
}
fn default_mouse_sensitivity() -> f32 {
    0.022_f32.to_radians() * 3.0
}
fn default_turn_rate() -> f32 {
    100.0_f32.to_radians()
}
fn default_distance() -> f32 {
    3.0
}
fn default_min_distance() -> f32 {
    1.5
}
fn default_max_distance() -> f32 {
    8.0
}
fn default_zoom_per_line() -> f32 {
    0.15
}
fn default_pivot() -> f32 {
    0.65
}
fn default_shoulder() -> f32 {
    0.4
}
fn default_radius() -> f32 {
    0.2
}
fn default_let_out() -> f32 {
    0.3
}
fn default_zoom_time() -> f32 {
    0.12
}

impl TryFrom<ThirdPersonCameraFields> for ThirdPersonCamera {
    type Error = String;

    fn try_from(f: ThirdPersonCameraFields) -> Result<Self, String> {
        let camera = ThirdPersonCamera {
            yaw: f.yaw,
            pitch: f.pitch,
            min_pitch: f.min_pitch,
            max_pitch: f.max_pitch,
            mouse_sensitivity: f.mouse_sensitivity,
            turn_rate: f.turn_rate,
            distance: f.distance,
            min_distance: f.min_distance,
            max_distance: f.max_distance,
            zoom_per_line: f.zoom_per_line,
            pivot: f.pivot,
            shoulder: f.shoulder,
            radius: f.radius,
            let_out: f.let_out,
            zoom_time: f.zoom_time,
            zoomed: f.zoomed,
            pulled_in: f.pulled_in,
        };
        camera.validate()?;
        Ok(camera)
    }
}

impl Default for ThirdPersonCamera {
    fn default() -> Self {
        serde_json::from_str("{}").expect("the defaults are valid")
    }
}

impl ThirdPersonCamera {
    /// The checks the scene loader makes; the error names the field.
    pub fn validate(&self) -> Result<(), String> {
        for (name, value) in [
            ("yaw", self.yaw),
            ("pitch", self.pitch),
            ("min_pitch", self.min_pitch),
            ("max_pitch", self.max_pitch),
            ("mouse_sensitivity", self.mouse_sensitivity),
            ("turn_rate", self.turn_rate),
            ("distance", self.distance),
            ("min_distance", self.min_distance),
            ("max_distance", self.max_distance),
            ("zoom_per_line", self.zoom_per_line),
            ("pivot", self.pivot),
            ("shoulder", self.shoulder),
            ("radius", self.radius),
            ("let_out", self.let_out),
            ("zoom_time", self.zoom_time),
            ("zoomed", self.zoomed.unwrap_or(0.0)),
            ("pulled_in", self.pulled_in),
        ] {
            if !value.is_finite() {
                return Err(format!(
                    "ThirdPersonCamera {name} must be a finite number (got {value})"
                ));
            }
        }
        if !(self.min_distance > 0.0
            && self.min_distance <= self.distance
            && self.distance <= self.max_distance)
        {
            return Err(format!(
                "ThirdPersonCamera needs 0 < min_distance <= distance <= max_distance \
                 (got {} <= {} <= {})",
                self.min_distance, self.distance, self.max_distance
            ));
        }
        if self.min_pitch >= self.max_pitch
            || self.min_pitch < -PITCH_LIMIT
            || self.max_pitch > PITCH_LIMIT
        {
            return Err(format!(
                "ThirdPersonCamera min_pitch ({}) must be below max_pitch ({}), both within ±{PITCH_LIMIT}",
                self.min_pitch, self.max_pitch
            ));
        }
        if self.radius <= 0.0 {
            return Err(format!(
                "ThirdPersonCamera radius must be positive (got {})",
                self.radius
            ));
        }
        for (name, value) in [
            ("zoom_per_line", self.zoom_per_line),
            ("let_out", self.let_out),
            ("zoom_time", self.zoom_time),
            ("pulled_in", self.pulled_in),
        ] {
            if value < 0.0 {
                return Err(format!(
                    "ThirdPersonCamera {name} must not be negative (got {value})"
                ));
            }
        }
        if self.zoom_per_line >= 1.0 {
            return Err(format!(
                "ThirdPersonCamera zoom_per_line must be below 1 (got {})",
                self.zoom_per_line
            ));
        }
        Ok(())
    }

    /// The unit view direction.
    pub fn forward(&self) -> Vec3 {
        Quat::from_rotation_y(self.yaw) * Quat::from_rotation_x(self.pitch) * Vec3::NEG_Z
    }

    /// Turns by the tick's mouse and arrow keys, the pitch kept in range,
    /// and zooms by its scroll.
    fn look(&mut self, controls: &Controls, dt: f32) {
        self.yaw = self.yaw - controls.mouse.x * self.mouse_sensitivity
            + controls.turn.x * self.turn_rate * dt;
        if self.yaw.abs() > PI {
            self.yaw = (self.yaw + PI).rem_euclid(TAU) - PI;
        }
        self.pitch = (self.pitch - controls.mouse.y * self.mouse_sensitivity
            + controls.turn.y * self.turn_rate * dt)
            .clamp(self.min_pitch, self.max_pitch);
        if controls.scroll != 0.0 {
            self.distance = (self.distance * (1.0 - self.zoom_per_line).powf(controls.scroll))
                .clamp(self.min_distance, self.max_distance);
        }
    }
}

/// `value` eased toward `target` over a time constant of `time` seconds,
/// for one tick of `dt`: there at once with no time, and snapped to it
/// within a tenth of a millimetre, so a camera that has arrived holds
/// still exactly (a camera moving by a hair every frame is culled again
/// every frame).
fn ease(value: f32, target: f32, time: f32, dt: f32) -> f32 {
    if time <= 0.0 {
        return target;
    }
    let eased = target + (value - target) * (-dt / time).exp();
    if (eased - target).abs() < 1e-4 {
        target
    } else {
        eased
    }
}

/// What a gait is doing, as far as its clip goes.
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
    #[serde(rename = "turn_left_90")]
    TurnLeft90,
    #[serde(rename = "turn_right_90")]
    TurnRight90,
    #[serde(rename = "turn_left_180")]
    TurnLeft180,
    #[serde(rename = "turn_right_180")]
    TurnRight180,
}

impl Gait {
    /// Whether its clip plays once (a start, a stop or a turn) rather
    /// than loops.
    pub fn once(self) -> bool {
        !matches!(self, Gait::Idle | Gait::Walk | Gait::Run)
    }

    /// Which way it turns on the spot: 1 left, -1 right, `None` for a
    /// gait that isn't a turn.
    pub fn turning(self) -> Option<f32> {
        match self {
            Gait::TurnLeft90 | Gait::TurnLeft180 => Some(1.0),
            Gait::TurnRight90 | Gait::TurnRight180 => Some(-1.0),
            _ => None,
        }
    }
}

/// What the player asks of the gait this tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Want {
    Stand,
    Walk,
    Run,
    /// Asked to go, but the way is blocked head-on.
    Blocked,
    /// Standing, to face another way by this turn gait (ADR-0096).
    Turn(Gait),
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

/// The clips a carried character's gait is chosen from, by name in its
/// `Animator`'s set, on the entity with the `Animator` (ADR-0090). Every
/// time must be finite and non-negative, `fade` positive
/// (`SCENE_COMPONENT_ERROR`); a name not in the `Animator`'s clips fails
/// the tick (`ANIMATION_UNKNOWN_CLIP`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "LocomotionFields")]
pub struct Locomotion {
    pub idle: String,
    pub walk: String,
    pub run: String,
    /// Played once going from standing to the loop, which follows when it
    /// ends; without one, the loop starts at once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub walk_start: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_start: Option<String>,
    /// Played once letting go, the idle following when it ends; without
    /// one, the idle crossfades in at once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub walk_stop: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_stop: Option<String>,
    /// How far into the loop (seconds) its stop can begin at the loop's
    /// own time, the stop's first seconds being the loop's: later, the
    /// stop waits for the loop to come round. Without it, a stop begins
    /// from its top at once, crossfaded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub walk_stop_in_step: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_stop_in_step: Option<f32>,
    /// Played once to turn on the spot (ADR-0096), standing and facing
    /// more than `turn_threshold` away from where the camera looks (or,
    /// asked to go but blocked, from there): the 180s from 135°, the 90s
    /// under it, either filling in for a missing other (a 180 alone from
    /// 90°). Each clip's root motion must turn the way it's named
    /// (`CONTROLLER_TURN_CLIP`), and is scaled to end facing there.
    /// Without any, a standing figure keeps its facing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_left_90: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_right_90: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_left_180: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_right_180: Option<String>,
    /// Radians off it stands before it turns on the spot (60° by
    /// default), and the seconds it must have been, so that one sweep of
    /// the camera is one turn.
    pub turn_threshold: f32,
    pub turn_delay: f32,
    /// Seconds a change of clip crossfades over (walk ↔ run in step, into
    /// a start, back to the idle).
    pub fade: f32,
    /// Seconds the crossfade into a stop begun in step takes, over poses
    /// already close.
    pub step_fade: f32,
    /// Seconds a start hands over to its loop and a stop to the idle
    /// when they end: 0 (the default) cuts, for clips authored to end on
    /// the next one's first frame.
    pub handover_fade: f32,
    /// Written by the system: the gait it chose last, and the seconds
    /// it has faced more than `turn_threshold` off.
    pub gait: Gait,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub turn_wait: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LocomotionFields {
    #[serde(default = "default_idle")]
    idle: String,
    #[serde(default = "default_walk")]
    walk: String,
    #[serde(default = "default_run")]
    run: String,
    #[serde(default)]
    walk_start: Option<String>,
    #[serde(default)]
    run_start: Option<String>,
    #[serde(default)]
    walk_stop: Option<String>,
    #[serde(default)]
    run_stop: Option<String>,
    #[serde(default)]
    turn_left_90: Option<String>,
    #[serde(default)]
    turn_right_90: Option<String>,
    #[serde(default)]
    turn_left_180: Option<String>,
    #[serde(default)]
    turn_right_180: Option<String>,
    #[serde(default = "default_turn_threshold")]
    turn_threshold: f32,
    #[serde(default = "default_turn_delay")]
    turn_delay: f32,
    #[serde(default)]
    walk_stop_in_step: Option<f32>,
    #[serde(default)]
    run_stop_in_step: Option<f32>,
    #[serde(default = "default_fade")]
    fade: f32,
    #[serde(default = "default_step_fade")]
    step_fade: f32,
    #[serde(default)]
    handover_fade: f32,
    #[serde(default)]
    gait: Gait,
    #[serde(default)]
    turn_wait: f32,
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
fn default_fade() -> f32 {
    0.25
}
fn default_step_fade() -> f32 {
    0.1
}
fn default_turn_threshold() -> f32 {
    FRAC_PI_3
}
fn default_turn_delay() -> f32 {
    0.2
}
fn is_zero(value: &f32) -> bool {
    *value == 0.0
}

impl TryFrom<LocomotionFields> for Locomotion {
    type Error = String;

    fn try_from(f: LocomotionFields) -> Result<Self, String> {
        if !(f.fade.is_finite() && f.fade > 0.0) {
            return Err(format!(
                "Locomotion fade must be a finite, positive number (got {})",
                f.fade
            ));
        }
        for (name, value) in [
            ("step_fade", Some(f.step_fade)),
            ("handover_fade", Some(f.handover_fade)),
            ("walk_stop_in_step", f.walk_stop_in_step),
            ("run_stop_in_step", f.run_stop_in_step),
            ("turn_delay", Some(f.turn_delay)),
            ("turn_wait", Some(f.turn_wait)),
        ] {
            if let Some(value) = value {
                if !(value.is_finite() && value >= 0.0) {
                    return Err(format!(
                        "Locomotion {name} must be a finite, non-negative number (got {value})"
                    ));
                }
            }
        }
        if !(f.turn_threshold > 0.0 && f.turn_threshold < PI) {
            return Err(format!(
                "Locomotion turn_threshold must be radians between 0 and π (got {})",
                f.turn_threshold
            ));
        }
        for (name, clip) in [
            ("idle", Some(&f.idle)),
            ("walk", Some(&f.walk)),
            ("run", Some(&f.run)),
            ("walk_start", f.walk_start.as_ref()),
            ("run_start", f.run_start.as_ref()),
            ("walk_stop", f.walk_stop.as_ref()),
            ("run_stop", f.run_stop.as_ref()),
            ("turn_left_90", f.turn_left_90.as_ref()),
            ("turn_right_90", f.turn_right_90.as_ref()),
            ("turn_left_180", f.turn_left_180.as_ref()),
            ("turn_right_180", f.turn_right_180.as_ref()),
        ] {
            if clip.is_some_and(String::is_empty) {
                return Err(format!("Locomotion {name} must name a clip"));
            }
        }
        Ok(Locomotion {
            idle: f.idle,
            walk: f.walk,
            run: f.run,
            walk_start: f.walk_start,
            run_start: f.run_start,
            walk_stop: f.walk_stop,
            run_stop: f.run_stop,
            walk_stop_in_step: f.walk_stop_in_step,
            run_stop_in_step: f.run_stop_in_step,
            turn_left_90: f.turn_left_90,
            turn_right_90: f.turn_right_90,
            turn_left_180: f.turn_left_180,
            turn_right_180: f.turn_right_180,
            turn_threshold: f.turn_threshold,
            turn_delay: f.turn_delay,
            fade: f.fade,
            step_fade: f.step_fade,
            handover_fade: f.handover_fade,
            gait: f.gait,
            turn_wait: f.turn_wait,
        })
    }
}

impl Locomotion {
    /// The clip a gait plays, by name.
    pub fn clip(&self, gait: Gait) -> &str {
        match gait {
            Gait::Idle => &self.idle,
            Gait::Walk => &self.walk,
            Gait::Run => &self.run,
            Gait::WalkStart => self.walk_start.as_deref().unwrap_or(&self.walk),
            Gait::WalkStop => self.walk_stop.as_deref().unwrap_or(&self.idle),
            Gait::RunStart => self.run_start.as_deref().unwrap_or(&self.run),
            Gait::RunStop => self.run_stop.as_deref().unwrap_or(&self.idle),
            turn => self.turn_clip(turn).unwrap_or(&self.idle),
        }
    }

    /// The clip a turn gait plays, if it has one.
    fn turn_clip(&self, turn: Gait) -> Option<&str> {
        match turn {
            Gait::TurnLeft90 => self.turn_left_90.as_deref(),
            Gait::TurnRight90 => self.turn_right_90.as_deref(),
            Gait::TurnLeft180 => self.turn_left_180.as_deref(),
            Gait::TurnRight180 => self.turn_right_180.as_deref(),
            _ => None,
        }
    }

    /// The turn on the spot that takes it `angle` radians round (positive
    /// left), or `None` within `turn_threshold` or without a clip for it.
    pub fn turn_for(&self, angle: f32) -> Option<Gait> {
        let off = angle.abs();
        if off <= self.turn_threshold {
            return None;
        }
        let (quarter, half) = if angle > 0.0 {
            (Gait::TurnLeft90, Gait::TurnLeft180)
        } else {
            (Gait::TurnRight90, Gait::TurnRight180)
        };
        let has = |turn: Gait| self.turn_clip(turn).is_some();
        if has(half) && (off >= 0.75 * PI || (!has(quarter) && off >= FRAC_PI_2)) {
            Some(half)
        } else {
            has(quarter).then_some(quarter)
        }
    }

    /// Whether it stands: idle, or turning on the spot.
    fn stands(&self) -> bool {
        self.gait == Gait::Idle || self.gait.turning().is_some()
    }

    /// Every clip it names, for checking against the `Animator`'s set.
    fn clips(&self) -> impl Iterator<Item = &str> {
        [
            Some(&self.idle),
            Some(&self.walk),
            Some(&self.run),
            self.walk_start.as_ref(),
            self.run_start.as_ref(),
            self.walk_stop.as_ref(),
            self.run_stop.as_ref(),
            self.turn_left_90.as_ref(),
            self.turn_right_90.as_ref(),
            self.turn_left_180.as_ref(),
            self.turn_right_180.as_ref(),
        ]
        .into_iter()
        .flatten()
        .map(String::as_str)
    }

    /// The change of clip, if any, from the current gait toward `want`,
    /// the current clip `time` seconds in and `ended` (a start or a stop
    /// played to its end).
    pub fn next(&self, want: Want, time: f32, ended: bool) -> Option<Switch> {
        let to = |gait, time, fade, sync| {
            Some(Switch {
                gait,
                time,
                fade,
                sync,
            })
        };
        let (fade, handover) = (self.fade, self.handover_fade);
        let stop = |stop: &Option<String>, in_step: Option<f32>, stop_gait| match (stop, in_step) {
            (None, _) => to(Gait::Idle, 0.0, fade, false),
            (Some(_), None) => to(stop_gait, 0.0, fade, false),
            (Some(_), Some(window)) if time <= window => to(stop_gait, time, self.step_fade, false),
            // Wait for the loop to come round.
            (Some(_), Some(_)) => None,
        };
        // A turn on the spot starts from standing; moving, it's a stand.
        let want = match want {
            Want::Turn(turn) if !self.stands() || turn.turning().is_none() => Want::Stand,
            want => want,
        };
        // Standing, walking off goes the same way from the idle and from
        // a turn, which gives way at once.
        let standing = if self.stands() { Gait::Idle } else { self.gait };
        match (standing, want) {
            // Still off when it ends (or when idle), on into the turn.
            (Gait::Idle, Want::Turn(turn)) if self.gait == Gait::Idle || ended => {
                to(turn, 0.0, fade, false)
            }
            (Gait::Idle, Want::Stand | Want::Blocked | Want::Turn(_)) => {
                if self.gait != Gait::Idle && ended {
                    to(Gait::Idle, 0.0, handover, false)
                } else {
                    None
                }
            }
            // Blocked head-on, whatever it's doing: the idle, rather
            // than a loop or a stop treading into the wall.
            (_, Want::Blocked) => to(Gait::Idle, 0.0, fade, false),
            (Gait::Idle, Want::Walk) => match self.walk_start {
                Some(_) => to(Gait::WalkStart, 0.0, fade, false),
                None => to(Gait::Walk, 0.0, fade, false),
            },
            (Gait::Idle, Want::Run) => match self.run_start {
                Some(_) => to(Gait::RunStart, 0.0, fade, false),
                None => to(Gait::Run, 0.0, fade, false),
            },
            (Gait::WalkStart | Gait::RunStart, Want::Stand) => to(Gait::Idle, 0.0, fade, false),
            (Gait::WalkStart, _) if ended => to(Gait::Walk, 0.0, handover, false),
            (Gait::RunStart, _) if ended => to(Gait::Run, 0.0, handover, false),
            (Gait::Walk, Want::Run) => to(Gait::Run, 0.0, fade, true),
            (Gait::Run, Want::Walk) => to(Gait::Walk, 0.0, fade, true),
            (Gait::Walk, Want::Stand) => {
                stop(&self.walk_stop, self.walk_stop_in_step, Gait::WalkStop)
            }
            (Gait::Run, Want::Stand) => stop(&self.run_stop, self.run_stop_in_step, Gait::RunStop),
            (Gait::WalkStop | Gait::RunStop, Want::Walk) => to(Gait::Walk, 0.0, fade, false),
            (Gait::WalkStop | Gait::RunStop, Want::Run) => to(Gait::Run, 0.0, fade, false),
            (Gait::WalkStop | Gait::RunStop, Want::Stand) if ended => {
                to(Gait::Idle, 0.0, handover, false)
            }
            _ => None,
        }
    }
}

/// How far ahead (metres past the skin) the way is looked at for
/// something blocking it.
const PROBE: f32 = 0.12;
/// How far up the probe is lifted when the body doesn't step: over the
/// ground's own bumps, which the capsule's round bottom rides over.
const PROBE_LIFT: f32 = 0.05;
/// Head-on within ~37°: sliding along it, less than 60% of the asked
/// speed would get through.
const HEAD_ON: f32 = 0.8;

/// Whether going `direction` (unit, on the ground) is blocked head-on
/// within [`PROBE`] by something too steep to climb: the body's collider,
/// lifted over what it would step or ride onto, swept that way.
fn way_blocked(
    world: &hecs::World,
    physics: &PhysicsState,
    body: hecs::Entity,
    direction: Vec3,
    lift: f32,
) -> Result<bool, PhysicsError> {
    let Some((shape, centre, rotation)) = body_shape(world, body) else {
        return Ok(false);
    };
    let Some(hit) = physics.cast_shape_filtered(
        shape,
        centre + Vec3::Y * lift,
        rotation,
        direction,
        PROBE,
        &body_filter(world, &body),
    )?
    else {
        return Ok(false);
    };
    let wall = hit.normal.y < FRAC_PI_4.cos();
    let across = Vec2::new(hit.normal.x, hit.normal.z).normalize_or_zero();
    Ok(wall && across.dot(Vec2::new(direction.x, direction.z)) < -HEAD_ON)
}

/// The entity a `ThirdPerson.model` names, by its scene name (or a raw id
/// for one spawned in Rust).
fn named(world: &hecs::World, name: &str) -> Result<hecs::Entity, &'static str> {
    let mut found: Vec<hecs::Entity> = world
        .query::<&SceneName>()
        .iter()
        .filter(|(_, n)| n.0 == name)
        .map(|(e, _)| e)
        .collect();
    if found.is_empty() {
        found = world
            .iter()
            .map(|e| e.entity())
            .filter(|&e| world.get::<&SceneName>(e).is_err() && format!("{e:?}") == name)
            .collect();
    }
    match found.as_slice() {
        [one] => Ok(*one),
        [] => Err("no entity has that name"),
        _ => Err("more than one entity has that name"),
    }
}

/// What the gait needs from one body's tick.
struct Gaited {
    figure: hecs::Entity,
    want: Want,
    /// How far off it stands from where it's to face, radians: 0 when it
    /// has no turn on the spot to make up for it.
    turn: f32,
    /// How far off it is from where it's to face, whatever it's doing.
    off: f32,
    /// The asked velocity, steered; its speed is for the loops' playback.
    wish: Vec2,
    vertical: f32,
    grounded: bool,
    running: bool,
    walk_speed: f32,
    run_speed: f32,
}

/// What a body's turning on the spot needs to know of its figure
/// (ADR-0096), read before the body moves.
struct OnTheSpot {
    /// Radians off it stands before a turn.
    threshold: f32,
    /// The turn playing: which way (1 left, -1 right), and the radians
    /// its clip still has to turn.
    playing: Option<(f32, f32)>,
}

/// What turns a figure whose behaviour is a [`StateMachine`] (ADR-0100), by
/// the state it's in.
enum Steered {
    Free,
    Hold,
    /// By its clip: which way (1 left, -1 right) and the radians it still
    /// has to turn.
    Clip(f32, f32),
}

/// How `tp`'s figure is steered by its state machine: `None` without one.
fn steered(
    args: &mut SystemArgs,
    tp: &ThirdPerson,
    body: hecs::Entity,
) -> Result<Option<Steered>, SystemError> {
    let figure = match &tp.model {
        None => body,
        Some(name) => match named(args.world, name) {
            Ok(figure) => figure,
            Err(_) => return Ok(None),
        },
    };
    let animator = {
        let Ok(mut q) = args.world.query_one::<(&StateMachine, &Animator)>(figure) else {
            return Ok(None);
        };
        let Some((machine, animator)) = q.get() else {
            return Ok(None);
        };
        match machine.current().map(|s| s.steer) {
            None | Some(Steer::Free) => return Ok(Some(Steered::Free)),
            Some(Steer::Hold) => return Ok(Some(Steered::Hold)),
            // Not playing yet: it has nothing to turn by.
            Some(Steer::Clip) if machine.playing.is_empty() => return Ok(Some(Steered::Hold)),
            Some(Steer::Clip) => animator.clone(),
        }
    };
    let label = entity_label(args.world, figure);
    let wrong = |why: String| {
        let message =
            format!("entity {label}'s StateMachine is in a state with steer = \"clip\", but {why}");
        SystemError::new("CONTROLLER_TURN_CLIP", message).with_entity(label.clone())
    };
    if animator.root_motion != RootMotionMode::Controller {
        return Err(wrong(
            "its Animator's root_motion isn't \"controller\": the clip's turn wouldn't turn the body"
                .to_string(),
        ));
    }
    let info = clip_info(args.resources, &animator, &animator.clip);
    let Some(motion) = info.ok().flatten().and_then(|i| i.root_motion) else {
        return Ok(Some(Steered::Hold));
    };
    if motion.yaw.abs() < 0.1 {
        return Err(wrong(format!(
            "its clip '{}' turns {:.0}°",
            animator.clip,
            motion.yaw.to_degrees()
        )));
    }
    let left = turn_left_in_clip(args.resources, &animator)?.unwrap_or(0.0);
    Ok(Some(Steered::Clip(motion.yaw.signum(), left)))
}

/// `figure`'s turning on the spot: `None` unless it stands and has turn
/// clips to play from a store. They need its `Animator`'s root motion
/// left for the controller, which is what turns the facing.
fn on_the_spot(args: &mut SystemArgs, tp: &ThirdPerson, body: hecs::Entity) -> OnTheSpotResult {
    let figure = match &tp.model {
        None => body,
        // An unknown name is reported when the body's turn comes.
        Some(name) => match named(args.world, name) {
            Ok(figure) => figure,
            Err(_) => return Ok(None),
        },
    };
    let (locomotion, animator) = {
        let Ok(mut q) = args.world.query_one::<(&Locomotion, &Animator)>(figure) else {
            return Ok(None);
        };
        let Some((l, a)) = q.get() else {
            return Ok(None);
        };
        (l.clone(), a.clone())
    };
    if !TURNS.iter().any(|&t| locomotion.turn_clip(t).is_some()) {
        return Ok(None);
    }
    let label = entity_label(args.world, figure);
    if animator.root_motion != RootMotionMode::Controller {
        return Err(SystemError::new(
            "CONTROLLER_TURN_CLIP",
            format!(
                "entity {label}'s Locomotion names clips to turn on the spot by, but its \
                 Animator's root_motion isn't \"controller\": their turn wouldn't turn the body"
            ),
        )
        .with_entity(label));
    }
    if !locomotion.stands() || args.resources.get::<AssetsDir>().is_none() {
        return Ok(None);
    }
    let playing = match locomotion.gait.turning() {
        // A clip switched to but not in the set is choose_gait's to report.
        Some(way) if animator.clips.contains_key(&animator.clip) => {
            let left = turn_left_in_clip(args.resources, &animator)
                .map_err(|e| {
                    SystemError::new(
                        e.code,
                        format!("entity {label}'s Locomotion: {}", e.message),
                    )
                    .with_entity(label)
                })?
                .unwrap_or(0.0);
            Some((way, left))
        }
        _ => None,
    };
    Ok(Some(OnTheSpot {
        threshold: locomotion.turn_threshold,
        playing,
    }))
}

type OnTheSpotResult = Result<Option<OnTheSpot>, SystemError>;

const TURNS: [Gait; 4] = [
    Gait::TurnLeft90,
    Gait::TurnRight90,
    Gait::TurnLeft180,
    Gait::TurnRight180,
];

/// The most a turn clip's own turn is sped up to land where it's to face:
/// a 90 covers up to 135°, less what its fade in takes. Down, it's to nothing: the camera swung back.
const MAX_TURN_SCALE: f32 = 2.0;

/// How much of a turn clip's own turn to take this tick, for it to end
/// `off` radians round: `turn` is its turn this tick and `left` what
/// comes after. Even over what's left, so nothing pops as the target
/// moves.
fn turn_scale(way: f32, off: f32, turn: f32, left: f32) -> f32 {
    // On round the way it turns, past the half turn.
    let mut ahead = off * way;
    if ahead < -FRAC_PI_2 {
        ahead += TAU;
    }
    let clip = (turn + left) * way;
    if clip < 1e-3 {
        return 1.0;
    }
    (ahead / clip).clamp(0.0, MAX_TURN_SCALE)
}

/// Look, move, turn and choose the gait. Must run before "physics",
/// which consumes the kinematic targets it stages, and before
/// "animation", which plays the clip it chooses.
pub fn third_person_system(args: &mut SystemArgs) -> Result<(), SystemError> {
    crate::teleport::teleport_asked::<ThirdPerson>(args)?;
    let dt = args.dt;
    let controls = Controls::read(args.resources.get::<Input>());
    let waters = Waters::of(args.world, water_time(args.tick, args.dt));

    let mut bodies: Vec<(hecs::Entity, ThirdPerson)> = args
        .world
        .query::<&ThirdPerson>()
        .iter()
        .map(|(e, tp)| (e, tp.clone()))
        .collect();
    bodies.sort_by_key(|(e, _)| e.to_bits());
    let Some(&(first, _)) = bodies.first() else {
        return Ok(());
    };

    // This tick's view, before the move that's relative to it.
    let mut cameras: Vec<(hecs::Entity, ThirdPersonCamera)> = args
        .world
        .query::<&ThirdPersonCamera>()
        .iter()
        .map(|(e, c)| (e, *c))
        .collect();
    cameras.sort_by_key(|(e, _)| e.to_bits());
    for (_, camera) in &mut cameras {
        camera.look(&controls, dt);
    }
    let view = Quat::from_rotation_y(cameras.first().map_or(0.0, |(_, c)| c.yaw));
    let asked = view * Vec3::new(controls.walk.x, 0.0, controls.walk.y);
    // Where it's to face: where it's asked to go, or standing, where the
    // camera looks.
    let toward = if asked != Vec3::ZERO {
        Some(facing_of(asked))
    } else {
        cameras.first().map(|(_, c)| c.yaw)
    };
    let mut spots = Vec::with_capacity(bodies.len());
    for (entity, tp) in &bodies {
        spots.push((on_the_spot(args, tp, *entity)?, steered(args, tp, *entity)?));
    }

    let mut placements: Vec<(hecs::Entity, Transform)> = Vec::new();
    let mut gaits: Vec<Gaited> = Vec::new();
    {
        // No physics in the scene: nothing can move the body (ADR-0080).
        let Some(state) = args.resources.get_mut::<PhysicsState>() else {
            return Err(PhysicsError::UnknownBody {
                entity: String::new(),
            }
            .named(args.world, first)
            .into());
        };
        for ((entity, tp), (spot, steered)) in bodies.iter_mut().zip(&spots) {
            let entity = *entity;
            let label = || entity_label(args.world, entity);
            let figure = match &tp.model {
                None => entity,
                Some(name) => named(args.world, name).map_err(|why| {
                    SystemError::new(
                        "CONTROLLER_UNKNOWN_MODEL",
                        format!(
                            "entity {}'s ThirdPerson model is '{name}', but {why}",
                            label()
                        ),
                    )
                    .with_entity(label())
                })?,
            };
            if tp.model.is_some() && figure == entity {
                return Err(SystemError::new(
                    "CONTROLLER_UNKNOWN_MODEL",
                    format!(
                        "entity {}'s ThirdPerson model names the body itself: leave model \
                         out for the body to turn",
                        label()
                    ),
                )
                .with_entity(label()));
            }
            let physics = |e: PhysicsError| SystemError::from(e.named(args.world, entity));
            let invalid = |e: SystemError| e.with_entity(label());

            // Placed just over the ground, it stands from its first tick
            // (hiker P19).
            if !tp.grounded && tp.vertical <= 0.0 {
                tp.grounded = ground_under(args.world, state, entity)
                    .map_err(physics)
                    .map_err(invalid)?;
            }
            tp.running = controls.run;
            let speed = if tp.running {
                tp.run_speed
            } else {
                tp.walk_speed
            };
            let water = wading(args.world, &waters, entity);
            let rates = Rates {
                acceleration: tp.acceleration,
                deceleration: tp.deceleration,
                air: tp.air_acceleration,
            };
            tp.wish = steer(
                tp.wish,
                Vec2::new(asked.x, asked.z) * (speed * water.speed),
                tp.grounded,
                rates,
                dt,
            );
            let lift = state.character_settings(entity).step_height.max(PROBE_LIFT);
            tp.blocked = asked != Vec3::ZERO
                && tp.grounded
                && way_blocked(args.world, state, entity, asked, lift)
                    .map_err(physics)
                    .map_err(invalid)?;

            // A body carried by clips (ADR-0088) goes where their ground
            // motion went last tick, not at its asked speed.
            let carried = moved_by(args.world, entity)?;
            if controls.jump && !tp.jump_held && tp.grounded {
                tp.vertical = tp.jump_speed();
                tp.grounded = false;
            }
            tp.jump_held = controls.jump;
            tp.vertical = (tp.vertical - tp.gravity * dt).max(-water.fall);

            // The facing: the clips' own turn the tick before (ADR-0088),
            // then toward where the player asks to go.
            let animator = args
                .world
                .get::<&Animator>(figure)
                .ok()
                .map(|a| (*a).clone());
            let motion = animator
                .as_ref()
                .filter(|a| a.root_motion == RootMotionMode::Controller)
                .and_then(|_| args.world.get::<&RootMotion>(figure).ok().map(|m| *m))
                .unwrap_or_default();
            tp.facing += motion.turn;
            let offset = tp.rotation() * tp.model_offset;
            let unsteered = tp.facing;
            // Standing with clips to turn by (ADR-0096), a turn playing
            // carries the facing round, scaled to end the right way, and
            // one it's waiting to start isn't steered instead.
            let spot = spot
                .as_ref()
                .filter(|_| tp.grounded && (asked == Vec3::ZERO || tp.blocked));
            let off = toward.map_or(0.0, |to| angle_between(tp.facing, to));
            match spot {
                _ if matches!(steered, Some(Steered::Hold)) => {}
                _ if matches!(steered, Some(Steered::Clip(..))) => {
                    if let Some(Steered::Clip(way, left)) = steered {
                        let scale = turn_scale(*way, off + motion.turn, motion.turn, *left);
                        tp.facing += (scale - 1.0) * motion.turn;
                    }
                }
                Some(OnTheSpot {
                    playing: Some((way, left)),
                    ..
                }) => {
                    // `off` is with this tick's own turn already taken.
                    let scale = turn_scale(*way, off + motion.turn, motion.turn, *left);
                    tp.facing += (scale - 1.0) * motion.turn;
                }
                Some(spot) if off.abs() > spot.threshold => {}
                _ if asked != Vec3::ZERO => {
                    tp.facing = turn_toward(tp.facing, facing_of(asked), tp.turn_rate * dt);
                }
                _ => {}
            }
            if tp.facing.abs() > PI {
                tp.facing = angle_between(0.0, tp.facing);
            }
            let off = toward.map_or(0.0, |to| angle_between(tp.facing, to));
            let turn = if spot.is_some() { off } else { 0.0 };
            let rotation = tp.rotation();

            let along = match carried {
                // Steered off the clips' own way, a carried body turns on
                // the foot it stands on, not on its origin (ADR-0096):
                // the clips put that foot down over the ground.
                Some(carried) => {
                    let steered = angle_between(unsteered, tp.facing);
                    let pivoted = if tp.grounded {
                        motion.pivoted(steered, offset)
                    } else {
                        Vec3::ZERO
                    };
                    Vec2::new(
                        carried.translation.x + pivoted.x,
                        carried.translation.z + pivoted.z,
                    )
                }
                None => tp.wish * dt,
            };
            let along = along + water.carried * dt;
            let desired = Vec3::new(along.x, tp.vertical * dt, along.y);
            let result = state.move_character(entity, desired).map_err(physics)?;
            tp.velocity = Vec2::new(result.translation.x, result.translation.z) / dt;
            tp.grounded = result.grounded;
            if tp.grounded && tp.vertical < 0.0 {
                tp.vertical = 0.0;
            }
            if tp.vertical > 0.0 && result.translation.y < desired.y - 1e-4 {
                tp.vertical = 0.0;
            }
            let transform = *args
                .world
                .get::<&Transform>(entity)
                .map_err(|_| physics(PhysicsError::UnknownBody { entity: label() }))?;
            if figure == entity {
                if transform.rotation != rotation {
                    state
                        .set_character_rotation(entity, rotation)
                        .map_err(physics)?;
                }
            } else {
                let mut placed = args
                    .world
                    .get::<&Transform>(figure)
                    .map(|t| *t)
                    .unwrap_or_default();
                placed.position =
                    transform.position + result.translation + rotation * tp.model_offset;
                placed.rotation = rotation;
                placements.push((figure, placed));
            }

            if animator.is_some() {
                let want = match (asked != Vec3::ZERO, tp.blocked, tp.running) {
                    (false, ..) => Want::Stand,
                    (true, true, _) => Want::Blocked,
                    (true, false, true) => Want::Run,
                    (true, false, false) => Want::Walk,
                };
                gaits.push(Gaited {
                    figure,
                    want,
                    turn,
                    off,
                    wish: tp.wish,
                    vertical: tp.vertical,
                    grounded: tp.grounded,
                    running: tp.running,
                    walk_speed: tp.walk_speed,
                    run_speed: tp.run_speed,
                });
            }
        }
    }

    for (entity, tp) in bodies {
        if let Ok(mut c) = args.world.get::<&mut ThirdPerson>(entity) {
            *c = tp;
        }
    }
    for (entity, camera) in cameras {
        if let Ok(mut c) = args.world.get::<&mut ThirdPersonCamera>(entity) {
            *c = camera;
        }
    }
    for (entity, placed) in placements {
        if let Ok(mut t) = args.world.get::<&mut Transform>(entity) {
            if *t != placed {
                *t = placed;
            }
        }
    }
    for gaited in gaits {
        inform(args.world, &gaited);
        choose_gait(args, gaited)?;
    }
    Ok(())
}

/// Tells the figure's [`StateMachine`] and [`FootIk`], if it has them, how
/// its body goes (ADR-0100).
fn inform(world: &mut hecs::World, gaited: &Gaited) {
    let machine = world.get::<&StateMachine>(gaited.figure).ok();
    if let Some(mut machine) = machine.map(|m| (*m).clone()) {
        let going = matches!(gaited.want, Want::Walk | Want::Run);
        machine.set("speed", gaited.wish.length());
        machine.set("vertical", gaited.vertical);
        machine.set("turn", gaited.off);
        machine.set_flag("moving", going);
        machine.set_flag("running", gaited.running);
        machine.set_flag("blocked", gaited.want == Want::Blocked);
        machine.set_flag("grounded", gaited.grounded);
        machine.velocity = Some(gaited.wish.to_array());
        if let Ok(mut m) = world.get::<&mut StateMachine>(gaited.figure) {
            *m = machine;
        }
    }
    let airborne = !gaited.grounded;
    let differs = world
        .get::<&FootIk>(gaited.figure)
        .is_ok_and(|ik| ik.airborne != airborne);
    if differs {
        if let Ok(mut ik) = world.get::<&mut FootIk>(gaited.figure) {
            ik.airborne = airborne;
        }
    }
}

/// Picks the figure's clip from what the player asks for, if it has a
/// `Locomotion`.
fn choose_gait(args: &mut SystemArgs, gaited: Gaited) -> Result<(), SystemError> {
    let entity = gaited.figure;
    let (mut locomotion, mut animator) = {
        let Ok(mut q) = args.world.query_one::<(&Locomotion, &Animator)>(entity) else {
            return Ok(());
        };
        let Some((l, a)) = q.get() else {
            return Ok(());
        };
        (l.clone(), a.clone())
    };
    let label = entity_label(args.world, entity);
    if let Some(missing) = locomotion
        .clips()
        .find(|clip| !animator.clips.contains_key(*clip))
    {
        return Err(SystemError::new(
            "ANIMATION_UNKNOWN_CLIP",
            format!(
                "entity {label}'s Locomotion names clip '{missing}', which isn't in its \
                 Animator's clips ({})",
                animator
                    .clips
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )
        .with_entity(label));
    }
    // A start or a stop has ended once its clock reaches its length;
    // without a store (nothing is sampled), at once.
    let ended = if locomotion.gait.once() {
        let info = clip_info(args.resources, &animator, &animator.clip).map_err(|e| {
            SystemError::new(
                e.code,
                format!("entity {label}'s Locomotion: {}", e.message),
            )
            .with_entity(label.clone())
        })?;
        info.is_none_or(|c| animator.time >= c.duration)
    } else {
        false
    };
    // Off for long enough, a turn on the spot (ADR-0096).
    let turn = locomotion.turn_for(gaited.turn);
    locomotion.turn_wait = if turn.is_some() {
        (locomotion.turn_wait + args.dt).min(locomotion.turn_delay)
    } else {
        0.0
    };
    let want = match turn {
        Some(turn) if locomotion.turn_wait >= locomotion.turn_delay => Want::Turn(turn),
        _ => gaited.want,
    };
    if let Some(switch) = locomotion.next(want, animator.time, ended) {
        if let Some(way) = switch.gait.turning() {
            check_turn(args, &animator, locomotion.clip(switch.gait), way, &label)?;
        }
        animator.clip = locomotion.clip(switch.gait).to_string();
        animator.time = switch.time;
        animator.fade = switch.fade;
        animator.sync = switch.sync;
        animator.looping = !switch.gait.once();
        locomotion.gait = switch.gait;
    }
    // The loops at the asked speed over their own, within reason.
    animator.speed = match locomotion.gait {
        Gait::Walk if gaited.walk_speed > 0.0 => {
            (gaited.wish.length() / gaited.walk_speed).clamp(0.5, 1.25)
        }
        Gait::Run if gaited.run_speed > 0.0 => {
            (gaited.wish.length() / gaited.run_speed).clamp(0.7, 1.25)
        }
        _ => 1.0,
    };
    if let Ok(mut a) = args.world.get::<&mut Animator>(entity) {
        if *a != animator {
            *a = animator;
        }
    }
    if let Ok(mut l) = args.world.get::<&mut Locomotion>(entity) {
        *l = locomotion;
    }
    Ok(())
}

/// That a clip about to turn `label`'s figure on the spot turns the way
/// it's named for: one that doesn't would never get there.
fn check_turn(
    args: &mut SystemArgs,
    animator: &Animator,
    clip: &str,
    way: f32,
    label: &str,
) -> Result<(), SystemError> {
    let info = clip_info(args.resources, animator, clip).map_err(|e| {
        SystemError::new(
            e.code,
            format!("entity {label}'s Locomotion: {}", e.message),
        )
        .with_entity(label.to_string())
    })?;
    // One stored without its motion is the animation's to report.
    let Some(motion) = info.and_then(|i| i.root_motion) else {
        return Ok(());
    };
    if motion.yaw * way < 0.1 {
        return Err(SystemError::new(
            "CONTROLLER_TURN_CLIP",
            format!(
                "entity {label}'s Locomotion turns {} on the spot by clip '{clip}', whose root \
                 motion turns {:.0}° (positive is left)",
                if way > 0.0 { "left" } else { "right" },
                motion.yaw.to_degrees()
            ),
        )
        .with_entity(label.to_string()));
    }
    Ok(())
}

/// Places every `ThirdPersonCamera` behind the lowest-id `ThirdPerson`
/// body: the pivot `pivot` above its centre, the camera `shoulder` to the
/// right and the eased distance back along the view, kept out of what a
/// sphere of `radius` swept from the pivot hits. Must run after
/// "physics" (this tick's position).
pub fn third_person_camera_system(args: &mut SystemArgs) -> Result<(), SystemError> {
    place_cameras(args.world, args.resources.get::<PhysicsState>(), args.dt)
}

/// Places the cameras, `dt` on from the last time.
pub(crate) fn place_cameras(
    world: &mut hecs::World,
    physics: Option<&PhysicsState>,
    dt: f32,
) -> Result<(), SystemError> {
    let mut bodies: Vec<(hecs::Entity, Vec3)> = world
        .query::<(&ThirdPerson, &Transform)>()
        .iter()
        .map(|(e, (_, t))| (e, t.position))
        .collect();
    bodies.sort_by_key(|(e, _)| e.to_bits());
    let Some(&(body, centre)) = bodies.first() else {
        return Ok(());
    };
    let mut cameras: Vec<(hecs::Entity, ThirdPersonCamera)> = world
        .query::<(&ThirdPersonCamera, &Camera)>()
        .iter()
        .map(|(e, (c, _))| (e, *c))
        .collect();
    cameras.sort_by_key(|(e, _)| e.to_bits());
    let mut placed = Vec::with_capacity(cameras.len());
    for (entity, mut rig) in cameras {
        let zoomed = ease(
            rig.zoomed.unwrap_or(rig.distance),
            rig.distance,
            rig.zoom_time,
            dt,
        );
        rig.zoomed = Some(zoomed);
        let forward = rig.forward();
        let right = Quat::from_rotation_y(rig.yaw) * Vec3::X;
        let pivot = centre + Vec3::Y * rig.pivot;
        let boom = right * rig.shoulder - forward * zoomed;
        let length = boom.length();
        let direction = boom / length;
        let clear = match physics {
            Some(physics) => physics
                .cast_shape(
                    engine_physics::CastShape::Sphere { radius: rig.radius },
                    pivot,
                    Quat::IDENTITY,
                    direction,
                    length,
                    Some(body),
                )
                .map_err(|e| SystemError::from(e.named(world, body)))?
                .map_or(length, |hit| hit.distance),
            None => length,
        };
        // In at once; back out eased.
        let short = length - clear;
        rig.pulled_in = if short >= rig.pulled_in {
            short
        } else {
            ease(rig.pulled_in, short, rig.let_out, dt)
        };
        let eye = pivot + direction * (length - rig.pulled_in).max(0.0);
        let target = pivot + right * rig.shoulder + forward * 20.0;
        placed.push((entity, rig, eye, target));
    }
    for (entity, rig, eye, target) in placed {
        if let Ok((c, t, camera)) =
            world.query_one_mut::<(&mut ThirdPersonCamera, &mut Transform, &mut Camera)>(entity)
        {
            *c = rig;
            if t.position != eye {
                t.position = eye;
            }
            if camera.target != target {
                camera.target = target;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn facing_turns_the_short_way_and_stays_within_a_turn() {
        // 0 faces −Z; positive turns left, toward −X.
        assert!((facing_of(Vec3::NEG_Z)).abs() < 1e-6);
        assert!((facing_of(Vec3::NEG_X) - PI / 2.0).abs() < 1e-6);
        assert!((turn_toward(0.0, PI / 2.0, 0.1) - 0.1).abs() < 1e-6);
        let yaw = turn_toward(PI - 0.1, -PI + 0.1, 0.05);
        assert!((yaw - (PI - 0.05)).abs() < 1e-5, "{yaw}");
        let across = turn_toward(PI - 0.02, -PI + 0.1, 0.05);
        assert!((across - (-PI + 0.03)).abs() < 1e-5, "{across}");
        // A model facing +Z is turned half a turn more than one facing −Z.
        let body = ThirdPerson {
            facing: 0.3,
            ..ThirdPerson::default()
        };
        assert!(
            (body.rotation() * Vec3::Z).abs_diff_eq(Quat::from_rotation_y(0.3) * Vec3::NEG_Z, 1e-6)
        );
    }

    fn rocketbox(gait: Gait) -> Locomotion {
        Locomotion {
            walk_start: Some("walk_start".into()),
            run_start: Some("run_start".into()),
            walk_stop: Some("walk_stop".into()),
            run_stop: Some("run_stop".into()),
            walk_stop_in_step: Some(0.55),
            run_stop_in_step: Some(0.05),
            gait,
            ..serde_json::from_str("{}").unwrap()
        }
    }

    #[test]
    fn starts_lead_into_the_loops_and_stops_into_the_idle() {
        let gait = |l: Locomotion, want, time, ended| l.next(want, time, ended).map(|s| s.gait);
        use Gait::*;
        assert_eq!(
            gait(rocketbox(Idle), Want::Walk, 3.0, false),
            Some(WalkStart)
        );
        assert_eq!(gait(rocketbox(Idle), Want::Run, 3.0, false), Some(RunStart));
        assert_eq!(gait(rocketbox(Idle), Want::Stand, 3.0, false), None);
        assert_eq!(gait(rocketbox(Idle), Want::Blocked, 3.0, false), None);
        assert_eq!(gait(rocketbox(WalkStart), Want::Walk, 0.5, false), None);
        let into = rocketbox(WalkStart).next(Want::Walk, 0.967, true).unwrap();
        assert_eq!((into.gait, into.time, into.fade), (Walk, 0.0, 0.0));
        assert_eq!(gait(rocketbox(RunStart), Want::Run, 0.6, true), Some(Run));
        assert_eq!(
            gait(rocketbox(WalkStart), Want::Stand, 0.2, false),
            Some(Idle)
        );
        let up = rocketbox(Walk).next(Want::Run, 0.4, false).unwrap();
        assert!(up.sync && up.gait == Run && up.fade > 0.0);
        assert!(rocketbox(Run).next(Want::Walk, 0.4, false).unwrap().sync);
        let stop = rocketbox(Walk).next(Want::Stand, 0.3, false).unwrap();
        assert_eq!((stop.gait, stop.time, stop.fade), (WalkStop, 0.3, 0.1));
        assert_eq!(gait(rocketbox(Walk), Want::Stand, 0.8, false), None);
        assert_eq!(gait(rocketbox(Run), Want::Stand, 0.4, false), None);
        assert_eq!(
            gait(rocketbox(Run), Want::Stand, 0.01, false),
            Some(RunStop)
        );
        assert_eq!(gait(rocketbox(WalkStop), Want::Stand, 1.0, false), None);
        let idle = rocketbox(WalkStop).next(Want::Stand, 2.0, true).unwrap();
        assert_eq!((idle.gait, idle.fade), (Idle, 0.0));
        assert_eq!(gait(rocketbox(RunStop), Want::Walk, 0.5, false), Some(Walk));
        // Blocked head-on: the idle, from anything moving.
        for from in [WalkStart, Walk, WalkStop, Run, RunStop] {
            let to = rocketbox(from).next(Want::Blocked, 0.3, false).unwrap();
            assert_eq!((to.gait, to.fade), (Idle, 0.25), "{from:?}");
        }
    }

    #[test]
    fn without_starts_and_stops_the_loops_crossfade_with_the_idle() {
        let plain: Locomotion = serde_json::from_str("{}").unwrap();
        let walk = plain.next(Want::Walk, 0.0, false).unwrap();
        assert_eq!((walk.gait, walk.fade), (Gait::Walk, 0.25));
        let walking = Locomotion {
            gait: Gait::Walk,
            ..plain.clone()
        };
        let stand = walking.next(Want::Stand, 0.9, false).unwrap();
        assert_eq!((stand.gait, stand.fade), (Gait::Idle, 0.25));
        // A stop without an in-step window begins at once, from its top.
        let stops = Locomotion {
            walk_stop: Some("halt".into()),
            ..walking
        };
        let halt = stops.next(Want::Stand, 0.9, false).unwrap();
        assert_eq!((halt.gait, halt.time), (Gait::WalkStop, 0.0));
        assert_eq!(stops.clip(Gait::WalkStop), "halt");
        assert_eq!(plain.clip(Gait::RunStop), "idle");
    }

    #[test]
    fn a_turn_is_chosen_by_how_far_round_and_which_clips_there_are() {
        use Gait::*;
        let all = Locomotion {
            turn_left_90: Some("l".into()),
            turn_right_90: Some("r".into()),
            turn_left_180: Some("ll".into()),
            turn_right_180: Some("rr".into()),
            ..serde_json::from_str("{}").unwrap()
        };
        let quarters = Locomotion {
            turn_left_180: None,
            turn_right_180: None,
            ..all.clone()
        };
        let halves = Locomotion {
            turn_left_90: None,
            turn_right_90: None,
            ..all.clone()
        };
        let none: Locomotion = serde_json::from_str("{}").unwrap();
        for (degrees, of_all, of_quarters, of_halves) in [
            (59.0, None, None, None),
            (61.0, Some(TurnLeft90), Some(TurnLeft90), None),
            (-61.0, Some(TurnRight90), Some(TurnRight90), None),
            (100.0, Some(TurnLeft90), Some(TurnLeft90), Some(TurnLeft180)),
            (
                136.0,
                Some(TurnLeft180),
                Some(TurnLeft90),
                Some(TurnLeft180),
            ),
            (
                -179.0,
                Some(TurnRight180),
                Some(TurnRight90),
                Some(TurnRight180),
            ),
        ] {
            let angle = f32::to_radians(degrees);
            assert_eq!(all.turn_for(angle), of_all, "{degrees}");
            assert_eq!(quarters.turn_for(angle), of_quarters, "{degrees}");
            assert_eq!(halves.turn_for(angle), of_halves, "{degrees}");
            assert_eq!(none.turn_for(angle), None, "{degrees}");
        }
        assert_eq!(all.clip(TurnRight180), "rr");
        // Its fields and gait survive a round trip as the dump writes them.
        let turning = Locomotion {
            gait: TurnLeft90,
            turn_wait: 0.1,
            ..all
        };
        let json = serde_json::to_value(&turning).unwrap();
        assert_eq!(json["gait"], "turn_left_90");
        assert_eq!(serde_json::from_value::<Locomotion>(json).unwrap(), turning);
    }

    #[test]
    fn a_turn_gives_way_to_walking_and_only_starts_from_standing() {
        use Gait::*;
        let turn = Want::Turn(TurnLeft90);
        let start = rocketbox(Idle).next(turn, 3.0, false).unwrap();
        assert_eq!(
            (start.gait, start.time, start.fade),
            (TurnLeft90, 0.0, 0.25)
        );
        let turning = rocketbox(TurnLeft90);
        for want in [Want::Stand, Want::Blocked, turn] {
            assert_eq!(turning.next(want, 1.0, false), None, "{want:?}");
        }
        let gait = |want, ended| turning.next(want, 1.0, ended).unwrap().gait;
        assert_eq!(gait(Want::Stand, true), Idle);
        assert_eq!(gait(Want::Blocked, true), Idle);
        assert_eq!(gait(Want::Turn(TurnRight90), true), TurnRight90);
        assert_eq!(gait(Want::Walk, false), WalkStart);
        assert_eq!(gait(Want::Run, false), RunStart);
        // Not standing yet: as if asked to stand.
        assert_eq!(
            rocketbox(WalkStop).next(turn, 2.0, true).unwrap().gait,
            Idle
        );
        assert_eq!(rocketbox(WalkStop).next(turn, 1.0, false), None);
    }

    #[test]
    fn a_turns_scale_lands_it_and_never_turns_it_back() {
        let q = FRAC_PI_2;
        assert_eq!(turn_scale(1.0, q, 0.1, q - 0.1), 1.0);
        assert!((turn_scale(-1.0, -1.2, -0.1, 0.1 - q) - 1.2 / q).abs() < 1e-6);
        assert_eq!(turn_scale(1.0, 3.1, 0.1, 0.9), MAX_TURN_SCALE);
        assert_eq!(turn_scale(1.0, -0.4, 0.1, 1.0), 0.0);
        // Past the half turn, still on round.
        assert!((turn_scale(1.0, -PI + 0.1, 0.0, PI) - (PI + 0.1) / PI).abs() < 1e-5);
        assert_eq!(turn_scale(1.0, 0.3, 0.0, 0.0), 1.0);
    }

    #[test]
    fn bad_values_fail_to_load_naming_the_field() {
        for (json, field) in [
            (r#"{"turn_rate": 0.0}"#, "turn_rate"),
            (r#"{"gravity": -1.0}"#, "gravity"),
            (r#"{"model": ""}"#, "model"),
        ] {
            let err = serde_json::from_str::<ThirdPerson>(json)
                .unwrap_err()
                .to_string();
            assert!(err.contains(field), "{json}: {err}");
        }
        assert!(serde_json::from_str::<ThirdPerson>(r#"{"model_forward": "+x"}"#).is_err());
        assert!(serde_json::from_str::<ThirdPerson>(r#"{"jog_speed": 3.0}"#).is_err());
        for json in [
            r#"{"distance": 0.0}"#,
            r#"{"distance": 9.0}"#,
            r#"{"min_pitch": 0.5, "max_pitch": 0.2}"#,
            r#"{"max_pitch": 2.0}"#,
            r#"{"radius": 0.0}"#,
            r#"{"let_out": -1.0}"#,
            r#"{"zoom_per_line": 1.0}"#,
            r#"{"clearance": 0.2}"#,
        ] {
            assert!(
                serde_json::from_str::<ThirdPersonCamera>(json).is_err(),
                "{json}"
            );
        }
        for json in [
            r#"{"fade": 0.0}"#,
            r#"{"walk_stop_in_step": -1.0}"#,
            r#"{"walk_start": ""}"#,
            r#"{"turn": "x"}"#,
            r#"{"turn_left_90": ""}"#,
            r#"{"turn_threshold": 0.0}"#,
            r#"{"turn_threshold": 3.2}"#,
            r#"{"turn_delay": -0.1}"#,
        ] {
            assert!(serde_json::from_str::<Locomotion>(json).is_err(), "{json}");
        }
    }

    #[test]
    fn the_wheel_zooms_by_a_share_a_line_within_range_and_eases() {
        let mut rig = ThirdPersonCamera {
            distance: 4.0,
            ..ThirdPersonCamera::default()
        };
        let scroll = |lines| Controls {
            scroll: lines,
            ..Controls::default()
        };
        rig.look(&scroll(1.0), 1.0 / 60.0);
        assert!((rig.distance - 3.4).abs() < 1e-5);
        rig.look(&scroll(-1.0), 1.0 / 60.0);
        assert!((rig.distance - 4.0).abs() < 1e-5);
        rig.look(&scroll(30.0), 1.0 / 60.0);
        assert_eq!(rig.distance, 1.5);
        rig.look(&scroll(-30.0), 1.0 / 60.0);
        assert_eq!(rig.distance, 8.0);
        // Eased: part of the way a tick, there exactly in the end.
        let first = ease(4.0, 8.0, 0.12, 1.0 / 60.0);
        assert!(first > 4.0 && first < 5.0, "{first}");
        let mut d = 4.0;
        for _ in 0..120 {
            d = ease(d, 8.0, 0.12, 1.0 / 60.0);
        }
        assert_eq!(d, 8.0);
        assert_eq!(ease(4.0, 8.0, 0.0, 1.0 / 60.0), 8.0);
    }
}
