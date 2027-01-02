//! Procedural per-joint overrides (`JointOverrides`): head look-at, turret
//! aiming, and weapon/hit recoil composed cleanly inside `animation_step` after
//! authored clips and procedural locomotion.

use std::f32::consts::FRAC_PI_2;

use engine_assets::skeleton::Skeleton;
use engine_core::scheduler::SystemError;
use engine_core::{entity_label, Transform};
use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::ik::{matrix_rotation, rotate_subtree_about, JointRef};

/// Procedural per-joint overrides evaluated inside `animation_step` right after
/// `FootIk` / `LeggedLocomotion` and before `AttachedTo` and `JointPalette`
/// generation.
///
/// Running after body suspension means a `LookAtWorld` head or turret tracks
/// its world-space target steadily even as the chassis pitches and rolls over
/// slopes, stairs, and hit impulses.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "JointOverridesFields")]
pub struct JointOverrides {
    pub entries: Vec<JointOverride>,
}

/// One joint override entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JointOverride {
    pub joint: JointRef,
    #[serde(flatten)]
    pub mode: OverrideMode,
}

/// How an override modifies its target joint (and rigidly carries descendants).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum OverrideMode {
    /// Additive rotation in the joint's current local frame (e.g. recoil kick,
    /// damaged actuator twitch).
    AdditiveLocal {
        rotation: Quat,
        #[serde(default = "one")]
        weight: f32,
    },
    /// Replaces the joint's rotation relative to its parent (blended by `weight`).
    ReplaceLocal {
        rotation: Quat,
        #[serde(default = "one")]
        weight: f32,
    },
    /// Aims the joint's local forward axis toward a world-space point, clamped
    /// to symmetric yaw/pitch limits in the parent's frame.
    LookAtWorld {
        target: Vec3,
        /// Which axis of the joint points forward in rest pose (default `-Z`).
        #[serde(default = "default_local_forward")]
        local_forward: Vec3,
        /// Which axis of the joint points up in rest pose (default `+Y`).
        #[serde(default = "default_local_up")]
        local_up: Vec3,
        /// Maximum horizontal yaw offset from neutral parent frame (radians).
        #[serde(default = "default_max_yaw")]
        max_yaw: f32,
        /// Maximum vertical pitch offset from neutral parent frame (radians).
        #[serde(default = "default_max_pitch")]
        max_pitch: f32,
        #[serde(default = "one")]
        weight: f32,
    },
}

