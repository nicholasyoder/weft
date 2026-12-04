//! Placed sound (ADR-0062): one function turns a source's position and the
//! listener's pose into a gain and a pan. Both backends apply its result
//! the same way, as a per-voice volume and a pan with kira's own panning
//! law (`kira::Frame::panned`), so `engine mix` and `engine play` share
//! this math instead of `play` using kira's spatial tracks, whose
//! attenuation and panning the offline mixer couldn't reproduce.

use engine_core::{Camera, Transform};
use glam::Vec3;

use crate::components::{AudioHeard, AudioSpatial, Rolloff};

/// Where the listener is and which way is its right: the scene's camera,
/// looking from its `Transform.position` toward `Camera.target`, with the
/// world's +Y up. Stereo has no front or back, so only the right vector
/// matters for the pan.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Listener {
    pub position: Vec3,
    /// Zero when the camera looks straight up or down (or at itself):
    /// there's no left or right then, and everything is heard centred.
    pub right: Vec3,
}

impl Listener {
    pub fn from_camera(transform: &Transform, camera: &Camera) -> Self {
        let forward = (camera.target - transform.position).normalize_or_zero();
        Self {
            position: transform.position,
            right: forward.cross(Vec3::Y).normalize_or_zero(),
        }
    }
}

/// How `listener` hears a sound at `position` with `spatial`'s falloff.
///
/// The gain is `1` within `min_distance` and `0` at `max_distance`.
/// Between them, `Linear` is a straight line, and `Inverse` is
/// `min_distance / distance` lowered just enough to meet zero at
/// `max_distance`: `(min/d - min/max) / (1 - min/max)`, which is within a
/// few percent of the physical inverse law when `max` is well beyond
/// `min`.
///
/// The pan is the source's offset along the listener's right, over the
/// distance, but never over less than `min_distance`: a source far to the
/// right pans fully right, and one the listener walks through eases
/// across the centre instead of jumping from ear to ear.
pub fn hear(listener: &Listener, position: Vec3, spatial: &AudioSpatial) -> AudioHeard {
    let offset = position - listener.position;
    let distance = offset.length();
    let (min, max) = (spatial.min_distance, spatial.max_distance);
    let d = distance.clamp(min, max);
    let gain = match spatial.rolloff {
        Rolloff::Linear => (max - d) / (max - min),
        Rolloff::Inverse => {
            let floor = min / max;
            (min / d - floor) / (1.0 - floor)
        }
    }
    .clamp(0.0, 1.0);
    let pan = (offset.dot(listener.right) / distance.max(min)).clamp(-1.0, 1.0);
    AudioHeard {
        gain,
        pan,
        distance,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listener_looking_down_negative_z() -> Listener {
        Listener::from_camera(
            &Transform::default(),
            &Camera {
                target: Vec3::NEG_Z,
                ..camera()
            },
        )
    }

    fn camera() -> Camera {
        serde_json::from_str(r#"{"target": [0, 0, -1]}"#).unwrap()
    }

    fn spatial(rolloff: Rolloff) -> AudioSpatial {
        AudioSpatial {
            min_distance: 1.0,
            max_distance: 11.0,
            rolloff,
        }
    }

    #[test]
    fn the_right_is_plus_x_when_looking_down_negative_z() {
        assert_eq!(listener_looking_down_negative_z().right, Vec3::X);
    }

    #[test]
    fn full_volume_within_min_distance_and_silent_beyond_max() {
        let l = listener_looking_down_negative_z();
        for rolloff in [Rolloff::Inverse, Rolloff::Linear] {
            let s = spatial(rolloff);
            assert_eq!(hear(&l, Vec3::new(0.0, 0.0, -0.5), &s).gain, 1.0);
            assert_eq!(hear(&l, Vec3::new(0.0, 0.0, -1.0), &s).gain, 1.0);
            assert_eq!(hear(&l, Vec3::new(0.0, 0.0, -11.0), &s).gain, 0.0);
            assert_eq!(hear(&l, Vec3::new(0.0, 0.0, -40.0), &s).gain, 0.0);
        }
    }

    #[test]
    fn linear_falls_in_a_straight_line_and_inverse_like_one_over_distance() {
        let l = listener_looking_down_negative_z();
        let linear = hear(&l, Vec3::new(0.0, 0.0, -6.0), &spatial(Rolloff::Linear));
        assert!((linear.gain - 0.5).abs() < 1e-6, "{linear:?}");
        // min/d = 0.5 at 2 m, lowered toward zero at 11 m: (0.5 - 1/11) / (1 - 1/11).
        let inverse = hear(&l, Vec3::new(0.0, 0.0, -2.0), &spatial(Rolloff::Inverse));
        assert!((inverse.gain - 0.45).abs() < 1e-6, "{inverse:?}");
        assert_eq!(inverse.distance, 2.0);
    }

    #[test]
    fn pans_toward_the_side_the_source_is_on() {
        let l = listener_looking_down_negative_z();
        let s = spatial(Rolloff::Inverse);
        assert!((hear(&l, Vec3::new(5.0, 0.0, 0.0), &s).pan - 1.0).abs() < 1e-6);
        assert!((hear(&l, Vec3::new(-5.0, 0.0, 0.0), &s).pan + 1.0).abs() < 1e-6);
        assert_eq!(hear(&l, Vec3::new(0.0, 0.0, -5.0), &s).pan, 0.0);
        // Behind is centred too: stereo can't tell front from back.
        assert_eq!(hear(&l, Vec3::new(0.0, 0.0, 5.0), &s).pan, 0.0);
        let diagonal = hear(&l, Vec3::new(3.0, 0.0, -3.0), &s).pan;
        assert!((diagonal - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);
    }

    #[test]
    fn a_source_inside_min_distance_eases_through_the_centre() {
        let l = listener_looking_down_negative_z();
        let s = spatial(Rolloff::Inverse);
        assert!((hear(&l, Vec3::new(0.25, 0.0, 0.0), &s).pan - 0.25).abs() < 1e-6);
        assert_eq!(hear(&l, Vec3::ZERO, &s).pan, 0.0);
    }

    #[test]
    fn looking_straight_down_hears_everything_centred() {
        let l = Listener::from_camera(
            &Transform {
                position: Vec3::new(0.0, 5.0, 0.0),
                ..Transform::default()
            },
            &Camera {
                target: Vec3::ZERO,
                ..camera()
            },
        );
        assert_eq!(l.right, Vec3::ZERO);
        assert_eq!(
            hear(&l, Vec3::new(3.0, 0.0, 0.0), &spatial(Rolloff::Inverse)).pan,
            0.0
        );
    }
}
