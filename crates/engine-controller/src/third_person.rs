//! Third-person movement, gait and camera (ADR-0090), beside the
//! first-person controller (ADR-0046).
//!
//! - [`ThirdPerson`] sits on the player body, a kinematic capsule. WASD
//!   asks to go relative to the camera's view, Shift runs (in any
//!   direction: the body faces where it goes), Space jumps. The body, or
//!   the `model` it carries, turns toward where it's asked to go at
//!   `turn_rate`. With a `MovedBy` the body is carried by its animator's
//!   clips (ADR-0088), whose own turn the facing takes too; without one it
//!   moves at its steered speed. `velocity` is what got through: walking
//!   into a trunk, it's zero.
//! - [`Locomotion`] sits on the entity with the `Animator` that the body
//!   carries (its `model`, or the body itself) and names the clips the
//!   gait is chosen from: idle, walk and run, and optionally their starts
//!   and stops. The body's system chooses the clip each tick from what the
//!   player asks for (standing, walking, running) and whether the way is
//!   blocked, and hands starts and stops over when they end (`clip_info`).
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

use std::f32::consts::{FRAC_PI_4, PI, TAU};

use engine_anim::{clip_info, moved_by, Animator, RootMotion, RootMotionMode};
use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::{entity_label, Camera, Input, SceneName, Transform};
use engine_physics::{CharacterSettings, PhysicsError, PhysicsState};
use glam::{Quat, Vec2, Vec3};
use serde::{Deserialize, Serialize};

