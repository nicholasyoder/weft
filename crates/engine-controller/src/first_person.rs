//! First-person movement and camera. `FirstPerson` sits on the player body
//! (a kinematic capsule); `first_person_system` turns live mouse motion and
//! the arrow keys into yaw/pitch, and WASD (Shift to jog, Space to jump)
//! into movement through rapier's character controller.
//! `first_person_camera_system` then puts the `Camera` at eye height and
//! points it along the look direction.
//!
//! Written for the campsite (`games/campsite`) and lifted here when a
//! second first-person game, the alley, wanted the same thing (ADR-0046).
//! The defaults are a person at real scale, and scenes rely on them. Why
//! each number is what it is:
//!
//! - **Body**: the scenes' capsule is 1.8 m tall and 0.3 m in radius, and
//!   the eye is 0.75 m above its centre, so 1.65 m above the ground. That's
//!   the eye height of a ~1.75 m adult (eyes sit ~6% of stature below the
//!   crown), and the capsule leaves a little headroom above it.
//! - **Walking, 1.4 m/s**: the preferred walking speed of adults, the
//!   figure most gait studies land on. Crossing a 10 m clearing takes
//!   about 7 s.
//! - **Jogging, 3.5 m/s with Shift**: an easy jog (about 8 min/mile), not a
//!   sprint. Only while moving forward: no one jogs backwards.
//! - **Acceleration, 8 m/s² up to speed and 12 m/s² down**: walking speed
//!   in ~0.18 s and a stop in ~0.12 s over 8 cm (from a jog, ~0.3 s over
//!   half a metre). Real gait takes a step or two to get going, which reads
//!   as sluggish on a keyboard; an instant start and stop reads as robotic,
//!   and a slow stop as ice. Braking is faster than accelerating, as on foot.
//! - **Air control, 2 m/s²**: a jump keeps its run-up, and steering in the
//!   air is a nudge, not a turn.
//! - **Gravity, 9.81 m/s²** and a **0.4 m jump** (a modest standing jump;
//!   2.8 m/s take-off, ~0.57 s in the air).
//! - **No step-up** (`step_height = 0`): the capsule's round bottom rides
//!   over bumps under ~9 cm, and anything taller (the campsite's stones at
//!   29 and 38 cm, a kerb) is jumped onto. Rapier's autostep works on a
//!   straight ledge, but sliding past a box's corner it lifts the capsule
//!   up to 11 cm, so it stays off until that's fixed (campsite P24). Set
//!   `step_height` (0.25 m, a tall stair riser, is the natural value) to
//!   turn it on.
//! - **Mouse, 0.00115 rad per count**: the Source engine's default
//!   (0.022° × sensitivity 3): a full turn is ~17 cm of mouse travel at
//!   800 DPI, ~9 cm at 1600. Arrow keys turn at 100°/s.
//!
//! **Moved by clips** (ADR-0088): with a `MovedBy` naming an entity whose
//! `Animator` has `root_motion = "controller"`, the body's move along the
//! ground each tick is that animator's `RootMotion` from the tick before,
//! through the same character physics (so it collides, slides and
//! climbs), instead of `velocity`; gravity and jumps are as ever.
//! `velocity` is still steered by the keys, what the player asks for,
//! for a game to choose the clip from.
//!
//! Like the sandbox's controller, this is a no-op in batch commands:
//! `Input`/`MouseDelta` only exist in the live loop, so `render`/`test`
//! see the player standing still at its authored yaw/pitch.

use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::{Camera, Input, KeyCode, Transform};
use engine_physics::{CharacterSettings, PhysicsError, PhysicsState};
use glam::{Quat, Vec2, Vec3};
use serde::{Deserialize, Serialize};

