//! The third-person camera. The engine has a first-person camera rig only
//! (ADR-0046, hiker P9); this is the least that makes a third-person one.
//!
//! The camera orbits a pivot just above the hiker's shoulders, `distance`
//! metres back along the view and `shoulder` metres to its right, so the
//! hiker stands a little left of centre and the path ahead shows past
//! them. The view's yaw and pitch are the `FirstPerson` body's, which the
//! engine's controller turns with the mouse and the arrow keys (and
//! moves WASD relative to); this clamps the pitch to the orbit's range.
//!
//! What's between the pivot and the camera is checked with one ray
//! (`PhysicsState::cast_ray`, the only query there is), and the camera is
//! pulled in to `clearance` short of what it hits: the ground, a trunk, a
//! rock. A ray is thin: the camera's near plane can still clip a trunk the
//! ray passes beside, and the firs' crowns have no collider, so the camera
//! goes into them (hiker P11). Being pulled in and let out is instant:
//! nothing smooths it.
//!
//! The mouse wheel zooms: each line of `Input::scroll` (a notch) away from
//! the player brings the camera [`ZOOM_PER_LINE`] of the way closer, and
//! one toward them takes it back out, between `min_distance` and
//! `max_distance` (ADR-0089).

use engine_controller::FirstPerson;
use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::{Camera, Input, Transform};
use engine_physics::PhysicsState;
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

/// Marks the camera that orbits the (lowest-id) `FirstPerson` body. Every
/// value must be finite, `0 < min_distance <= distance <= max_distance`
/// and `min_pitch` below `max_pitch` (`SCENE_COMPONENT_ERROR` otherwise).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "OrbitFields")]
pub struct OrbitCamera {
    /// Metres from the pivot back to the camera, with nothing in the way.
    /// The wheel changes it.
    pub distance: f32,
    /// The range the wheel zooms `distance` over.
    pub min_distance: f32,
    pub max_distance: f32,
    /// Metres from the body's centre up to the pivot.
    pub pivot: f32,
    /// Metres the camera sits right of the pivot (negative: left).
    pub shoulder: f32,
    /// The view's pitch range, radians; negative looks down.
    pub min_pitch: f32,
    pub max_pitch: f32,
    /// Metres kept between the camera and what the ray hits.
    pub clearance: f32,
}

