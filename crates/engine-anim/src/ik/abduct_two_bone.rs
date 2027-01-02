//! Closed-form 1-DOF hip abduction/yaw + analytical 2-bone leg IK solver.
//!
//! Models robotic legs with a dedicated hip actuator mounted on the chassis
//! (`hip -> upper -> lower -> foot`):
//! - Spot-style quadrupeds (`hip_axis = [0, 0, 1]` roll abduction, with or
//!   without a lateral `hip -> upper` offset `o_lat`),
//! - Hexapods / arachnids (`hip_axis = [0, 1, 0]` coxa yaw).
//!
//! Step 1 solves the exact closed-form actuator angle `theta_hip` so the
//! rotated leg swing plane passes through `target_foot` (accounting for
//! `o_lat` via tangent-circle geometry) and clamps `theta_hip` to
//! `[hip_min, hip_max]`. Step 2 solves the planar 2-bone chain
//! `upper -> lower -> foot` in that rotated plane.

use engine_assets::skeleton::Skeleton;
use glam::{Mat4, Quat, Vec3};

use crate::ik::{matrix_rotation, rotate_subtree_about, solve_two_bone_chain, TwoBoneParams};

/// Parameters for [`solve_abduct_two_bone`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AbductTwoBoneParams {
    /// Actuator hinge axis in the `hip` joint's local rest frame (unit vector).
    /// E.g. `Vec3::Z` (roll abduction for quadrupeds) or `Vec3::Y` (coxa yaw
    /// for hexapods/arachnids).
    pub hip_axis_local: Vec3,
    /// Minimum actuator rotation angle in radians (negative).
    pub hip_min: f32,
    /// Maximum actuator rotation angle in radians (positive).
    pub hip_max: f32,
    /// Parameters for the downstream 2-bone `upper -> lower -> foot` chain.
    pub two_bone: TwoBoneParams,
}

impl Default for AbductTwoBoneParams {
    fn default() -> Self {
        Self {
            hip_axis_local: Vec3::Z,
            hip_min: -0.75,
            hip_max: 0.75,
            two_bone: TwoBoneParams::default(),
        }
    }
}