/// Every value must be finite; speeds, accelerations, `jump_height`,
/// `gravity` and `step_height` must also be non-negative. A scene file
/// that breaks that fails to load (`SCENE_COMPONENT_ERROR`).
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(try_from = "FirstPersonFields")]
pub struct FirstPerson {
    /// Radians around +Y. 0 looks down −Z.
    pub yaw: f32,
    /// Radians. Positive looks up.
    pub pitch: f32,
    /// Radians of turn per raw mouse count.
    pub mouse_sensitivity: f32,
    /// Radians per second of turn from the arrow keys.
    pub turn_rate: f32,
    /// Metres per second.
    pub walk_speed: f32,
    /// Metres per second, with Shift held while moving forward.
    pub jog_speed: f32,
    /// m/s² toward the speed the keys ask for, on the ground.
    pub acceleration: f32,
    /// m/s² when stopping or reversing, on the ground.
    pub deceleration: f32,
    /// m/s² of horizontal steering while in the air.
    pub air_acceleration: f32,
    /// Metres the body rises on a jump.
    pub jump_height: f32,
    /// m/s².
    pub gravity: f32,
    /// Tallest ledge, in metres, the body steps onto without a jump. 0
    /// (the default) turns stepping off; see the module docs (campsite P24).
    pub step_height: f32,
    /// Eye height above the body's origin (the capsule's centre).
    pub eye_offset: f32,
    /// Current horizontal velocity in world X/Z, m/s.
    pub velocity: Vec2,
    /// Current vertical speed, m/s.
    pub vertical: f32,
    /// Whether the body stood on something after the last move.
    pub grounded: bool,
    /// Whether Space was held last tick: a jump needs a fresh press, so
    /// holding Space doesn't bounce.
    pub jump_held: bool,
}

/// [`FirstPerson`]'s fields as a scene file spells them, before
/// [`FirstPerson::validate`].
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FirstPersonFields {
    #[serde(default)]
    yaw: f32,
    #[serde(default)]
    pitch: f32,
    #[serde(default = "default_mouse_sensitivity")]
    mouse_sensitivity: f32,
    #[serde(default = "default_turn_rate")]
    turn_rate: f32,
    #[serde(default = "default_walk_speed")]
    walk_speed: f32,
    #[serde(default = "default_jog_speed")]
    jog_speed: f32,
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
    #[serde(default = "default_step_height")]
    step_height: f32,
    #[serde(default = "default_eye_offset")]
    eye_offset: f32,
    #[serde(default)]
    velocity: Vec2,
    #[serde(default)]
    vertical: f32,
    #[serde(default)]
    grounded: bool,
    #[serde(default)]
    jump_held: bool,
}

impl TryFrom<FirstPersonFields> for FirstPerson {
    type Error = String;

    fn try_from(f: FirstPersonFields) -> Result<Self, String> {
        let body = FirstPerson {
            yaw: f.yaw,
            pitch: f.pitch,
            mouse_sensitivity: f.mouse_sensitivity,
            turn_rate: f.turn_rate,
            walk_speed: f.walk_speed,
            jog_speed: f.jog_speed,
            acceleration: f.acceleration,
            deceleration: f.deceleration,
            air_acceleration: f.air_acceleration,
            jump_height: f.jump_height,
            gravity: f.gravity,
            step_height: f.step_height,
            eye_offset: f.eye_offset,
            velocity: f.velocity,
            vertical: f.vertical,
            grounded: f.grounded,
            jump_held: f.jump_held,
        };
        body.validate()?;
        Ok(body)
    }
}