use crate::common::{body_shape, ground_under, steer, Controls, Rates};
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
/// accelerations, `jump_height`, `gravity` and `step_height` must be
/// non-negative and `turn_rate` positive (`SCENE_COMPONENT_ERROR`).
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
    /// Tallest ledge, metres, stepped onto without a jump; 0 is off
    /// (campsite P24, as `FirstPerson`).
    pub step_height: f32,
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
    #[serde(default)]
    step_height: f32,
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
            step_height: f.step_height,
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
    /// Every value finite, the speeds, accelerations, `jump_height`,
    /// `gravity` and `step_height` non-negative, `turn_rate` positive and
    /// `model` not empty. The error names the field.
    pub fn validate(&self) -> Result<(), String> {
        for (name, value) in [
            ("walk_speed", self.walk_speed),
            ("run_speed", self.run_speed),
            ("acceleration", self.acceleration),
            ("deceleration", self.deceleration),
            ("air_acceleration", self.air_acceleration),
            ("jump_height", self.jump_height),
            ("gravity", self.gravity),
            ("step_height", self.step_height),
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

    fn character_settings(&self) -> CharacterSettings {
        CharacterSettings {
            step_height: (self.step_height > 0.0).then_some(self.step_height),
            ..CharacterSettings::default()
        }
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

/// `from` turned toward `to` by at most `step` radians, the short way,
/// and kept within ±π.
fn turn_toward(from: f32, to: f32, step: f32) -> f32 {
    let delta = (to - from + PI).rem_euclid(TAU) - PI;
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
}

impl Gait {
    /// Whether its clip plays once (a start or a stop) rather than loops.
    pub fn once(self) -> bool {
        matches!(
            self,
            Gait::WalkStart | Gait::WalkStop | Gait::RunStart | Gait::RunStop
        )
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
    /// Written by the system: the gait it chose last.
    pub gait: Gait,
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
        ] {
            if let Some(value) = value {
                if !(value.is_finite() && value >= 0.0) {
                    return Err(format!(
                        "Locomotion {name} must be a finite, non-negative number (got {value})"
                    ));
                }
            }
        }
        for (name, clip) in [
            ("idle", Some(&f.idle)),
            ("walk", Some(&f.walk)),
            ("run", Some(&f.run)),
            ("walk_start", f.walk_start.as_ref()),
            ("run_start", f.run_start.as_ref()),
            ("walk_stop", f.walk_stop.as_ref()),
            ("run_stop", f.run_stop.as_ref()),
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
            fade: f.fade,
            step_fade: f.step_fade,
            handover_fade: f.handover_fade,
            gait: f.gait,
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
        }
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
        match (self.gait, want) {
            (Gait::Idle, Want::Stand | Want::Blocked) => None,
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
    let Some(hit) = physics.cast_shape(
        shape,
        centre + Vec3::Y * lift,
        rotation,
        direction,
        PROBE,
        Some(body),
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
    /// The asked speed, for the loops' playback.
    speed: f32,
    walk_speed: f32,
    run_speed: f32,
}

/// Look, move, turn and choose the gait. Must run before "physics",
/// which consumes the kinematic targets it stages, and before
/// "animation", which plays the clip it chooses.
pub fn third_person_system(args: &mut SystemArgs) -> Result<(), SystemError> {
    let dt = args.dt;
    let controls = Controls::read(args.resources.get::<Input>());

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
        for (entity, tp) in &mut bodies {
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
            let rates = Rates {
                acceleration: tp.acceleration,
                deceleration: tp.deceleration,
                air: tp.air_acceleration,
            };
            tp.wish = steer(
                tp.wish,
                Vec2::new(asked.x, asked.z) * speed,
                tp.grounded,
                rates,
                dt,
            );
            let lift = tp.step_height.max(PROBE_LIFT);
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
            tp.vertical -= tp.gravity * dt;
            let along = match carried {
                Some(motion) => Vec2::new(motion.translation.x, motion.translation.z),
                None => tp.wish * dt,
            };
            let desired = Vec3::new(along.x, tp.vertical * dt, along.y);
            let result = state
                .move_character_with(entity, desired, &tp.character_settings())
                .map_err(physics)?;
            tp.velocity = Vec2::new(result.translation.x, result.translation.z) / dt;
            tp.grounded = result.grounded;
            if tp.grounded && tp.vertical < 0.0 {
                tp.vertical = 0.0;
            }
            if tp.vertical > 0.0 && result.translation.y < desired.y - 1e-4 {
                tp.vertical = 0.0;
            }

            // The clips' own turn the tick before (ADR-0088), then toward
            // where the player asks to go.
            let animator = args
                .world
                .get::<&Animator>(figure)
                .ok()
                .map(|a| (*a).clone());
            if animator
                .as_ref()
                .is_some_and(|a| a.root_motion == RootMotionMode::Controller)
            {
                if let Ok(motion) = args.world.get::<&RootMotion>(figure) {
                    tp.facing += motion.turn;
                }
            }
            if asked != Vec3::ZERO {
                tp.facing = turn_toward(tp.facing, facing_of(asked), tp.turn_rate * dt);
            }
            let rotation = tp.rotation();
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
                    speed: tp.wish.length(),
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
        choose_gait(args, gaited)?;
    }
    Ok(())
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
    if let Some(switch) = locomotion.next(gaited.want, animator.time, ended) {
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
            (gaited.speed / gaited.walk_speed).clamp(0.5, 1.25)
        }
        Gait::Run if gaited.run_speed > 0.0 => (gaited.speed / gaited.run_speed).clamp(0.7, 1.25),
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

/// Places every `ThirdPersonCamera` behind the lowest-id `ThirdPerson`
/// body: the pivot `pivot` above its centre, the camera `shoulder` to the
/// right and the eased distance back along the view, kept out of what a
/// sphere of `radius` swept from the pivot hits. Must run after
/// "physics" (this tick's position).
pub fn third_person_camera_system(args: &mut SystemArgs) -> Result<(), SystemError> {
    let dt = args.dt;
    let mut bodies: Vec<(hecs::Entity, Vec3)> = args
        .world
        .query::<(&ThirdPerson, &Transform)>()
        .iter()
        .map(|(e, (_, t))| (e, t.position))
        .collect();
    bodies.sort_by_key(|(e, _)| e.to_bits());
    let Some(&(body, centre)) = bodies.first() else {
        return Ok(());
    };
    let mut cameras: Vec<(hecs::Entity, ThirdPersonCamera)> = args
        .world
        .query::<(&ThirdPersonCamera, &Camera)>()
        .iter()
        .map(|(e, (c, _))| (e, *c))
        .collect();
    cameras.sort_by_key(|(e, _)| e.to_bits());
    let physics = args.resources.get::<PhysicsState>();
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
                .map_err(|e| SystemError::from(e.named(args.world, body)))?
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
        if let Ok((c, t, camera)) = args
            .world
            .query_one_mut::<(&mut ThirdPersonCamera, &mut Transform, &mut Camera)>(entity)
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
