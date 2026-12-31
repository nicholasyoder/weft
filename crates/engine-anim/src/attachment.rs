//! Holding an entity to a joint of a skeleton (ADR-0098): a pack on a
//! back, a lamp in a hand.

use engine_core::Transform;
use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};

/// Holds an entity to one joint of an [`crate::Animator`]'s skeleton: every
/// tick, once the animator's pose is final (after its [`crate::FootIk`]),
/// `animation_step` writes this entity's `Transform` as the joint's place in
/// the world with `offset` applied inside it. A rigid mesh, a `Light`, a
/// `ParticleEmitter` or a placed sound can be held.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "AttachedToFields")]
pub struct AttachedTo {
    /// The entity with the `Animator`, named as `inspect` names it, like
    /// `PosedBy`'s. A part of an animated prefab can leave it out: the
    /// expansion fills in the placement's.
    pub animator: String,
    /// The joint, by its glTF node's name (`Bip01 Spine2`), as `engine
    /// import` lists them.
    pub joint: String,
    /// Where the entity sits in the joint's own space: metres along the
    /// joint's axes, which are the rig's, not the figure's.
    pub offset: Transform,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AttachedToFields {
    animator: String,
    joint: String,
    #[serde(default)]
    offset: Transform,
}

impl TryFrom<AttachedToFields> for AttachedTo {
    type Error = String;

    fn try_from(f: AttachedToFields) -> Result<Self, String> {
        for (field, name) in [("animator", &f.animator), ("joint", &f.joint)] {
            if name.is_empty() {
                return Err(format!("AttachedTo {field} is empty"));
            }
        }
        let Transform {
            position,
            rotation,
            scale,
        } = f.offset;
        if !(position.is_finite() && scale.is_finite()) {
            return Err("AttachedTo offset must be finite".to_string());
        }
        if !(rotation.is_finite() && rotation.length_squared() > 1e-12) {
            return Err(format!(
                "AttachedTo offset's rotation must be a finite, non-zero quaternion (got {rotation})"
            ));
        }
        Ok(Self {
            animator: f.animator,
            joint: f.joint,
            offset: Transform {
                rotation: rotation.normalize(),
                ..f.offset
            },
        })
    }
}

/// Where an entity held at `offset` in a joint is, in the world: the joint
/// at `joint` in the space of the figure at `animator`. A joint scaled to
/// nothing has no rotation to give, so the entity keeps `was`, its last.
pub(crate) fn place(animator: &Transform, joint: Mat4, offset: &Transform, was: Quat) -> Transform {
    let figure =
        Mat4::from_scale_rotation_translation(animator.scale, animator.rotation, animator.position);
    let world = figure * joint;
    let position = world.transform_point3(offset.position);
    if world.determinant().abs() < 1e-12 {
        return Transform {
            position,
            rotation: was,
            scale: Vec3::ZERO,
        };
    }
    let (scale, rotation, _) = world.to_scale_rotation_translation();
    Transform {
        position,
        rotation: (rotation * offset.rotation).normalize(),
        scale: scale * offset.scale,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_placed_in_the_joint_in_the_figure() {
        let figure = Transform {
            position: Vec3::new(10.0, 0.0, 0.0),
            rotation: Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            scale: Vec3::splat(2.0),
        };
        let joint = Mat4::from_rotation_translation(
            Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
            Vec3::new(0.0, 1.0, 0.0),
        );
        let offset = Transform {
            position: Vec3::new(0.5, 0.0, 0.0),
            rotation: Quat::from_rotation_x(0.3),
            scale: Vec3::new(1.0, 3.0, 1.0),
        };
        let placed = place(&figure, joint, &offset, Quat::IDENTITY);
        // Half a metre along the joint's x, which points up, doubled.
        assert!(placed.position.distance(Vec3::new(10.0, 3.0, 0.0)) < 1e-5);
        let rotation =
            figure.rotation * Quat::from_rotation_z(std::f32::consts::FRAC_PI_2) * offset.rotation;
        assert!(placed.rotation.dot(rotation).abs() > 1.0 - 1e-6);
        assert!(placed.scale.distance(Vec3::new(2.0, 6.0, 2.0)) < 1e-5);
    }

    #[test]
    fn a_joint_scaled_to_nothing_hides_what_it_holds() {
        let was = Quat::from_rotation_y(1.0);
        let joint = Mat4::from_scale(Vec3::ZERO);
        let placed = place(&Transform::default(), joint, &Transform::default(), was);
        assert_eq!((placed.scale, placed.rotation), (Vec3::ZERO, was));
        assert!(placed.position.is_finite());
    }

    #[test]
    fn bad_attachments_fail_to_load_naming_why() {
        let load = |json: &str| serde_json::from_str::<AttachedTo>(json).map_err(|e| e.to_string());
        let ok = load(r#"{"animator": "a", "joint": "hand"}"#).unwrap();
        assert_eq!(ok.offset, Transform::default());
        for (json, needle) in [
            (r#"{"joint": "hand"}"#, "animator"),
            (r#"{"animator": "a"}"#, "joint"),
            (r#"{"animator": "", "joint": "hand"}"#, "animator is empty"),
            (r#"{"animator": "a", "joint": ""}"#, "joint is empty"),
            (r#"{"animator": "a", "joint": "b", "at": 1}"#, "at"),
            (
                r#"{"animator": "a", "joint": "b", "offset": {"rotation": [0, 0, 0, 0]}}"#,
                "non-zero quaternion",
            ),
        ] {
            let err = load(json).unwrap_err();
            assert!(err.contains(needle), "{json}: {err}");
        }
    }
}