fn default_mouse_sensitivity() -> f32 {
    0.022_f32.to_radians() * 3.0
}
fn default_turn_rate() -> f32 {
    100.0_f32.to_radians()
}
fn default_walk_speed() -> f32 {
    1.4
}
fn default_jog_speed() -> f32 {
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
fn default_step_height() -> f32 {
    0.0
}
fn default_eye_offset() -> f32 {
    0.75
}

/// Kept short of ±90°: the renderer's look-at uses a fixed +Y up vector.
pub const PITCH_LIMIT: f32 = 1.5;

impl Default for FirstPerson {
    fn default() -> Self {
        Self {
            yaw: 0.0,
            pitch: 0.0,
            mouse_sensitivity: default_mouse_sensitivity(),
            turn_rate: default_turn_rate(),
            walk_speed: default_walk_speed(),
            jog_speed: default_jog_speed(),
            acceleration: default_acceleration(),
            deceleration: default_deceleration(),
            air_acceleration: default_air_acceleration(),
            jump_height: default_jump_height(),
            gravity: default_gravity(),
            step_height: default_step_height(),
            eye_offset: default_eye_offset(),
            velocity: Vec2::ZERO,
            vertical: 0.0,
            grounded: false,
            jump_held: false,
        }
    }
}

impl FirstPerson {
    /// Checks what movement would turn into NaN or a runaway: every value
    /// finite, and speeds, accelerations, `jump_height`, `gravity` and
    /// `step_height` non-negative (a negative `gravity * jump_height` is
    /// the square root of a negative). The error names the field.
    pub fn validate(&self) -> Result<(), String> {
        let non_negative = [
            ("walk_speed", self.walk_speed),
            ("jog_speed", self.jog_speed),
            ("acceleration", self.acceleration),
            ("deceleration", self.deceleration),
            ("air_acceleration", self.air_acceleration),
            ("jump_height", self.jump_height),
            ("gravity", self.gravity),
            ("step_height", self.step_height),
        ];
        for (name, value) in non_negative {
            if !(value.is_finite() && value >= 0.0) {
                return Err(format!(
                    "FirstPerson {name} must be a finite, non-negative number (got {value})"
                ));
            }
        }
        let finite = [
            ("yaw", self.yaw),
            ("pitch", self.pitch),
            ("mouse_sensitivity", self.mouse_sensitivity),
            ("turn_rate", self.turn_rate),
            ("eye_offset", self.eye_offset),
            ("velocity.x", self.velocity.x),
            ("velocity.y", self.velocity.y),
            ("vertical", self.vertical),
        ];
        for (name, value) in finite {
            if !value.is_finite() {
                return Err(format!(
                    "FirstPerson {name} must be a finite number (got {value})"
                ));
            }
        }
        Ok(())
    }

    /// Unit look direction from yaw/pitch.
    pub fn forward(&self) -> Vec3 {
        Quat::from_rotation_y(self.yaw) * Quat::from_rotation_x(self.pitch) * Vec3::NEG_Z
    }

    /// Take-off speed that rises `jump_height` under `gravity`.
    pub fn jump_speed(&self) -> f32 {
        (2.0 * self.gravity * self.jump_height).sqrt()
    }

    fn character_settings(&self) -> CharacterSettings {
        CharacterSettings {
            step_height: (self.step_height > 0.0).then_some(self.step_height),
            ..CharacterSettings::default()
        }
    }

    /// Turns by this tick's mouse motion and arrow keys.
    fn look(&mut self, controls: &Controls, dt: f32) {
        self.yaw +=
            -controls.mouse.x * self.mouse_sensitivity + controls.turn.x * self.turn_rate * dt;
        self.pitch = (self.pitch - controls.mouse.y * self.mouse_sensitivity
            + controls.turn.y * self.turn_rate * dt)
            .clamp(-PITCH_LIMIT, PITCH_LIMIT);
    }

    /// Moves `velocity` toward what the keys ask for, at most one tick's
    /// worth of acceleration.
    fn steer(&mut self, controls: &Controls, dt: f32) {
        let jogging = controls.jog && controls.walk.y < 0.0;
        let speed = if jogging {
            self.jog_speed
        } else {
            self.walk_speed
        };
        let local = Vec3::new(controls.walk.x, 0.0, controls.walk.y);
        let world = Quat::from_rotation_y(self.yaw) * local * speed;
        let target = Vec2::new(world.x, world.z);

        let rate = if !self.grounded {
            self.air_acceleration
        } else if target == Vec2::ZERO || target.dot(self.velocity) < 0.0 {
            self.deceleration
        } else {
            self.acceleration
        };
        let change = target - self.velocity;
        let max_change = rate * dt;
        self.velocity = if change.length() <= max_change {
            target
        } else {
            self.velocity + change.normalize() * max_change
        };
    }
}

/// What the player is asking for this tick, read from the live loop's
/// `Input` and `MouseDelta`. All zero in batch commands.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct Controls {
    /// Raw mouse counts, +X right, +Y down.
    mouse: Vec2,
    /// Arrow keys: +X turns left, +Y looks up, each −1..1.
    turn: Vec2,
    /// WASD in the body's frame: +X right, −Y forward. Unit length or zero.
    walk: Vec2,
    jog: bool,
    jump: bool,
}

