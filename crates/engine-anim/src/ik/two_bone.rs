//! Analytical 2-bone IK solver with explicit pole-vector control, soft
//! anti-hyperextension reach clamping, and knee angle limits.

use engine_assets::skeleton::Skeleton;
use glam::{Mat4, Quat, Vec3};

use crate::ik::{matrix_rotation, rotate_subtree_about, soft_clamp_distance};

/// Tuning parameters for [`solve_two_bone_chain`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TwoBoneParams {
    /// Maximum geometric reach as a fraction of `L1 + L2` (default `0.995`).
    pub max_extension: f32,
    /// Fraction of `max_extension` where smooth `tanh` reach compression begins
    /// (default `0.92`; set to `1.0` for hard clamping).
    pub soft_start: f32,
    /// Minimum interior knee angle in radians (prevents full fold self-collision).
    /// `0.15` rad (~8.6 deg) by default.
    pub min_knee_angle: f32,
    /// Maximum interior knee angle in radians (prevents straight-leg lock).
    /// `PI - 0.05` (~177 deg) by default.
    pub max_knee_angle: f32,
}

impl Default for TwoBoneParams {
    fn default() -> Self {
        Self {
            max_extension: 0.995,
            soft_start: 0.92,
            min_knee_angle: 0.15,
            max_knee_angle: std::f32::consts::PI - 0.05,
        }
    }
}

