//! Generalized deterministic inverse kinematics solvers (N-leg procedural
//! locomotion, shared with `FootIk`).
//!
//! All solvers operate in **model space** on `model_matrices: &mut [Mat4]`
//! (root-first joint transforms before `inverse_bind_matrix` multiplication)
//! and apply rigid subtree rotations so descendant joints (toes, sensors,
//! attachments) follow cleanly on the same tick.

pub mod abduct_two_bone;
pub mod fabrik;
pub mod two_bone;

use engine_assets::skeleton::Skeleton;
use glam::{Mat4, Quat, Vec3, Vec4};
use serde::{Deserialize, Serialize};

pub use abduct_two_bone::{solve_abduct_two_bone, AbductTwoBoneParams};
pub use fabrik::{solve_fabrik_chain, FabrikJointLimit, FabrikParams};
pub use two_bone::{solve_two_bone_chain, TwoBoneParams};

/// Identifies a joint in a skeleton by its glTF node name (preferred, ADR-0098)
/// or root-first index, or a `ChildOf` part name when using the articulated-node
/// locomotion backend.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum JointRef {
    Name(String),
    Index(u16),
}

impl JointRef {
    /// Resolves this reference against `skeleton` into a validated joint index.
    pub fn resolve(&self, skeleton: &Skeleton) -> Result<u16, String> {
        match self {
            JointRef::Name(name) => {
                if name.is_empty() {
                    return Err("joint name is empty".to_string());
                }
                let idx = skeleton
                    .joint_named(name)
                    .map_err(|why| format!("skeleton {why}"))?;
                u16::try_from(idx).map_err(|_| format!("joint index {idx} overflows u16"))
            }
            JointRef::Index(idx) => {
                if (*idx as usize) >= skeleton.joints.len() {
                    Err(format!(
                        "joint index {idx} is out of range for a skeleton with {} joints",
                        skeleton.joints.len()
                    ))
                } else {
                    Ok(*idx)
                }
            }
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        match self {
            JointRef::Name(name) if name.is_empty() => Err("joint name is empty".to_string()),
            _ => Ok(()),
        }
    }
}

impl From<&str> for JointRef {
    fn from(s: &str) -> Self {
        JointRef::Name(s.to_string())
    }
}

impl From<String> for JointRef {
    fn from(s: String) -> Self {
        JointRef::Name(s)
    }
}

impl From<u16> for JointRef {
    fn from(i: u16) -> Self {
        JointRef::Index(i)
    }
}

/// Smooth $C^1$ hyperbolic-tangent reach clamping to prevent hard knee-pop
/// singularities near full extension.
///
/// For `raw <= soft_start`, returns `raw` (clamped to `min_len`). Above
/// `soft_start`, asymptotically compresses into `[soft_start, max_len)` via
/// `tanh`. When `soft_start_ratio >= 1.0`, degrades to a plain hard clamp.
pub fn soft_clamp_distance(raw: f32, min_len: f32, max_len: f32, soft_start_ratio: f32) -> f32 {
    if min_len >= max_len {
        return max_len;
    }
    if raw <= min_len {
        return min_len;
    }
    let ratio = soft_start_ratio.clamp(0.5, 1.0);
    if ratio >= 0.9999 {
        return raw.min(max_len);
    }
    let soft_start = (max_len * ratio).max(min_len);
    if raw <= soft_start {
        return raw;
    }
    let span = (max_len - soft_start).max(1e-5);
    let excess = (raw - soft_start) / span;
    soft_start + span * excess.tanh()
}

/// Whether `ancestor` is `joint` or an ancestor of `joint` in `skeleton`.
pub(crate) fn is_ancestor(skeleton: &Skeleton, ancestor: u16, joint: u16) -> bool {
    let mut cur = Some(joint);
    while let Some(i) = cur {
        if i == ancestor {
            return true;
        }
        cur = skeleton.joints.get(i as usize).and_then(|j| j.parent);
    }
    false
}

/// Translates `root` and every descendant of `root` in `model_matrices` by
/// `delta` (model space).
pub(crate) fn translate_subtree(
    skeleton: &Skeleton,
    model_matrices: &mut [Mat4],
    root: u16,
    delta: Vec3,
) {
    if delta == Vec3::ZERO {
        return;
    }
    let d = Vec4::new(delta.x, delta.y, delta.z, 0.0);
    for (idx, m) in model_matrices
        .iter_mut()
        .enumerate()
        .take(skeleton.joints.len())
        .skip(root as usize)
    {
        if is_ancestor(skeleton, root, idx as u16) {
            m.w_axis += d;
        }
    }
}

/// Applies rigid rotation `rot` about `pivot` (model space) to `root` and
/// every descendant of `root` in `model_matrices`.
pub(crate) fn rotate_subtree_about(
    skeleton: &Skeleton,
    model_matrices: &mut [Mat4],
    root: u16,
    pivot: Vec3,
    rot: Quat,
) {
    if rot.w.abs() >= 1.0 - 1e-7 {
        return;
    }
    let delta =
        Mat4::from_translation(pivot) * Mat4::from_quat(rot) * Mat4::from_translation(-pivot);
    for (idx, m) in model_matrices
        .iter_mut()
        .enumerate()
        .take(skeleton.joints.len())
        .skip(root as usize)
    {
        if is_ancestor(skeleton, root, idx as u16) {
            *m = delta * *m;
        }
    }
}

/// Scales `root` and every descendant of `root` rigidly about `root`'s current
/// pivot (used e.g. to hide a `DisabledLegMode::Detached` limb cleanly).
#[allow(dead_code)]
pub(crate) fn scale_subtree_about(
    skeleton: &Skeleton,
    model_matrices: &mut [Mat4],
    root: u16,
    scale: Vec3,
) {
    let pivot = model_matrices[root as usize].w_axis.truncate();
    let delta =
        Mat4::from_translation(pivot) * Mat4::from_scale(scale) * Mat4::from_translation(-pivot);
    for (idx, m) in model_matrices
        .iter_mut()
        .enumerate()
        .take(skeleton.joints.len())
        .skip(root as usize)
    {
        if is_ancestor(skeleton, root, idx as u16) {
            *m = delta * *m;
        }
    }
}

/// Extracts the normalized rotation of a model-space joint matrix.
pub(crate) fn matrix_rotation(m: Mat4) -> Quat {
    let (_, rot, _) = m.to_scale_rotation_translation();
    rot.normalize()
}

/// Clamped shortest-arc rotation from `up` to `normal`, up to `max_angle`.
pub(crate) fn clamped_slope_rotation(up: Vec3, normal: Vec3, max_angle: f32) -> (Quat, f32) {
    let angle = up.angle_between(normal);
    if max_angle <= 0.0 || angle <= 1e-5 {
        return (Quat::IDENTITY, 0.0);
    }
    let clamped = angle.min(max_angle);
    let axis = up.cross(normal);
    if axis.length_squared() <= 1e-10 {
        return (Quat::IDENTITY, 0.0);
    }
    (Quat::from_axis_angle(axis.normalize(), clamped), clamped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn soft_clamp_is_c1_continuous_and_bounded() {
        let min = 0.05;
        let max = 1.0;
        let ratio = 0.9;
        // Exact below soft start.
        assert!((soft_clamp_distance(0.5, min, max, ratio) - 0.5).abs() < 1e-6);
        assert!((soft_clamp_distance(0.9, min, max, ratio) - 0.9).abs() < 1e-6);
        // Strictly bounded below max even at extreme over-extension.
        let extreme = soft_clamp_distance(5.0, min, max, ratio);
        assert!(extreme > 0.99 && extreme <= max, "got {extreme}");
        // Derivative at soft_start matches 1.0 (C1 continuity).
        let eps = 1e-4;
        let slope = (soft_clamp_distance(0.9 + eps, min, max, ratio) - 0.9) / eps;
        assert!((slope - 1.0).abs() < 1e-2, "slope={slope}");
        // Respects min bound.
        assert!((soft_clamp_distance(0.01, min, max, ratio) - min).abs() < 1e-6);
    }
}