impl Controls {
    fn read(input: Option<&Input>, mouse: Option<&engine_core::MouseDelta>) -> Self {
        let mouse = mouse.map_or(Vec2::ZERO, |m| Vec2::new(m.dx, m.dy));
        let Some(input) = input else {
            return Self {
                mouse,
                ..Self::default()
            };
        };
        let axis = |neg: KeyCode, pos: KeyCode| {
            f32::from(u8::from(input.is_held(pos))) - f32::from(u8::from(input.is_held(neg)))
        };
        Self {
            mouse,
            turn: Vec2::new(
                axis(KeyCode::Right, KeyCode::Left),
                axis(KeyCode::Down, KeyCode::Up),
            ),
            walk: Vec2::new(axis(KeyCode::A, KeyCode::D), axis(KeyCode::W, KeyCode::S))
                .normalize_or_zero(),
            jog: input.is_held(KeyCode::LeftShift) || input.is_held(KeyCode::RightShift),
            jump: input.is_held(KeyCode::Space),
        }
    }
}

/// Look + move. Must run before "physics", which consumes the kinematic
/// targets `move_character_with` stages.
pub fn first_person_system(args: &mut SystemArgs) -> Result<(), SystemError> {
    let dt = args.dt;
    let controls = Controls::read(
        args.resources.get::<Input>(),
        args.resources.get::<engine_core::MouseDelta>(),
    );

    let mut bodies: Vec<(hecs::Entity, FirstPerson)> = args
        .world
        .query::<&FirstPerson>()
        .iter()
        .map(|(e, fp)| (e, *fp))
        .collect();
    bodies.sort_by_key(|(e, _)| e.to_bits());

    {
        let Some(&(first, _)) = bodies.first() else {
            return Ok(());
        };
        // No physics in the scene: nothing can move the body (ADR-0080).
        let Some(state) = args.resources.get_mut::<PhysicsState>() else {
            return Err(PhysicsError::UnknownBody {
                entity: String::new(),
            }
            .named(args.world, first)
            .into());
        };
        for (entity, fp) in &mut bodies {
            fp.look(&controls, dt);
            fp.steer(&controls, dt);
            // A body moved by an animator's clips (ADR-0088) goes where
            // their ground motion went last tick, not at `velocity`.
            let carried = engine_anim::moved_by(args.world, *entity)?;

            if controls.jump && !fp.jump_held && fp.grounded {
                fp.vertical = fp.jump_speed();
                fp.grounded = false;
            }
            fp.jump_held = controls.jump;
            fp.vertical -= fp.gravity * dt;

            let along = match carried {
                Some(motion) => Vec2::new(motion.translation.x, motion.translation.z),
                None => fp.velocity * dt,
            };
            let desired = Vec3::new(along.x, fp.vertical * dt, along.y);
            let result = state
                .move_character_with(*entity, desired, &fp.character_settings())
                .map_err(|e| e.named(args.world, *entity))?;
            fp.grounded = result.grounded;
            if fp.grounded && fp.vertical < 0.0 {
                fp.vertical = 0.0;
            }
            // A head bump ends the rise.
            if fp.vertical > 0.0 && result.translation.y < desired.y - 1e-4 {
                fp.vertical = 0.0;
            }
            // `velocity` is what the player is pushing with, and isn't cut
            // when something blocks the move: rapier already slides the
            // body along the obstacle, and a step-up needs the full push
            // to carry the body onto the ledge in one move (a push slowed
            // to what got through never gets over it). Moved by clips, it's
            // still what the player asks for, which a game reads to choose
            // the clip.
        }
    }

    for (entity, fp) in bodies {
        if let Ok(mut c) = args.world.get::<&mut FirstPerson>(entity) {
            *c = fp;
        }
    }
    Ok(())
}

