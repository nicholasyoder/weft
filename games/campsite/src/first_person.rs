//! First-person movement and camera. `FirstPerson` sits on the player body
//! (a kinematic capsule); `first_person_system` turns live mouse motion into
//! yaw/pitch and WASD into movement through rapier's character controller.
//! `first_person_camera_system` then puts the `Camera` at eye height and
//! points it along the look direction.
//!
//! Like the sandbox's controller, this is a no-op in batch commands:
//! `Input`/`MouseDelta` only exist in the live loop, so `render`/`test`
//! see the player standing still at its authored yaw/pitch.

use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::{KeyCode, Transform};
use engine_physics::PhysicsState;
use engine_render::Camera;
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FirstPerson {
    /// Radians around +Y. 0 looks down −Z.
    #[serde(default)]
    pub yaw: f32,
    /// Radians. Positive looks up.
    #[serde(default)]
    pub pitch: f32,
    #[serde(default = "default_sensitivity")]
    pub sensitivity: f32,
    /// Metres per second.
    #[serde(default = "default_speed")]
    pub speed: f32,
    #[serde(default = "default_jump_speed")]
    pub jump_speed: f32,
    #[serde(default = "default_gravity")]
    pub gravity: f32,
    /// Eye height above the body's origin (the capsule's centre).
    #[serde(default = "default_eye_offset")]
    pub eye_offset: f32,
    /// Current vertical speed; 0 means resting on the ground.
    #[serde(default)]
    pub vertical: f32,
}

fn default_sensitivity() -> f32 {
    0.0025
}
fn default_speed() -> f32 {
    3.0
}
fn default_jump_speed() -> f32 {
    4.5
}
fn default_gravity() -> f32 {
    15.0
}
fn default_eye_offset() -> f32 {
    0.75
}

/// Kept short of ±90°: the renderer's look-at uses a fixed +Y up vector.
const PITCH_LIMIT: f32 = 1.5;

impl engine_cli::registry::Named for FirstPerson {
    const NAME: &'static str = "FirstPerson";
}

impl FirstPerson {
    /// Unit look direction from yaw/pitch.
    pub fn forward(&self) -> Vec3 {
        Quat::from_rotation_y(self.yaw) * Quat::from_rotation_x(self.pitch) * Vec3::NEG_Z
    }
}

/// Marks the camera that follows the (lowest-id) `FirstPerson` body.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FirstPersonCamera {}

impl engine_cli::registry::Named for FirstPersonCamera {
    const NAME: &'static str = "FirstPersonCamera";
}

/// Look + move. Must run before "physics", which consumes the kinematic
/// targets `move_character` stages.
pub fn first_person_system(args: &mut SystemArgs) -> Result<(), SystemError> {
    let dt = args.dt;
    let delta = args
        .resources
        .get::<engine_core::MouseDelta>()
        .copied()
        .unwrap_or_default();
    let (local_dir, jump) = match args.resources.get::<engine_core::Input>() {
        Some(input) => {
            let mut d = Vec3::ZERO;
            if input.is_held(KeyCode::W) {
                d += Vec3::NEG_Z;
            }
            if input.is_held(KeyCode::S) {
                d += Vec3::Z;
            }
            if input.is_held(KeyCode::A) {
                d += Vec3::NEG_X;
            }
            if input.is_held(KeyCode::D) {
                d += Vec3::X;
            }
            (d.normalize_or_zero(), input.is_held(KeyCode::Space))
        }
        None => (Vec3::ZERO, false),
    };

    let mut bodies: Vec<(hecs::Entity, FirstPerson)> = args
        .world
        .query::<&FirstPerson>()
        .iter()
        .map(|(e, fp)| (e, *fp))
        .collect();
    bodies.sort_by_key(|(e, _)| e.to_bits());

    {
        let Some(state) = args.resources.get_mut::<PhysicsState>() else {
            return Ok(());
        };
        for (entity, fp) in &mut bodies {
            fp.yaw -= delta.dx * fp.sensitivity;
            fp.pitch = (fp.pitch - delta.dy * fp.sensitivity).clamp(-PITCH_LIMIT, PITCH_LIMIT);

            if jump && fp.vertical == 0.0 {
                fp.vertical = fp.jump_speed;
            }
            fp.vertical -= fp.gravity * dt;
            let horizontal = Quat::from_rotation_y(fp.yaw) * local_dir * fp.speed * dt;
            let desired = Vec3::new(horizontal.x, fp.vertical * dt, horizontal.z);
            if let Some(result) = state.move_character(*entity, desired) {
                if result.grounded && fp.vertical < 0.0 {
                    fp.vertical = 0.0;
                }
            }
        }
    }

    for (entity, fp) in bodies {
        if let Ok(mut c) = args.world.get::<&mut FirstPerson>(entity) {
            *c = fp;
        }
    }
    Ok(())
}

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
            sensitivity: 0.0,
            speed: 0.0,
            jump_speed: 0.0,
            gravity: 0.0,
            eye_offset: 0.0,
            vertical: 0.0,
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
}