impl engine_cli::registry::Named for OrbitCamera {
    const NAME: &'static str = "OrbitCamera";
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OrbitFields {
    #[serde(default = "default_distance")]
    distance: f32,
    #[serde(default = "default_min_distance")]
    min_distance: f32,
    #[serde(default = "default_max_distance")]
    max_distance: f32,
    #[serde(default = "default_pivot")]
    pivot: f32,
    #[serde(default = "default_shoulder")]
    shoulder: f32,
    #[serde(default = "default_min_pitch")]
    min_pitch: f32,
    #[serde(default = "default_max_pitch")]
    max_pitch: f32,
    #[serde(default = "default_clearance")]
    clearance: f32,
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
fn default_pivot() -> f32 {
    0.65
}
fn default_shoulder() -> f32 {
    0.4
}
fn default_min_pitch() -> f32 {
    -1.0
}
fn default_max_pitch() -> f32 {
    0.6
}
fn default_clearance() -> f32 {
    0.25
}

impl TryFrom<OrbitFields> for OrbitCamera {
    type Error = String;

    fn try_from(f: OrbitFields) -> Result<Self, String> {
        for (name, value) in [
            ("distance", f.distance),
            ("min_distance", f.min_distance),
            ("max_distance", f.max_distance),
            ("pivot", f.pivot),
            ("shoulder", f.shoulder),
            ("min_pitch", f.min_pitch),
            ("max_pitch", f.max_pitch),
            ("clearance", f.clearance),
        ] {
            if !value.is_finite() {
                return Err(format!(
                    "OrbitCamera {name} must be a finite number (got {value})"
                ));
            }
        }
        if f.min_distance <= 0.0
            || f.distance < f.min_distance
            || f.distance > f.max_distance
            || f.clearance < 0.0
        {
            return Err(format!(
                "OrbitCamera needs 0 < min_distance <= distance <= max_distance and a \
                 non-negative clearance (got {} <= {} <= {}, clearance {})",
                f.min_distance, f.distance, f.max_distance, f.clearance
            ));
        }
        if f.min_pitch >= f.max_pitch
            || f.min_pitch < -engine_controller::PITCH_LIMIT
            || f.max_pitch > engine_controller::PITCH_LIMIT
        {
            return Err(format!(
                "OrbitCamera min_pitch ({}) must be below max_pitch ({}), both within ±{}",
                f.min_pitch,
                f.max_pitch,
                engine_controller::PITCH_LIMIT
            ));
        }
        Ok(OrbitCamera {
            distance: f.distance,
            min_distance: f.min_distance,
            max_distance: f.max_distance,
            pivot: f.pivot,
            shoulder: f.shoulder,
            min_pitch: f.min_pitch,
            max_pitch: f.max_pitch,
            clearance: f.clearance,
        })
    }
}

/// The closest the camera is pulled in to the pivot.
const NEAREST: f32 = 0.3;

/// How much one line of scroll away from the player shortens the
/// distance: a notch brings the camera 15% closer, one back undoes it.
pub const ZOOM_PER_LINE: f32 = 0.15;

/// `distance` after `lines` of scroll, kept in the orbit's range.
fn zoomed(orbit: &OrbitCamera, lines: f32) -> f32 {
    (orbit.distance * (1.0 - ZOOM_PER_LINE).powf(lines))
        .clamp(orbit.min_distance, orbit.max_distance)
}

/// Where the camera goes and what it looks at, for a body at `centre`
/// viewed along `forward` (yaw `yaw`), with nothing in the way.
fn rig(orbit: &OrbitCamera, centre: Vec3, yaw: f32, forward: Vec3) -> (Vec3, Vec3, Vec3) {
    let pivot = centre + Vec3::Y * orbit.pivot;
    let right = Quat::from_rotation_y(yaw) * Vec3::X;
    let eye = pivot + right * orbit.shoulder - forward * orbit.distance;
    let target = pivot + right * orbit.shoulder + forward * 20.0;
    (pivot, eye, target)
}

/// Zooms every `OrbitCamera` by this tick's scroll and places them behind
/// the lowest-id `FirstPerson` body. Runs after "physics" (this tick's
/// position).
pub fn orbit_camera_system(args: &mut SystemArgs) -> Result<(), SystemError> {
    let scroll = args.resources.get::<Input>().map_or(0.0, Input::scroll);
    if scroll != 0.0 {
        for (_, orbit) in args.world.query::<&mut OrbitCamera>().iter() {
            orbit.distance = zoomed(orbit, scroll);
        }
    }
    let Some((orbit, _)) = args
        .world
        .query::<(&OrbitCamera, &Camera)>()
        .iter()
        .map(|(e, (o, _))| (*o, e))
        .min_by_key(|(_, e)| e.to_bits())
    else {
        return Ok(());
    };
    let mut bodies: Vec<_> = args
        .world
        .query::<(&FirstPerson, &Transform)>()
        .iter()
        .map(|(e, (_, t))| (e, t.position))
        .collect();
    bodies.sort_by_key(|(e, _)| e.to_bits());
    let Some(&(body, centre)) = bodies.first() else {
        return Ok(());
    };
    let fp = {
        let mut fp = args.world.get::<&mut FirstPerson>(body).map_err(|e| {
            SystemError::new("HIKER_NO_BODY", format!("the hiker's body is gone: {e}"))
        })?;
        fp.pitch = fp.pitch.clamp(orbit.min_pitch, orbit.max_pitch);
        *fp
    };

    let (pivot, mut eye, target) = rig(&orbit, centre, fp.yaw, fp.forward());
    if let Some(physics) = args.resources.get::<PhysicsState>() {
        let offset = eye - pivot;
        let length = offset.length();
        let direction = offset / length;
        let hit = physics
            .cast_ray(pivot, direction, length + orbit.clearance, Some(body))
            .map_err(|e| e.named(args.world, body))?;
        if let Some(hit) = hit {
            let reach = (hit.distance - orbit.clearance).clamp(NEAREST.min(length), length);
            eye = pivot + direction * reach;
        }
    }

    for (_, (_, transform, camera)) in args
        .world
        .query::<(&OrbitCamera, &mut Transform, &mut Camera)>()
        .iter()
    {
        transform.position = eye;
        camera.target = target;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_camera_sits_behind_right_and_above_and_looks_ahead() {
        let orbit: OrbitCamera = serde_json::from_str("{}").unwrap();
        let fp = FirstPerson {
            pitch: -0.3,
            ..FirstPerson::default()
        };
        // Yaw 0 looks down -Z: behind is +Z, right is +X.
        let (pivot, eye, target) = rig(&orbit, Vec3::ZERO, 0.0, fp.forward());
        assert!(
            eye.z > pivot.z + 2.5 && eye.x > 0.3 && eye.y > pivot.y,
            "{eye}"
        );
        assert!(target.z < -10.0, "{target}");
        assert!(((eye - pivot).length() - (3.0f32.powi(2) + 0.16).sqrt()).abs() < 1e-4);
    }

    #[test]
    fn bad_values_fail_to_load() {
        for json in [
            r#"{"distance": 0.0}"#,
            r#"{"distance": 9.0}"#,
            r#"{"distance": 1.0}"#,
            r#"{"min_distance": 0.0, "distance": 1.0}"#,
            r#"{"min_pitch": 0.5, "max_pitch": 0.2}"#,
            r#"{"max_pitch": 2.0}"#,
            r#"{"zoom": 1.0}"#,
        ] {
            assert!(serde_json::from_str::<OrbitCamera>(json).is_err(), "{json}");
        }
    }

    #[test]
    fn scroll_zooms_by_a_share_a_line_within_the_range() {
        let orbit: OrbitCamera = serde_json::from_str(r#"{"distance": 4.0}"#).unwrap();
        assert!((zoomed(&orbit, 1.0) - 3.4).abs() < 1e-5);
        assert!((zoomed(&orbit, -1.0) - 4.0 / 0.85).abs() < 1e-5);
        assert_eq!(zoomed(&orbit, 0.0), 4.0);
        assert_eq!(zoomed(&orbit, 20.0), 1.5);
        assert_eq!(zoomed(&orbit, -20.0), 8.0);
    }
}