/// Marks the camera that follows the (lowest-id) `FirstPerson` body.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FirstPersonCamera {}

/// Places every `FirstPersonCamera` at the body's eye. Must run after
/// "physics" so it sees this tick's position.
pub fn first_person_camera_system(args: &mut SystemArgs) -> Result<(), SystemError> {
    let mut bodies: Vec<_> = args
        .world
        .query::<(&FirstPerson, &Transform)>()
        .iter()
        .map(|(e, (fp, t))| (e, *fp, t.position))
        .collect();
    bodies.sort_by_key(|(e, ..)| e.to_bits());
    let Some((_, fp, position)) = bodies.into_iter().next() else {
        return Ok(());
    };
    let eye = position + Vec3::Y * fp.eye_offset;
    for (_, (_, transform, camera)) in args
        .world
        .query::<(&FirstPersonCamera, &mut Transform, &mut Camera)>()
        .iter()
    {
        transform.position = eye;
        camera.target = eye + fp.forward();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fp(yaw: f32, pitch: f32) -> FirstPerson {
        FirstPerson {
            yaw,
            pitch,
            ..FirstPerson::default()
        }
    }

    #[test]
    fn forward_follows_yaw_and_pitch() {
        assert!(fp(0.0, 0.0).forward().abs_diff_eq(Vec3::NEG_Z, 1e-6));
        // Positive yaw turns left (counter-clockwise seen from above).
        assert!(fp(std::f32::consts::FRAC_PI_2, 0.0)
            .forward()
            .abs_diff_eq(Vec3::NEG_X, 1e-6));
        assert!(fp(0.0, 0.5).forward().y > 0.0);
    }

    #[test]
    fn a_jump_rises_its_jump_height() {
        let body = FirstPerson::default();
        let v = body.jump_speed();
        assert!((v * v / (2.0 * body.gravity) - body.jump_height).abs() < 1e-5);
        assert!((v - 2.8).abs() < 0.01, "{v}");
    }

    /// Scene files fill in only what they change: an empty table is the
    /// documented defaults, and the old field names are rejected.
    #[test]
    fn an_empty_table_is_the_defaults_and_old_names_fail() {
        let body: FirstPerson = serde_json::from_str("{}").unwrap();
        assert_eq!(body.walk_speed, 1.4);
        assert_eq!(body.gravity, 9.81);
        assert!((body.mouse_sensitivity - 0.00115).abs() < 1e-5);
        assert!(serde_json::from_str::<FirstPerson>(r#"{"speed": 3.0}"#).is_err());
        assert!(serde_json::from_str::<FirstPerson>(r#"{"sensitivity": 0.1}"#).is_err());
    }

    #[test]
    fn values_movement_cant_use_fail_to_load_naming_the_field() {
        for (json, field) in [
            (r#"{"gravity": -9.81}"#, "gravity"),
            (r#"{"jump_height": -1.0}"#, "jump_height"),
            (r#"{"acceleration": -8.0}"#, "acceleration"),
            (r#"{"walk_speed": -1.0}"#, "walk_speed"),
        ] {
            let err = serde_json::from_str::<FirstPerson>(json)
                .unwrap_err()
                .to_string();
            assert!(err.contains(field), "{json}: {err}");
        }
        let body = FirstPerson {
            eye_offset: f32::INFINITY,
            ..FirstPerson::default()
        };
        assert!(body.validate().unwrap_err().contains("eye_offset"));
        assert!(FirstPerson::default().validate().is_ok());
    }

    #[test]
    fn arrow_keys_turn_at_the_turn_rate_and_pitch_is_clamped() {
        let mut body = FirstPerson::default();
        let left = Controls {
            turn: Vec2::new(1.0, 1.0),
            ..Controls::default()
        };
        body.look(&left, 1.0);
        assert!((body.yaw - 100f32.to_radians()).abs() < 1e-5);
        body.look(&left, 1.0);
        assert_eq!(body.pitch, PITCH_LIMIT);
    }
}
