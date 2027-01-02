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
//! - **Step-up and slopes** live on the body's `CharacterSettings` component
//!   (ADR-0094), defaulting to `step_height = 0` (off: the capsule's round
//!   bottom rides over bumps under ~9 cm, and anything taller is jumped).
//!   Add `CharacterSettings { step_height: 0.25, .. }` to climb stairs,
//!   roots, and low ledges without corner pop-up.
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
//! `Input` only exists in the live loop, so `render`/`test`
//! see the player standing still at its authored yaw/pitch.

use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::{Camera, Input, Transform};
use engine_physics::{water_time, PhysicsError, PhysicsState, Waters};
use glam::{Quat, Vec2, Vec3};
use serde::{Deserialize, Serialize};

use crate::common::{ground_under, steer, wading, Controls, Rates};

/// Every value must be finite; speeds, accelerations, `jump_height` and
/// `gravity` must also be non-negative. A scene file that breaks that fails
/// to load (`SCENE_COMPONENT_ERROR`). Step-up height and slope limits live on
/// the body's `CharacterSettings` component (ADR-0094).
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
    /// Runtime multiplier on `mouse_sensitivity` and `turn_rate` (e.g.
    /// while aiming down sights or looking through a magnified optic).
    /// `1.0` by default and omitted from dumps at its default.
    #[serde(default = "default_one", skip_serializing_if = "is_one")]
    pub look_scale: f32,
    /// Runtime multiplier on movement speed (`< 1.0` also suppresses
    /// jogging, e.g. while aiming down sights). `1.0` by default and
    /// omitted from dumps at its default.
    #[serde(default = "default_one", skip_serializing_if = "is_one")]
    pub move_scale: f32,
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
    #[serde(default = "default_one")]
    look_scale: f32,
    #[serde(default = "default_one")]
    move_scale: f32,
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
            eye_offset: f.eye_offset,
            velocity: f.velocity,
            vertical: f.vertical,
            grounded: f.grounded,
            jump_held: f.jump_held,
            look_scale: f.look_scale,
            move_scale: f.move_scale,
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
fn default_eye_offset() -> f32 {
    0.75
}
fn default_one() -> f32 {
    1.0
}
fn is_one(v: &f32) -> bool {
    *v == 1.0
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
            eye_offset: default_eye_offset(),
            velocity: Vec2::ZERO,
            vertical: 0.0,
            grounded: false,
            jump_held: false,
            look_scale: 1.0,
            move_scale: 1.0,
        }
    }
}