/// Analytically solves a 2-bone leg chain (`upper -> lower -> foot`) in model
/// space so `foot` reaches `target_foot` in the plane spanned by
/// `(target_foot - P_upper)` and `pole_dir` (model space), then applies
/// `foot_align` to `foot` (and its descendants) relative to `foot_base_rot`.
///
/// Unlike clip-only IK, this enforces a twist-consistent bend plane (so femur
/// roll never drifts across frames) and smooth soft reach clamping.
#[allow(clippy::too_many_arguments)]
pub fn solve_two_bone_chain(
    skeleton: &Skeleton,
    model_matrices: &mut [Mat4],
    upper: u16,
    lower: u16,
    foot: u16,
    target_foot: Vec3,
    pole_dir: Vec3,
    foot_base_rot: Quat,
    foot_align: Quat,
    params: TwoBoneParams,
) {
    let u = upper as usize;
    let l = lower as usize;
    let f = foot as usize;

    let p_u = model_matrices[u].w_axis.truncate();
    let p_l = model_matrices[l].w_axis.truncate();
    let p_f = model_matrices[f].w_axis.truncate();

    let a = (p_l - p_u).length();
    let b = (p_f - p_l).length();
    if a <= 1e-5 || b <= 1e-5 {
        return;
    }

    let v_ut = target_foot - p_u;
    let c_raw = v_ut.length();
    if c_raw <= 1e-5 {
        return;
    }
    let dir_ut = v_ut / c_raw;

    // Distance bounds from both bone lengths and interior knee angle limits.
    let cos_min = params
        .min_knee_angle
        .clamp(0.01, std::f32::consts::PI - 0.02)
        .cos();
    let cos_max = params
        .max_knee_angle
        .clamp(params.min_knee_angle + 0.01, std::f32::consts::PI - 0.01)
        .cos();
    let min_from_angle = (a * a + b * b - 2.0 * a * b * cos_min).max(0.0).sqrt();
    let max_from_angle = (a * a + b * b - 2.0 * a * b * cos_max).max(0.0).sqrt();

    let min_c = ((a - b).abs() + 1e-3 * (a + b)).max(min_from_angle);
    let max_c = ((a + b) * params.max_extension).min(max_from_angle);
    if min_c >= max_c {
        return;
    }
    let c = soft_clamp_distance(c_raw, min_c, max_c, params.soft_start);

    // Project pole direction orthogonal to upper->target line.
    let pole = pole_dir.normalize_or_zero();
    let bend_proj = pole - dir_ut * pole.dot(dir_ut);
    let bend_dir = if bend_proj.length_squared() > 1e-8 {
        bend_proj.normalize()
    } else {
        // Fallback: use current bend if non-degenerate, else orthonormal vector.
        let v_ul = p_l - p_u;
        let v_uf_dir = (p_f - p_u).normalize_or_zero();
        let cur_bend = v_ul - v_uf_dir * v_ul.dot(v_uf_dir);
        let cur_proj = cur_bend - dir_ut * cur_bend.dot(dir_ut);
        if cur_proj.length_squared() > 1e-8 {
            cur_proj.normalize()
        } else {
            dir_ut.any_orthonormal_vector()
        }
    };

    // Law of cosines in the (dir_ut, bend_dir) plane.
    let x = (a * a + c * c - b * b) / (2.0 * c);
    let y = (a * a - x * x).max(0.0).sqrt();
    let p_l_new = p_u + dir_ut * x + bend_dir * y;
    let p_f_new = p_u + dir_ut * c;

    // 1. Rotate upper subtree so lower lands on p_l_new.
    let cur_u_dir = (p_l - p_u) / a;
    let new_u_dir = (p_l_new - p_u) / a;
    let d_swing = Quat::from_rotation_arc(cur_u_dir, new_u_dir);
    rotate_subtree_about(skeleton, model_matrices, upper, p_u, d_swing);

    // 1b. Align upper's bend-plane normal with the desired (dir_ut x bend_dir)
    //     so femur twist never drifts out of the target plane.
    let p_f_after_swing = model_matrices[f].w_axis.truncate();
    let p_l_after_swing = model_matrices[l].w_axis.truncate();
    let cur_lower_dir = (p_f_after_swing - p_l_after_swing).normalize_or_zero();
    let cur_plane_n = new_u_dir.cross(cur_lower_dir);
    let want_lower_dir = (p_f_new - p_l_new).normalize_or_zero();
    let want_plane_n = new_u_dir.cross(want_lower_dir);
    if cur_plane_n.length_squared() > 1e-8 && want_plane_n.length_squared() > 1e-8 {
        let cur_n = cur_plane_n.normalize();
        let want_n = want_plane_n.normalize();
        let sin_twist = cur_n.cross(want_n).dot(new_u_dir);
        let cos_twist = cur_n.dot(want_n).clamp(-1.0, 1.0);
        let twist_angle = sin_twist.atan2(cos_twist);
        if twist_angle.abs() > 1e-5 {
            let d_twist = Quat::from_axis_angle(new_u_dir, twist_angle);
            rotate_subtree_about(skeleton, model_matrices, upper, p_u, d_twist);
        }
    }

    // 2. Rotate lower subtree so foot lands on p_f_new.
    let p_f_mid = model_matrices[f].w_axis.truncate();
    let d_lower = Quat::from_rotation_arc(
        (p_f_mid - p_l_new).normalize_or_zero(),
        (p_f_new - p_l_new).normalize_or_zero(),
    );
    rotate_subtree_about(skeleton, model_matrices, lower, p_l_new, d_lower);

    // 3. Orient foot rigidly to foot_align * foot_base_rot.
    let r_foot_cur = matrix_rotation(model_matrices[f]);
    let r_foot_want = (foot_align * foot_base_rot).normalize();
    let d_foot = (r_foot_want * r_foot_cur.inverse()).normalize();
    rotate_subtree_about(skeleton, model_matrices, foot, p_f_new, d_foot);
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

    fn leg_skeleton(knee_z: f32) -> Skeleton {
        let j = |parent, t| Joint {
            name: None,
            parent,
            inverse_bind_matrix: Mat4::IDENTITY.to_cols_array_2d(),
            local_rest_transform: trs(t),
        };
        Skeleton {
            joints: vec![
                j(None, [0.0, 0.0, 0.0]),
                j(Some(0), [0.0, 0.8, 0.0]),      // 1: upper
                j(Some(1), [0.0, -0.4, knee_z]),  // 2: lower
                j(Some(2), [0.0, -0.4, -knee_z]), // 3: foot
                j(Some(3), [0.0, -0.05, -0.10]),  // 4: toe
            ],
        }
    }

    #[test]
    fn explicit_pole_controls_backward_and_forward_knee_bend() {
        let skel = leg_skeleton(-0.05);
        let rest = sampling::rest_model_poses(&skel);
        let target = Vec3::new(0.0, 0.15, -0.10);

        // Spot-style backward bend (+Z when facing -Z).
        let mut back = rest.clone();
        solve_two_bone_chain(
            &skel,
            &mut back,
            1,
            2,
            3,
            target,
            Vec3::Z,
            Quat::IDENTITY,
            Quat::IDENTITY,
            TwoBoneParams::default(),
        );
        assert!((back[3].w_axis.truncate() - target).length() < 1e-4);
        assert!(
            back[2].w_axis.z > 0.10,
            "expected +Z bend, got {:?}",
            back[2].w_axis
        );

        // Forward bend (-Z when facing -Z).
        let mut fwd = rest;
        solve_two_bone_chain(
            &skel,
            &mut fwd,
            1,
            2,
            3,
            target,
            Vec3::NEG_Z,
            Quat::IDENTITY,
            Quat::IDENTITY,
            TwoBoneParams::default(),
        );
        assert!((fwd[3].w_axis.truncate() - target).length() < 1e-4);
        assert!(
            fwd[2].w_axis.z < -0.15,
            "expected -Z bend, got {:?}",
            fwd[2].w_axis
        );
    }

    #[test]
    fn soft_reach_clamp_prevents_full_extension_snap() {
        let skel = leg_skeleton(0.05);
        let rest = sampling::rest_model_poses(&skel);
        let l1 = (rest[2].w_axis.truncate() - rest[1].w_axis.truncate()).length();
        let l2 = (rest[3].w_axis.truncate() - rest[2].w_axis.truncate()).length();
        let p_u = rest[1].w_axis.truncate();

        let mut posed = rest;
        let far_target = p_u + Vec3::new(0.0, -(l1 + l2 + 0.5), 0.0);
        solve_two_bone_chain(
            &skel,
            &mut posed,
            1,
            2,
            3,
            far_target,
            Vec3::Z,
            Quat::IDENTITY,
            Quat::IDENTITY,
            TwoBoneParams::default(),
        );
        let reached = (posed[3].w_axis.truncate() - p_u).length();
        assert!(
            reached < (l1 + l2) * 0.996 && reached > (l1 + l2) * 0.95,
            "reached={reached}"
        );
        assert!(((posed[2].w_axis.truncate() - p_u).length() - l1).abs() < 1e-4);
        assert!(
            ((posed[3].w_axis.truncate() - posed[2].w_axis.truncate()).length() - l2).abs() < 1e-4
        );
    }
}