/// Solves a 4-joint robotics leg (`hip -> upper -> lower -> foot`) in model
/// space. `rest_model` provides the neutral reference geometry (for measuring
/// the rest hip-to-upper lateral offset and neutral leg plane).
///
/// `pole_model` is the preferred knee bend direction in model space at the
/// hip's neutral (0-angle) pose; it is automatically rotated by the solved hip
/// abduction/yaw angle before invoking the 2-bone solver.
#[allow(clippy::too_many_arguments)]
pub fn solve_abduct_two_bone(
    skeleton: &Skeleton,
    model_matrices: &mut [Mat4],
    rest_model: &[Mat4],
    hip: u16,
    upper: u16,
    lower: u16,
    foot: u16,
    target_foot: Vec3,
    pole_model: Vec3,
    foot_base_rot: Quat,
    foot_align: Quat,
    params: AbductTwoBoneParams,
) {
    let h = hip as usize;
    let u = upper as usize;
    let f = foot as usize;

    let Some(u_loc) = params.hip_axis_local.try_normalize() else {
        solve_two_bone_chain(
            skeleton,
            model_matrices,
            upper,
            lower,
            foot,
            target_foot,
            pole_model,
            foot_base_rot,
            foot_align,
            params.two_bone,
        );
        return;
    };

    // Build the hip's neutral (zero-angle) model-space frame from its current
    // parent matrix and its rest local transform, so suspension pitch/roll on
    // chassis is respected while `theta_hip = 0` always means the rest stance.
    let hip_local_rest = {
        let t = &skeleton.joints[h].local_rest_transform;
        Mat4::from_scale_rotation_translation(
            Vec3::from(t.scale),
            Quat::from_array(t.rotation).normalize(),
            Vec3::from(t.translation),
        )
    };
    let m_hip_neutral = match skeleton.joints[h].parent {
        Some(parent) => model_matrices[parent as usize] * hip_local_rest,
        None => hip_local_rest,
    };

    // Reset hip subtree to its neutral pose relative to its current parent so
    // the closed-form angle is computed cleanly from theta = 0.
    let m_hip_cur = model_matrices[h];
    let p_hip = m_hip_neutral.w_axis.truncate();
    let r_hip_neutral = matrix_rotation(m_hip_neutral);
    let r_hip_cur = matrix_rotation(m_hip_cur);
    let d_reset = (r_hip_neutral * r_hip_cur.inverse()).normalize();
    rotate_subtree_about(skeleton, model_matrices, hip, p_hip, d_reset);

    // Measure rest-pose hip-local geometry: offset `o` from hip to upper,
    // and rest vector `r0` from upper to foot.
    let m_rest_hip_inv = rest_model[h].inverse();
    let o_loc = m_rest_hip_inv.transform_point3(rest_model[u].w_axis.truncate());
    let f0_loc = m_rest_hip_inv.transform_point3(rest_model[f].w_axis.truncate());
    let r0_loc = f0_loc - o_loc;

    // Construct orthonormal basis (e1, e2, u_loc) in hip-local space where at
    // theta = 0 the leg swing plane contains (e1, u_loc) and sits at lateral
    // offset `o_lat = o_loc . e2` along e2.
    let r0_perp = r0_loc - u_loc * r0_loc.dot(u_loc);
    let e1 = if r0_perp.length_squared() > 1e-8 {
        r0_perp.normalize()
    } else {
        let pole_loc = r_hip_neutral.inverse() * pole_model;
        let p_perp = pole_loc - u_loc * pole_loc.dot(u_loc);
        if p_perp.length_squared() > 1e-8 {
            p_perp.normalize()
        } else {
            u_loc.any_orthonormal_vector()
        }
    };
    let e2 = u_loc.cross(e1).normalize();
    let o_lat = o_loc.dot(e2);

    // Transform target into hip-neutral local space and project orthogonal to u_loc.
    let m_hip_neutral_inv = m_hip_neutral.inverse();
    let w_loc = m_hip_neutral_inv.transform_point3(target_foot);
    let a = w_loc.dot(e1);
    let b = w_loc.dot(e2);
    let r_perp = a.hypot(b);

    let theta = if r_perp > 1e-5 {
        let alpha = b.atan2(a);
        let sin_offset = (o_lat / r_perp).clamp(-1.0, 1.0);
        let raw = alpha - sin_offset.asin();
        // Wrap to [-pi, pi] before clamping to actuator limits.
        let wrapped =
            (raw + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
        wrapped.clamp(params.hip_min, params.hip_max)
    } else {
        0.0
    };

    // Apply solved hip abduction/yaw rotation about the world-space hinge axis.
    let u_model = (r_hip_neutral * u_loc).normalize();
    let q_hip_delta = Quat::from_axis_angle(u_model, theta);
    rotate_subtree_about(skeleton, model_matrices, hip, p_hip, q_hip_delta);

    // Rotate the pole vector with the hip so the 2-bone solver bends cleanly in
    // the abducted/yawed plane.
    let pole_rotated = (q_hip_delta * pole_model).normalize_or_zero();
    solve_two_bone_chain(
        skeleton,
        model_matrices,
        upper,
        lower,
        foot,
        target_foot,
        pole_rotated,
        foot_base_rot,
        foot_align,
        params.two_bone,
    );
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

    /// Spot-style front-left leg with lateral abduction offset (-0.07 m in X)
    /// and backward-bending knee (+Z when facing -Z).
    fn spot_leg_skeleton() -> Skeleton {
        let j = |parent, t| Joint {
            name: None,
            parent,
            inverse_bind_matrix: Mat4::IDENTITY.to_cols_array_2d(),
            local_rest_transform: trs(t),
        };
        Skeleton {
            joints: vec![
                j(None, [0.0, 0.0, 0.0]),        // 0: root
                j(Some(0), [0.0, 0.55, 0.0]),    // 1: chassis
                j(Some(1), [-0.15, 0.0, -0.35]), // 2: hip_fl (roll about Z)
                j(Some(2), [-0.07, 0.0, 0.0]),   // 3: upper_fl (lateral offset)
                j(Some(3), [0.0, -0.27, 0.10]),  // 4: lower_fl (backward elbow +Z)
                j(Some(4), [0.0, -0.28, -0.10]), // 5: foot_fl at (-0.22, 0.0, -0.35)
            ],
        }
    }

    #[test]
    fn spot_leg_with_lateral_offset_hits_neutral_and_abducted_targets() {
        let skel = spot_leg_skeleton();
        let rest = sampling::rest_model_poses(&skel);
        let l1 = (rest[4].w_axis.truncate() - rest[3].w_axis.truncate()).length();
        let l2 = (rest[5].w_axis.truncate() - rest[4].w_axis.truncate()).length();
        let params = AbductTwoBoneParams {
            hip_axis_local: Vec3::Z,
            hip_min: -0.7,
            hip_max: 0.7,
            two_bone: TwoBoneParams {
                soft_start: 1.0,
                ..TwoBoneParams::default()
            },
        };

        // 1. Neutral rest target: zero abduction, exact foot position.
        let mut neutral = rest.clone();
        let rest_foot = rest[5].w_axis.truncate();
        solve_abduct_two_bone(
            &skel,
            &mut neutral,
            &rest,
            2,
            3,
            4,
            5,
            rest_foot,
            Vec3::Z,
            Quat::IDENTITY,
            Quat::IDENTITY,
            params,
        );
        assert!(
            (neutral[5].w_axis.truncate() - rest_foot).length() < 1e-4,
            "neutral miss: {:?}",
            neutral[5].w_axis.truncate()
        );

        // 2. Stepped outward (-X) and forward (-Z) and up (+Y): exact reach + bone lengths.
        let mut stepped = rest.clone();
        let target = rest_foot + Vec3::new(-0.14, 0.08, -0.12);
        solve_abduct_two_bone(
            &skel,
            &mut stepped,
            &rest,
            2,
            3,
            4,
            5,
            target,
            Vec3::Z,
            Quat::IDENTITY,
            Quat::IDENTITY,
            params,
        );
        let p_u = stepped[3].w_axis.truncate();
        let p_l = stepped[4].w_axis.truncate();
        let p_f = stepped[5].w_axis.truncate();
        assert!(
            (p_f - target).length() < 1e-3,
            "stepped miss: {p_f} vs {target}"
        );
        assert!(((p_l - p_u).length() - l1).abs() < 1e-4);
        assert!(((p_f - p_l).length() - l2).abs() < 1e-4);
        // Elbow stays behind the leg (+Z).
        assert!(p_l.z > p_u.z, "elbow flipped forward: p_l={p_l} p_u={p_u}");
    }

    #[test]
    fn hexapod_coxa_yaw_rotates_radially_toward_target() {
        let j = |parent, t| Joint {
            name: None,
            parent,
            inverse_bind_matrix: Mat4::IDENTITY.to_cols_array_2d(),
            local_rest_transform: trs(t),
        };
        // Right-middle hexapod leg splayed along +X, coxa yaw about +Y, knee arching upward (+Y).
        let skel = Skeleton {
            joints: vec![
                j(None, [0.0, 0.0, 0.0]),       // 0: root
                j(Some(0), [0.0, 0.35, 0.0]),   // 1: chassis
                j(Some(1), [0.20, 0.0, 0.0]),   // 2: coxa (hip yaw about Y)
                j(Some(2), [0.06, 0.0, 0.0]),   // 3: femur
                j(Some(3), [0.22, 0.14, 0.0]),  // 4: tibia (high knee arch)
                j(Some(4), [0.16, -0.49, 0.0]), // 5: tarsus/foot at (0.64, 0.0, 0.0)
            ],
        };
        let rest = sampling::rest_model_poses(&skel);
        let mut posed = rest.clone();
        let target = Vec3::new(0.58, 0.05, -0.22);
        let params = AbductTwoBoneParams {
            hip_axis_local: Vec3::Y,
            hip_min: -1.0,
            hip_max: 1.0,
            two_bone: TwoBoneParams {
                soft_start: 1.0,
                ..TwoBoneParams::default()
            },
        };
        solve_abduct_two_bone(
            &skel,
            &mut posed,
            &rest,
            2,
            3,
            4,
            5,
            target,
            Vec3::Y,
            Quat::IDENTITY,
            Quat::IDENTITY,
            params,
        );
        let p_f = posed[5].w_axis.truncate();
        let p_k = posed[4].w_axis.truncate();
        assert!(
            (p_f - target).length() < 1e-3,
            "hexapod miss: {p_f} vs {target}"
        );
        assert!(
            p_k.y > posed[3].w_axis.y,
            "hexapod knee failed to arch upward: {p_k}"
        );
    }
}