impl FirstPerson {
    /// Checks what movement would turn into NaN or a runaway: every value
    /// finite, and speeds, accelerations, `jump_height` and `gravity`
    /// non-negative (a negative `gravity * jump_height` is the square root of
    /// a negative). The error names the field.
    pub fn validate(&self) -> Result<(), String> {
        let non_negative = [
            ("walk_speed", self.walk_speed),
            ("jog_speed", self.jog_speed),
            ("acceleration", self.acceleration),
            ("deceleration", self.deceleration),
            ("air_acceleration", self.air_acceleration),
            ("jump_height", self.jump_height),
            ("gravity", self.gravity),
            ("look_scale", self.look_scale),
            ("move_scale", self.move_scale),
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

    /// Turns by this tick's mouse motion and arrow keys.
    fn look(&mut self, controls: &Controls, dt: f32) {
        let scale = self.look_scale;
        self.yaw += (-controls.mouse.x * self.mouse_sensitivity
            + controls.turn.x * self.turn_rate * dt)
            * scale;
        self.pitch = (self.pitch
            + (-controls.mouse.y * self.mouse_sensitivity + controls.turn.y * self.turn_rate * dt)
                * scale)
            .clamp(-PITCH_LIMIT, PITCH_LIMIT);
    }

    /// Moves `velocity` toward what the keys ask for, at most one tick's
    /// worth of acceleration; `slowed` by the water it stands in.
    fn steer(&mut self, controls: &Controls, slowed: f32, dt: f32) {
        let jogging = controls.run && controls.walk.y < 0.0 && self.move_scale >= 0.99;
        let speed = if jogging {
            self.jog_speed
        } else {
            self.walk_speed * self.move_scale
        };
        let local = Vec3::new(controls.walk.x, 0.0, controls.walk.y);
        let world = Quat::from_rotation_y(self.yaw) * local * speed * slowed;
        let rates = Rates {
            acceleration: self.acceleration,
            deceleration: self.deceleration,
            air: self.air_acceleration,
        };
        self.velocity = steer(
            self.velocity,
            Vec2::new(world.x, world.z),
            self.grounded,
            rates,
            dt,
        );
    }
}

/// Look + move. Must run before "physics", which consumes the kinematic
/// targets `move_character` stages.
pub fn first_person_system(args: &mut SystemArgs) -> Result<(), SystemError> {
    crate::teleport::teleport_asked::<FirstPerson>(args)?;
    let dt = args.dt;
    let controls = Controls::read(args.resources.get::<Input>());
    let waters = Waters::of(args.world, water_time(args.tick, dt));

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
            // Placed just over the ground, it stands from its first tick
            // (hiker P19).
            if !fp.grounded && fp.vertical <= 0.0 {
                fp.grounded = ground_under(args.world, state, *entity)
                    .map_err(|e| e.named(args.world, *entity))?;
            }
            let water = wading(args.world, &waters, *entity);
            fp.steer(&controls, water.speed, dt);
            // A body moved by an animator's clips (ADR-0088) goes where
            // their ground motion went last tick, not at `velocity`.
            let carried = engine_anim::moved_by(args.world, *entity)?;

            if controls.jump && !fp.jump_held && fp.grounded {
                fp.vertical = fp.jump_speed();
                fp.grounded = false;
            }
            fp.jump_held = controls.jump;
            fp.vertical = (fp.vertical - fp.gravity * dt).max(-water.fall);

            let along = match carried {
                Some(motion) => Vec2::new(motion.translation.x, motion.translation.z),
                None => fp.velocity * dt,
            } + water.carried * dt;
            let desired = Vec3::new(along.x, fp.vertical * dt, along.y);
            let result = state
                .move_character(*entity, desired)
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
    place_cameras(args.world);
    Ok(())
}

pub(crate) fn place_cameras(world: &hecs::World) {
    let mut bodies: Vec<_> = world
        .query::<(&FirstPerson, &Transform)>()
        .iter()
        .map(|(e, (fp, t))| (e, *fp, t.position))
        .collect();
    bodies.sort_by_key(|(e, ..)| e.to_bits());
    let Some((_, fp, position)) = bodies.into_iter().next() else {
        return;
    };
    let eye = position + Vec3::Y * fp.eye_offset;
    for (_, (_, transform, camera)) in world
        .query::<(&FirstPersonCamera, &mut Transform, &mut Camera)>()
        .iter()
    {
        transform.position = eye;
        camera.target = eye + fp.forward();
    }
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

    #[test]
    fn look_and_move_scales_adjust_sensitivity_suppress_jog_and_omit_at_default() {
        let plain = FirstPerson::default();
        let json = serde_json::to_value(plain).unwrap();
        assert!(json.get("look_scale").is_none(), "{json}");
        assert!(json.get("move_scale").is_none(), "{json}");

        let mut scaled = FirstPerson {
            look_scale: 0.25,
            move_scale: 0.5,
            grounded: true,
            ..FirstPerson::default()
        };
        let json = serde_json::to_value(scaled).unwrap();
        assert_eq!(json["look_scale"], 0.25);
        assert_eq!(json["move_scale"], 0.5);

        let controls = Controls {
            mouse: Vec2::new(100.0, 0.0),
            walk: Vec2::new(0.0, -1.0),
            run: true,
            ..Controls::default()
        };
        scaled.look(&controls, 1.0 / 60.0);
        let expected_yaw = -100.0 * scaled.mouse_sensitivity * 0.25;
        assert!((scaled.yaw - expected_yaw).abs() < 1e-6);

        // Moving forward with Shift held while move_scale < 1.0 suppresses jog
        // and scales walk speed by move_scale.
        for _ in 0..60 {
            scaled.steer(&controls, 1.0, 1.0 / 60.0);
        }
        assert!(
            (scaled.velocity.length() - scaled.walk_speed * 0.5).abs() < 1e-3,
            "got {}",
            scaled.velocity.length()
        );

        for (bad, field) in [
            (r#"{"look_scale": -0.5}"#, "look_scale"),
            (r#"{"move_scale": -1.0}"#, "move_scale"),
        ] {
            let err = serde_json::from_str::<FirstPerson>(bad)
                .unwrap_err()
                .to_string();
            assert!(err.contains(field), "{bad}: {err}");
        }
    }
}
