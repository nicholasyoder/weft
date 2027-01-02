//! Constrained, pole-guided FABRIK solver for arbitrary multi-bone leg chains
//! (3-bone digitigrade legs, 4+ segment arachnid limbs, etc.).

use engine_assets::skeleton::Skeleton;
use glam::{Mat4, Quat, Vec3};

use crate::ik::{matrix_rotation, rotate_subtree_about, soft_clamp_distance};

/// Optional per-joint angular cone limit for FABRIK.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FabrikJointLimit {
    /// Maximum angular deviation from parent segment direction (radians).
    pub max_cone_angle: Option<f32>,
}

/// Tuning parameters for [`solve_fabrik_chain`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FabrikParams {
    pub iterations: usize,
    pub tolerance: f32,
    pub max_extension: f32,
    pub soft_start: f32,
    /// Strength in `[0, 1]` pulling intermediate joints onto the `(root->target, pole)` plane.
    pub pole_bias: f32,
}

impl Default for FabrikParams {
    fn default() -> Self {
        Self {
            iterations: 8,
            tolerance: 1e-4,
            max_extension: 0.995,
            soft_start: 0.92,
            pole_bias: 0.65,
        }
    }
}

/// Solves an arbitrary chain of joints `chain[0] -> chain[1] -> ... -> foot`
/// (with `chain.len() >= 2`) in model space using deterministic pole-guided
/// FABRIK, then aligns `foot` rigidly to `foot_align * foot_base_rot`.
#[allow(clippy::too_many_arguments)]
pub fn solve_fabrik_chain(
    skeleton: &Skeleton,
    model_matrices: &mut [Mat4],
    chain: &[u16],
    foot: u16,
    limits: &[FabrikJointLimit],
    target_foot: Vec3,
    pole_dir: Vec3,
    foot_base_rot: Quat,
    foot_align: Quat,
    params: FabrikParams,
) {
    if chain.len() < 2 {
        return;
    }
    let n_joints = chain.len() + 1; // chain[0..k] + foot
    let mut nodes: Vec<u16> = Vec::with_capacity(n_joints);
    nodes.extend_from_slice(chain);
    nodes.push(foot);

    let mut pos: Vec<Vec3> = nodes
        .iter()
        .map(|&j| model_matrices[j as usize].w_axis.truncate())
        .collect();
    let mut lengths: Vec<f32> = Vec::with_capacity(nodes.len() - 1);
    let mut total_len = 0.0_f32;
    for w in pos.windows(2) {
        let len = (w[1] - w[0]).length();
        if len <= 1e-5 {
            return;
        }
        lengths.push(len);
        total_len += len;
    }

    let root_pos = pos[0];
    let to_target = target_foot - root_pos;
    let raw_dist = to_target.length();
    if raw_dist <= 1e-5 {
        return;
    }
    let dir_rt = to_target / raw_dist;
    let max_reach = total_len * params.max_extension;
    let min_reach = 0.05 * total_len;
    let eff_dist = soft_clamp_distance(raw_dist, min_reach, max_reach, params.soft_start);
    let eff_target = root_pos + dir_rt * eff_dist;

    // Orthonormal pole plane normal so intermediate joints keep a consistent
    // anatomical bend direction instead of drifting laterally.
    let pole = pole_dir.normalize_or_zero();
    let bend_proj = pole - dir_rt * pole.dot(dir_rt);
    let bend_dir = if bend_proj.length_squared() > 1e-8 {
        Some(bend_proj.normalize())
    } else {
        None
    };
    let plane_normal = bend_dir.map(|b| dir_rt.cross(b).normalize_or_zero());

    // Seed slight bend toward pole if chain starts nearly straight.
    if let Some(b) = bend_dir {
        let max_off = pos[1..n_joints - 1]
            .iter()
            .map(|&p| {
                let v = p - root_pos;
                (v - dir_rt * v.dot(dir_rt)).length()
            })
            .fold(0.0_f32, f32::max);
        if max_off < 1e-3 * total_len {
            for (idx, p) in pos.iter_mut().enumerate().take(n_joints - 1).skip(1) {
                let s = ((idx as f32) / ((n_joints - 1) as f32) * std::f32::consts::PI).sin();
                *p += b * (0.05 * total_len * s);
            }
        }
    }

    let last = n_joints - 1;
    let iters = params.iterations.max(1);
    for _ in 0..iters {
        if (pos[last] - eff_target).length() <= params.tolerance {
            break;
        }
        // Backward reaching pass: pull from foot toward root.
        pos[last] = eff_target;
        for i in (0..last).rev() {
            let dir = (pos[i] - pos[i + 1]).normalize_or(Vec3::Y);
            pos[i] = pos[i + 1] + dir * lengths[i];
        }

        // Forward reaching pass: re-anchor root and enforce cone + pole plane.
        pos[0] = root_pos;
        for i in 0..last {
            let mut dir = (pos[i + 1] - pos[i]).normalize_or(dir_rt);
            // Apply optional per-joint cone limit relative to parent segment.
            if i > 0 {
                if let Some(max_angle) = limits.get(i).and_then(|l| l.max_cone_angle) {
                    let parent_dir = (pos[i] - pos[i - 1]).normalize_or(dir);
                    let angle = parent_dir.angle_between(dir);
                    if angle > max_angle && angle > 1e-5 {
                        let axis = parent_dir.cross(dir);
                        if axis.length_squared() > 1e-10 {
                            dir = Quat::from_axis_angle(axis.normalize(), max_angle) * parent_dir;
                        }
                    }
                }
            }
            let mut next = pos[i] + dir * lengths[i];
            // Gently project intermediate joints onto the pole plane and keep
            // them on the pole side of the root->target axis.
            if i + 1 < last && params.pole_bias > 0.0 {
                if let (Some(pn), Some(bd)) = (plane_normal, bend_dir) {
                    if pn.length_squared() > 0.5 {
                        let rel = next - root_pos;
                        let out_of_plane = pn * rel.dot(pn);
                        let pulled = next - out_of_plane * params.pole_bias;
                        // Reflect gently if joint drifted behind the pole axis.
                        let pulled_rel = pulled - root_pos;
                        let pole_proj = pulled_rel.dot(bd);
                        let biased = if pole_proj < 0.0 {
                            pulled - bd * (pole_proj * 2.0 * params.pole_bias)
                        } else {
                            pulled
                        };
                        let fixed_dir = (biased - pos[i]).normalize_or(dir);
                        next = pos[i] + fixed_dir * lengths[i];
                    }
                }
            }
            pos[i + 1] = next;
        }
    }

    // Reconstruct model-space rotations root-down by rotating each bone subtree.
    for i in 0..last {
        let j_cur = nodes[i];
        let j_next = nodes[i + 1];
        let p_cur = model_matrices[j_cur as usize].w_axis.truncate();
        let p_next_cur = model_matrices[j_next as usize].w_axis.truncate();
        let cur_dir = (p_next_cur - p_cur).normalize_or_zero();
        let want_dir = (pos[i + 1] - pos[i]).normalize_or_zero();
        if cur_dir.length_squared() > 1e-8 && want_dir.length_squared() > 1e-8 {
            let delta = Quat::from_rotation_arc(cur_dir, want_dir);
            rotate_subtree_about(skeleton, model_matrices, j_cur, p_cur, delta);
        }
    }

    // Align foot orientation rigidly.
    let f = foot as usize;
    let p_foot = model_matrices[f].w_axis.truncate();
    let r_cur = matrix_rotation(model_matrices[f]);
    let r_want = (foot_align * foot_base_rot).normalize();
    let d_foot = (r_want * r_cur.inverse()).normalize();
    rotate_subtree_about(skeleton, model_matrices, foot, p_foot, d_foot);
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
    fn three_bone_digitigrade_leg_reaches_target_and_preserves_lengths() {
        let j = |parent, t| Joint {
            name: None,
            parent,
            inverse_bind_matrix: Mat4::IDENTITY.to_cols_array_2d(),
            local_rest_transform: trs(t),
        };
        // 3-segment digitigrade leg: femur -> tibia -> metatarsus -> paw.
        let skel = Skeleton {
            joints: vec![
                j(None, [0.0, 0.0, 0.0]),        // 0: root
                j(Some(0), [0.0, 0.90, 0.0]),    // 1: femur
                j(Some(1), [0.0, -0.32, -0.10]), // 2: tibia
                j(Some(2), [0.0, -0.33, 0.14]),  // 3: metatarsus
                j(Some(3), [0.0, -0.25, -0.04]), // 4: paw at (0, 0, 0)
            ],
        };
        let rest = sampling::rest_model_poses(&skel);
        let l1 = (rest[2].w_axis.truncate() - rest[1].w_axis.truncate()).length();
        let l2 = (rest[3].w_axis.truncate() - rest[2].w_axis.truncate()).length();
        let l3 = (rest[4].w_axis.truncate() - rest[3].w_axis.truncate()).length();

        let mut posed = rest;
        let target = Vec3::new(0.05, 0.18, -0.15);
        solve_fabrik_chain(
            &skel,
            &mut posed,
            &[1, 2, 3],
            4,
            &[],
            target,
            Vec3::Z,
            Quat::IDENTITY,
            Quat::IDENTITY,
            FabrikParams {
                iterations: 12,
                soft_start: 1.0,
                ..FabrikParams::default()
            },
        );
        let p1 = posed[1].w_axis.truncate();
        let p2 = posed[2].w_axis.truncate();
        let p3 = posed[3].w_axis.truncate();
        let p4 = posed[4].w_axis.truncate();
        assert!(
            (p4 - target).length() < 2e-3,
            "paw missed: {p4} vs {target}"
        );
        assert!(((p2 - p1).length() - l1).abs() < 1e-4);
        assert!(((p3 - p2).length() - l2).abs() < 1e-4);
        assert!(((p4 - p3).length() - l3).abs() < 1e-4);
    }
}