fn one() -> f32 {
    1.0
}
fn default_local_forward() -> Vec3 {
    Vec3::NEG_Z
}
fn default_local_up() -> Vec3 {
    Vec3::Y
}
fn default_max_yaw() -> f32 {
    1.4
}
fn default_max_pitch() -> f32 {
    0.7
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JointOverridesFields {
    #[serde(default)]
    entries: Vec<JointOverride>,
}

impl TryFrom<JointOverridesFields> for JointOverrides {
    type Error = String;

    fn try_from(f: JointOverridesFields) -> Result<Self, String> {
        let overrides = JointOverrides { entries: f.entries };
        overrides.validate()?;
        Ok(overrides)
    }
}

impl JointOverrides {
    pub fn validate(&self) -> Result<(), String> {
        for (i, entry) in self.entries.iter().enumerate() {
            entry
                .joint
                .validate()
                .map_err(|why| format!("JointOverrides entries[{i}]: {why}"))?;
            match entry.mode {
                OverrideMode::AdditiveLocal { rotation, weight }
                | OverrideMode::ReplaceLocal { rotation, weight } => {
                    if !(rotation.is_finite() && rotation.length_squared() > 1e-12) {
                        return Err(format!(
                            "JointOverrides entries[{i}] rotation must be finite and non-zero"
                        ));
                    }
                    if !(0.0..=1.0).contains(&weight) {
                        return Err(format!(
                            "JointOverrides entries[{i}] weight must be in [0, 1] (got {weight})"
                        ));
                    }
                }
                OverrideMode::LookAtWorld {
                    target,
                    local_forward,
                    local_up,
                    max_yaw,
                    max_pitch,
                    weight,
                } => {
                    if !target.is_finite() {
                        return Err(format!("JointOverrides entries[{i}] target must be finite"));
                    }
                    if !(local_forward.is_finite() && local_forward.length_squared() > 1e-8) {
                        return Err(format!(
                            "JointOverrides entries[{i}] local_forward must be finite and non-zero"
                        ));
                    }
                    if !(local_up.is_finite() && local_up.length_squared() > 1e-8) {
                        return Err(format!(
                            "JointOverrides entries[{i}] local_up must be finite and non-zero"
                        ));
                    }
                    if !(max_yaw.is_finite() && (0.0..=std::f32::consts::PI).contains(&max_yaw)) {
                        return Err(format!(
                            "JointOverrides entries[{i}] max_yaw must be in [0, pi] (got {max_yaw})"
                        ));
                    }
                    if !(max_pitch.is_finite() && (0.0..FRAC_PI_2).contains(&max_pitch)) {
                        return Err(format!(
                            "JointOverrides entries[{i}] max_pitch must be in [0, pi/2) (got {max_pitch})"
                        ));
                    }
                    if !(0.0..=1.0).contains(&weight) {
                        return Err(format!(
                            "JointOverrides entries[{i}] weight must be in [0, 1] (got {weight})"
                        ));
                    }
                }
            }
        }
        Ok(())
    }
}

/// Applies all [`JointOverrides`] entries to `model_matrices` in place.
pub(crate) fn apply_joint_overrides(
    world: &hecs::World,
    entity: hecs::Entity,
    transform: Transform,
    skeleton: &Skeleton,
    model_matrices: &mut [Mat4],
    overrides: &JointOverrides,
) -> Result<(), SystemError> {
    if overrides.entries.is_empty() {
        return Ok(());
    }
    if let Err(reason) = overrides.validate() {
        let label = entity_label(world, entity);
        return Err(SystemError::new(
            "ANIMATION_INVALID_OVERRIDE",
            format!("entity {label}'s JointOverrides is invalid: {reason}"),
        )
        .with_entity(label));
    }

    let m_entity = Mat4::from_scale_rotation_translation(
        transform.scale,
        transform.rotation,
        transform.position,
    );
    let m_inv = m_entity.inverse();
    if !m_inv.is_finite() {
        return Ok(());
    }

    for entry in &overrides.entries {
        let joint = entry.joint.resolve(skeleton).map_err(|why| {
            let label = entity_label(world, entity);
            SystemError::new(
                "ANIMATION_UNKNOWN_JOINT",
                format!("entity {label}'s JointOverrides: {why}"),
            )
            .with_entity(label)
        })?;
        let j = joint as usize;
        let pivot = model_matrices[j].w_axis.truncate();
        let r_cur = matrix_rotation(model_matrices[j]);

        match entry.mode {
            OverrideMode::AdditiveLocal { rotation, weight } => {
                if weight <= 1e-6 {
                    continue;
                }
                let q_add = Quat::IDENTITY.slerp(rotation.normalize(), weight);
                // Local additive: R_want = R_cur * q_add => delta_model = R_want * R_cur^-1
                let d_model = (r_cur * q_add * r_cur.inverse()).normalize();
                rotate_subtree_about(skeleton, model_matrices, joint, pivot, d_model);
            }
            OverrideMode::ReplaceLocal { rotation, weight } => {
                if weight <= 1e-6 {
                    continue;
                }
                let r_parent = skeleton.joints[j]
                    .parent
                    .map(|p| matrix_rotation(model_matrices[p as usize]))
                    .unwrap_or(Quat::IDENTITY);
                let r_target = (r_parent * rotation.normalize()).normalize();
                let r_want = r_cur.slerp(r_target, weight).normalize();
                let d_model = (r_want * r_cur.inverse()).normalize();
                rotate_subtree_about(skeleton, model_matrices, joint, pivot, d_model);
            }
            OverrideMode::LookAtWorld {
                target,
                local_forward,
                local_up,
                max_yaw,
                max_pitch,
                weight,
            } => {
                if weight <= 1e-6 {
                    continue;
                }
                let target_model = m_inv.transform_point3(target);
                let to_target = target_model - pivot;
                if to_target.length_squared() <= 1e-8 {
                    continue;
                }
                let dir_model = to_target.normalize();

                // Build orthonormal reference frame of the joint's current posed orientation.
                let fwd_loc = local_forward.normalize();
                let up_raw = local_up.normalize();
                let right_loc = fwd_loc.cross(up_raw);
                if right_loc.length_squared() <= 1e-8 {
                    continue;
                }
                let right_loc = right_loc.normalize();
                let up_loc = right_loc.cross(fwd_loc).normalize();

                // Express target direction in the joint's current (pre-override) frame.
                let dir_local = r_cur.inverse() * dir_model;
                let f = dir_local.dot(fwd_loc);
                let r = dir_local.dot(right_loc);
                let u = dir_local.dot(up_loc);

                // Yaw around local_up (positive turns fwd toward -right in RH frame:
                // verify: rotating fwd_loc by angle around up_loc gives cos*fwd - sin*right).
                let yaw = (-r).atan2(f).clamp(-max_yaw, max_yaw);
                let horiz = f.hypot(r).max(1e-6);
                let pitch = u.atan2(horiz).clamp(-max_pitch, max_pitch);

                let q_yaw = Quat::from_axis_angle(up_loc, yaw);
                let q_pitch = Quat::from_axis_angle(right_loc, pitch);
                let q_aim_local = (q_yaw * q_pitch).normalize();
                let q_blended = Quat::IDENTITY.slerp(q_aim_local, weight);
                let d_model = (r_cur * q_blended * r_cur.inverse()).normalize();
                rotate_subtree_about(skeleton, model_matrices, joint, pivot, d_model);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sampling;
    use engine_assets::skeleton::{Joint, Trs};

    fn trs(t: [f32; 3]) -> Trs {
        Trs {
            translation: t,
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
        }
    }

    #[test]
    fn look_at_world_aims_head_toward_target_within_limits() {
        let j = |name: &str, parent, t| Joint {
            name: Some(name.into()),
            parent,
            inverse_bind_matrix: Mat4::IDENTITY.to_cols_array_2d(),
            local_rest_transform: trs(t),
        };
        let skel = Skeleton {
            joints: vec![
                j("root", None, [0.0, 0.0, 0.0]),
                j("chassis", Some(0), [0.0, 0.6, 0.0]),
                j("head", Some(1), [0.0, 0.2, -0.3]),
            ],
        };
        let mut model = sampling::rest_model_poses(&skel);
        let world = hecs::World::new();
        let target = Vec3::new(3.0, 1.8, -4.0);
        let overrides = JointOverrides {
            entries: vec![JointOverride {
                joint: "head".into(),
                mode: OverrideMode::LookAtWorld {
                    target,
                    local_forward: Vec3::NEG_Z,
                    local_up: Vec3::Y,
                    max_yaw: 1.4,
                    max_pitch: 0.7,
                    weight: 1.0,
                },
            }],
        };
        apply_joint_overrides(
            &world,
            hecs::Entity::DANGLING,
            Transform::default(),
            &skel,
            &mut model,
            &overrides,
        )
        .unwrap();

        let head_pos = model[2].w_axis.truncate();
        let head_fwd = matrix_rotation(model[2]) * Vec3::NEG_Z;
        let want_dir = (target - head_pos).normalize();
        assert!(
            head_fwd.dot(want_dir) > 0.999,
            "head_fwd={head_fwd}, want={want_dir}"
        );
    }
}
