//! Core deterministic tick solver for [`LeggedLocomotion`], shared across both
//! `RigBackend::Skinned` and `RigBackend::ArticulatedNodes`.

use std::collections::HashMap;
use std::f32::consts::{PI, TAU};

use engine_assets::skeleton::{Joint, Skeleton, Trs};
use engine_core::scheduler::SystemError;
use engine_core::{entity_label, ChildOf, Resources, Transform};
use engine_physics::{surface_of, CastShape, PhysicsState, QueryFilter};
use glam::{Mat4, Quat, Vec2, Vec3};

use crate::ik::{
    clamped_slope_rotation, matrix_rotation, rotate_subtree_about, scale_subtree_about,
    solve_abduct_two_bone, solve_fabrik_chain, solve_two_bone_chain, translate_subtree,
    AbductTwoBoneParams, FabrikJointLimit, FabrikParams, JointRef, TwoBoneParams,
};
use crate::locomotion::command::LocomotionCommand;
use crate::locomotion::events::{FootEvent, FootEventKind, LocomotionEvents};
use crate::locomotion::gait::{circular_phase_delta, select_gait};
use crate::locomotion::rig::{
    DisabledLegMode, LegRuntime, LegState, LeggedLocomotion, ResolvedChain, ResolvedRig,
    StabilityStatus,
};
use crate::locomotion::suspension::{
    compute_limp_sag, fit_support_plane_tilt, impulse_to_suspension_vel,
};
use crate::sampling;

/// Per-leg geometry extracted from the skeleton's rest pose.
struct LegGeometry {
    /// Neutral foot position in model XZ (relative to entity origin).
    home_xz: Vec2,
    /// Vertical distance from ground (`y = 0`) to foot joint in rest pose.
    sole_offset: f32,
    /// Total segment length from upper/root to foot (model metres).
    reach: f32,
    /// Default knee/elbow bend pole direction in model space (unit).
    pole_model: Vec3,
    /// Rest-pose model rotation of the foot joint.
    foot_rest_rot: Quat,
    /// Rest-pose model position of the leg's upper/hip pivot relative to chassis.
    hip_from_chassis: Vec3,
}

/// Extracted rest geometry for an entire rig.
struct RigGeometry {
    chassis_rest_pos: Vec3,
    stance_radius: f32,
    legs: Vec<LegGeometry>,
}

/// Probed ground hit beneath one candidate XZ point.
#[derive(Clone, Copy)]
struct GroundSample {
    entity: Option<hecs::Entity>,
    point: Vec3,
    normal: Vec3,
    rel_y: f32,
}

/// Cached rest offsets for an `ArticulatedNodes` (`ChildOf`) rig so resetting
/// to rest pose before solving each tick is deterministic across frames.
#[derive(Default)]
pub(crate) struct ArticulatedRigCache {
    rest_offsets: HashMap<u64, HashMap<u64, Transform>>,
}

/// Minimum-jerk quintic smoothstep on `[0, 1]` (zero velocity and acceleration
/// at both endpoints).
fn quintic(u: f32) -> f32 {
    let t = u.clamp(0.0, 1.0);
    t * t * t * (10.0 + t * (-15.0 + 6.0 * t))
}

/// Extracts yaw angle about +Y from a rotation quaternion (radians, CCW from +Z/-Z).
fn yaw_of(q: Quat) -> f32 {
    let fwd = q * Vec3::NEG_Z;
    (-fwd.x).atan2(-fwd.z)
}

/// Signed shortest angle difference `to - from` in `[-pi, pi]`.
fn wrap_angle(delta: f32) -> f32 {
    (delta + PI).rem_euclid(TAU) - PI
}

/// Exponential low-pass filter factor for time constant `tau`.
fn alpha(dt: f32, tau: f32) -> f32 {
    if tau <= 1e-5 {
        1.0
    } else {
        1.0 - (-dt / tau).exp()
    }
}

/// Extracts per-leg rest geometry from `rest_model`.
fn extract_geometry(
    loco: &LeggedLocomotion,
    rig: &ResolvedRig,
    rest_model: &[Mat4],
) -> Result<RigGeometry, String> {
    let chassis_rest_pos = rest_model[rig.chassis as usize].w_axis.truncate();
    let mut legs = Vec::with_capacity(rig.legs.len());
    let mut radius_sum = 0.0_f32;

    for (i, (def, chain)) in loco.legs.iter().zip(&rig.legs).enumerate() {
        let foot_idx = chain.foot() as usize;
        let p_foot = rest_model[foot_idx].w_axis.truncate();
        let home_xz = def
            .home_offset
            .unwrap_or_else(|| Vec2::new(p_foot.x, p_foot.z));
        let sole_offset = def.sole_offset.unwrap_or_else(|| p_foot.y.max(0.0));
        let foot_rest_rot = matrix_rotation(rest_model[foot_idx]);
        let p_root = rest_model[chain.root() as usize].w_axis.truncate();
        let hip_from_chassis = p_root - chassis_rest_pos;

        let (reach, rest_pole) = match chain {
            ResolvedChain::TwoBone {
                upper, lower, foot, ..
            }
            | ResolvedChain::AbductTwoBone {
                upper, lower, foot, ..
            } => {
                let p_u = rest_model[*upper as usize].w_axis.truncate();
                let p_l = rest_model[*lower as usize].w_axis.truncate();
                let p_f = rest_model[*foot as usize].w_axis.truncate();
                let l1 = (p_l - p_u).length();
                let l2 = (p_f - p_l).length();
                if l1 <= 1e-4 || l2 <= 1e-4 {
                    return Err(format!(
                        "leg '{}' has a degenerate bone segment (L1={l1:.5}, L2={l2:.5})",
                        def.id
                    ));
                }
                let v_ul = p_l - p_u;
                let v_uf_dir = (p_f - p_u).normalize_or_zero();
                let bend = v_ul - v_uf_dir * v_ul.dot(v_uf_dir);
                let pole = (bend.length() > 1e-3 * l1).then(|| bend.normalize());
                (l1 + l2, pole)
            }
            ResolvedChain::MultiBone { joints, foot, .. } => {
                let mut total = 0.0_f32;
                let mut pts = Vec::with_capacity(joints.len() + 1);
                for &j in joints {
                    pts.push(rest_model[j as usize].w_axis.truncate());
                }
                pts.push(rest_model[*foot as usize].w_axis.truncate());
                for w in pts.windows(2) {
                    let seg = (w[1] - w[0]).length();
                    if seg <= 1e-4 {
                        return Err(format!(
                            "leg '{}' has a degenerate MultiBone segment ({seg:.5})",
                            def.id
                        ));
                    }
                    total += seg;
                }
                let p_start = pts[0];
                let p_end = *pts.last().unwrap();
                let line = (p_end - p_start).normalize_or_zero();
                let mut best_bend = Vec3::ZERO;
                for &p in &pts[1..pts.len() - 1] {
                    let v = p - p_start;
                    let b = v - line * v.dot(line);
                    if b.length_squared() > best_bend.length_squared() {
                        best_bend = b;
                    }
                }
                let pole = (best_bend.length() > 1e-3 * total).then(|| best_bend.normalize());
                (total, pole)
            }
        };

        let pole_model = match (def.pole, rest_pole) {
            (Some(p), _) => p.normalize(),
            (None, Some(p)) => p,
            (None, None) => {
                return Err(format!(
                    "legs[{i}] ('{}') is straight in rest pose and has no explicit `pole` vector",
                    def.id
                ));
            }
        };

        radius_sum += home_xz.length();
        legs.push(LegGeometry {
            home_xz,
            sole_offset,
            reach,
            pole_model,
            foot_rest_rot,
            hip_from_chassis,
        });
    }

    let stance_radius = (radius_sum / legs.len().max(1) as f32).max(0.25);
    Ok(RigGeometry {
        chassis_rest_pos,
        stance_radius,
        legs,
    })
}

/// Resolves optional `body` exclusion name to a physics entity.
fn resolve_exclude_body(
    world: &hecs::World,
    physics: &PhysicsState,
    entity: hecs::Entity,
    body_name: Option<&str>,
) -> Result<Option<hecs::Entity>, SystemError> {
    let Some(name) = body_name else {
        return Ok(physics.has_body(entity).then_some(entity));
    };
    let mut found = None;
    let mut count = 0usize;
    for e in world.iter() {
        let id = e.entity();
        if entity_label(world, id) == name {
            found = Some(id);
            count += 1;
        }
    }
    let label = || entity_label(world, entity);
    let target = match (found, count) {
        (Some(id), 1) => id,
        (_, 0) => {
            let label = label();
            return Err(SystemError::new(
                "LOCOMOTION_UNKNOWN_BODY",
                format!(
                    "entity {label}'s LeggedLocomotion names body '{name}', but no entity has that name"
                ),
            )
            .with_entity(label));
        }
        _ => {
            let label = label();
            return Err(SystemError::new(
                "LOCOMOTION_UNKNOWN_BODY",
                format!(
                    "entity {label}'s LeggedLocomotion names body '{name}', but more than one entity has that name"
                ),
            )
            .with_entity(label));
        }
    };
    if !physics.has_body(target) {
        let label = label();
        return Err(SystemError::new(
            "LOCOMOTION_UNKNOWN_BODY",
            format!(
                "entity {label}'s LeggedLocomotion names body '{name}', but that entity has no physics body"
            ),
        )
        .with_entity(label));
    }
    Ok(Some(target))
}

/// Casts a filtered sphere downward at world `(x, z)` to find walkable ground.
#[allow(clippy::too_many_arguments)]
fn probe_ground(
    world: &hecs::World,
    physics: Option<&PhysicsState>,
    entity: hecs::Entity,
    origin_y: f32,
    scale_y: f32,
    x: f32,
    z: f32,
    loco: &LeggedLocomotion,
    exclude: &[hecs::Entity],
) -> Result<Option<GroundSample>, SystemError> {
    let Some(physics) = physics else {
        return Ok(Some(GroundSample {
            entity: None,
            point: Vec3::new(x, origin_y, z),
            normal: Vec3::Y,
            rel_y: 0.0,
        }));
    };

    let probe_up_w = loco.grounding.probe_up * scale_y;
    let max_drop_w = loco.grounding.max_drop * scale_y;
    let max_lift_w = loco.grounding.max_lift * scale_y;
    let radius_w = (loco.grounding.probe_radius * scale_y).max(1e-3);
    let max_dist = probe_up_w + max_drop_w + 0.35 * scale_y;
    let min_normal_y = loco.grounding.max_walkable_slope.cos().max(0.1);

    let filter = QueryFilter::new().mask(loco.ground_mask).exclude(exclude);

    let start = Vec3::new(x, origin_y + probe_up_w, z);
    let hit = physics
        .cast_shape_filtered(
            CastShape::Sphere { radius: radius_w },
            start,
            Quat::IDENTITY,
            Vec3::NEG_Y,
            max_dist,
            &filter,
        )
        .map_err(|e| SystemError::from(e.named(world, entity)))?;

    let Some(hit) = hit else {
        return Ok(None);
    };
    if hit.distance <= 1e-4 || hit.normal.y < min_normal_y {
        return Ok(None);
    }
    let n = hit.normal.normalize();
    let y = hit.point.y - ((x - hit.point.x) * n.x + (z - hit.point.z) * n.z) / n.y;
    let rel_y = y - origin_y;
    if rel_y < -max_drop_w - 0.25 * scale_y || rel_y > max_lift_w + 0.25 * scale_y {
        return Ok(None);
    }
    let clamped_y = origin_y + rel_y.clamp(-max_drop_w, max_lift_w);
    Ok(Some(GroundSample {
        entity: Some(hit.entity),
        point: Vec3::new(x, clamped_y, z),
        normal: n,
        rel_y: clamped_y - origin_y,
    }))
}

/// Checks whether the 2D support footprint of `remaining_xz` (relative to
/// chassis CoM at origin) maintains a stable support base.
fn is_support_stable(remaining_xz: &[Vec2], stance_radius: f32) -> bool {
    match remaining_xz.len() {
        0 => false,
        1 => true, // Biped single-support or severely crippled fallback.
        2 => {
            // Stable if the segment between the 2 feet passes reasonably close
            // to the chassis CoM (e.g. diagonal trot pair).
            let a = remaining_xz[0];
            let b = remaining_xz[1];
            let ab = b - a;
            let len_sq = ab.length_squared();
            if len_sq <= 1e-5 {
                return false;
            }
            let t = (-a.dot(ab) / len_sq).clamp(0.0, 1.0);
            let closest = a + ab * t;
            closest.length() <= 0.55 * stance_radius
        }
        _ => {
            // Check centroid distance + point-in-hull margin for 3+ feet.
            let centroid = remaining_xz.iter().copied().sum::<Vec2>() / (remaining_xz.len() as f32);
            if centroid.length() <= 0.45 * stance_radius {
                return true;
            }
            // Also accept if origin lies strictly inside any triangle of remaining feet.
            for i in 0..remaining_xz.len() {
                for j in (i + 1)..remaining_xz.len() {
                    for k in (j + 1)..remaining_xz.len() {
                        if point_in_triangle_2d(
                            Vec2::ZERO,
                            remaining_xz[i],
                            remaining_xz[j],
                            remaining_xz[k],
                        ) {
                            return true;
                        }
                    }
                }
            }
            false
        }
    }
}

fn point_in_triangle_2d(p: Vec2, a: Vec2, b: Vec2, c: Vec2) -> bool {
    let cross = |u: Vec2, v: Vec2| u.x * v.y - u.y * v.x;
    let d1 = cross(b - a, p - a);
    let d2 = cross(c - b, p - b);
    let d3 = cross(a - c, p - c);
    let has_neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let has_pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(has_neg && has_pos)
}

/// Evaluates [`LeggedLocomotion`] for a skinned skeleton entity inside
/// `animation_step`, mutating `model_matrices`, updating `loco.runtime`, and
/// returning the tick's [`LocomotionEvents`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_skinned_locomotion(
    world: &hecs::World,
    resources: &mut Resources,
    entity: hecs::Entity,
    transform: Transform,
    skeleton: &Skeleton,
    model_matrices: &mut [Mat4],
    loco: &mut LeggedLocomotion,
    command: Option<&LocomotionCommand>,
    tick: u64,
    dt: f32,
) -> Result<LocomotionEvents, SystemError> {
    let label = || entity_label(world, entity);
    let rig = loco.resolve_skeleton(skeleton).map_err(|reason| {
        let label = label();
        SystemError::new(
            "LOCOMOTION_INVALID_RIG",
            format!("entity {label}'s LeggedLocomotion is invalid: {reason}"),
        )
        .with_entity(label)
    })?;
    if let Some(cmd) = command {
        if let Err(reason) = cmd.validate() {
            let label = label();
            return Err(SystemError::new(
                "LOCOMOTION_INVALID_COMMAND",
                format!("entity {label}'s LocomotionCommand is invalid: {reason}"),
            )
            .with_entity(label));
        }
    }

    let rest_model = sampling::rest_model_poses(skeleton);
    let geom = extract_geometry(loco, &rig, &rest_model).map_err(|reason| {
        let label = label();
        SystemError::new(
            "LOCOMOTION_INVALID_RIG",
            format!("entity {label}'s LeggedLocomotion geometry error: {reason}"),
        )
        .with_entity(label)
    })?;

    solve_locomotion_core(
        world,
        resources,
        entity,
        transform,
        skeleton,
        &rig,
        &rest_model,
        &geom,
        model_matrices,
        loco,
        command,
        tick,
        dt,
    )
}

/// Evaluates [`LeggedLocomotion`] for a `RigBackend::ArticulatedNodes` entity
/// (where `chassis` and leg joints are `ChildOf` entities rather than a
/// skinned `Skeleton`). Writes solved local transforms back into each driven
/// entity's `ChildOf.offset`.
pub(crate) fn step_articulated_locomotion(
    world: &mut hecs::World,
    resources: &mut Resources,
    entity: hecs::Entity,
    tick: u64,
    dt: f32,
) -> Result<LocomotionEvents, SystemError> {
    let label = entity_label(world, entity);
    let mut loco = world
        .get::<&LeggedLocomotion>(entity)
        .map(|l| (*l).clone())
        .map_err(|_| {
            SystemError::new("LOCOMOTION_INVALID_RIG", "missing LeggedLocomotion")
                .with_entity(label.clone())
        })?;
    loco.validate().map_err(|reason| {
        SystemError::new(
            "LOCOMOTION_INVALID_RIG",
            format!("entity {label}'s LeggedLocomotion is invalid: {reason}"),
        )
        .with_entity(label.clone())
    })?;
    let transform = world
        .get::<&Transform>(entity)
        .map(|t| *t)
        .unwrap_or_default();
    let command = world
        .get::<&LocomotionCommand>(entity)
        .ok()
        .map(|c| (*c).clone());
    if let Some(cmd) = &command {
        cmd.validate().map_err(|reason| {
            SystemError::new(
                "LOCOMOTION_INVALID_COMMAND",
                format!("entity {label}'s LocomotionCommand is invalid: {reason}"),
            )
            .with_entity(label.clone())
        })?;
    }

    // Build a virtual root-first Skeleton from the ChildOf subtree rooted at `entity`.
    let (skeleton, node_entities, rest_offsets) =
        build_articulated_skeleton(world, resources, entity, &label)?;
    let rig = loco.resolve_skeleton(&skeleton).map_err(|reason| {
        SystemError::new(
            "LOCOMOTION_INVALID_RIG",
            format!("entity {label}'s articulated LeggedLocomotion is invalid: {reason}"),
        )
        .with_entity(label.clone())
    })?;
    let rest_model = sampling::rest_model_poses(&skeleton);
    let geom = extract_geometry(&loco, &rig, &rest_model).map_err(|reason| {
        SystemError::new(
            "LOCOMOTION_INVALID_RIG",
            format!("entity {label}'s articulated LeggedLocomotion geometry error: {reason}"),
        )
        .with_entity(label.clone())
    })?;

    let mut model_matrices = rest_model.clone();
    let events = solve_locomotion_core(
        world,
        resources,
        entity,
        transform,
        &skeleton,
        &rig,
        &rest_model,
        &geom,
        &mut model_matrices,
        &mut loco,
        command.as_ref(),
        tick,
        dt,
    )?;

    // Also apply JointOverrides if present on the articulated root entity.
    if let Ok(overrides) = world
        .get::<&crate::JointOverrides>(entity)
        .map(|o| (*o).clone())
    {
        crate::overrides::apply_joint_overrides(
            world,
            entity,
            transform,
            &skeleton,
            &mut model_matrices,
            &overrides,
        )?;
    }

    // Write back solved local transforms to each child entity's `ChildOf.offset`.
    for (idx, &child_entity) in node_entities.iter().enumerate().skip(1) {
        let Some(parent_idx) = skeleton.joints[idx].parent else {
            continue;
        };
        let parent_inv = model_matrices[parent_idx as usize].inverse();
        let local_m = parent_inv * model_matrices[idx];
        let (scale, rotation, translation) = local_m.to_scale_rotation_translation();
        let rest_scale = rest_offsets[idx].scale;
        let new_offset = Transform {
            position: translation,
            rotation: if rotation.is_finite() && rotation.length_squared() > 1e-12 {
                rotation.normalize()
            } else {
                Quat::IDENTITY
            },
            scale: if scale.is_finite() { scale } else { rest_scale },
        };
        if let Ok(mut child_of) = world.get::<&mut ChildOf>(child_entity) {
            if child_of.offset != Some(new_offset) {
                child_of.offset = Some(new_offset);
            }
        }
    }

    // Consume pending impulses on LocomotionCommand if any.
    if command.as_ref().is_some_and(|c| !c.impulses.is_empty()) {
        if let Ok(mut cmd) = world.get::<&mut LocomotionCommand>(entity) {
            cmd.impulses.clear();
        }
    }
    if let Ok(mut cur) = world.get::<&mut LeggedLocomotion>(entity) {
        if *cur != loco {
            *cur = loco;
        }
    }
    Ok(events)
}

/// Builds a virtual root-first `Skeleton` from all `ChildOf` descendants of
/// `root_entity`, preserving initial rest `ChildOf.offset` transforms across
/// ticks in [`ArticulatedRigCache`].
fn build_articulated_skeleton(
    world: &hecs::World,
    resources: &mut Resources,
    root_entity: hecs::Entity,
    root_label: &str,
) -> Result<(Skeleton, Vec<hecs::Entity>, Vec<Transform>), SystemError> {
    // Collect direct & transitive children of root_entity.
    let mut all_children: Vec<(hecs::Entity, hecs::Entity, Option<Transform>, String)> = world
        .query::<&ChildOf>()
        .iter()
        .filter_map(|(e, c)| {
            let parent = c.parent_entity()?;
            Some((e, parent, c.offset, entity_label(world, e)))
        })
        .collect();
    all_children.sort_by_key(|(e, ..)| e.to_bits());

    let mut by_parent: HashMap<hecs::Entity, Vec<(hecs::Entity, Option<Transform>, String)>> =
        HashMap::new();
    for (child, parent, offset, name) in all_children {
        by_parent
            .entry(parent)
            .or_default()
            .push((child, offset, name));
    }

    let root_bits = root_entity.to_bits().get();
    let cache = resources.get_or_insert_with(ArticulatedRigCache::default);
    let saved = cache.rest_offsets.entry(root_bits).or_default();

    let mut joints = vec![Joint {
        name: Some("root".to_string()),
        parent: None,
        inverse_bind_matrix: Mat4::IDENTITY.to_cols_array_2d(),
        local_rest_transform: Trs {
            translation: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
        },
    }];
    let mut entities = vec![root_entity];
    let mut rest_offsets = vec![Transform::default()];

    let prefix = format!("{root_label}/");
    let mut queue = std::collections::VecDeque::new();
    queue.push_back((root_entity, 0u16));

    while let Some((parent_e, parent_idx)) = queue.pop_front() {
        let Some(children) = by_parent.get(&parent_e) else {
            continue;
        };
        for (child_e, cur_offset, full_name) in children {
            let child_bits = child_e.to_bits().get();
            let rest = *saved
                .entry(child_bits)
                .or_insert_with(|| cur_offset.unwrap_or_default());
            let short_name = full_name
                .strip_prefix(&prefix)
                .unwrap_or(full_name)
                .to_string();
            let idx = joints.len() as u16;
            joints.push(Joint {
                name: Some(short_name),
                parent: Some(parent_idx),
                inverse_bind_matrix: Mat4::IDENTITY.to_cols_array_2d(),
                local_rest_transform: Trs {
                    translation: rest.position.to_array(),
                    rotation: rest.rotation.to_array(),
                    scale: rest.scale.to_array(),
                },
            });
            entities.push(*child_e);
            rest_offsets.push(rest);
            queue.push_back((*child_e, idx));
        }
    }

    Ok((Skeleton { joints }, entities, rest_offsets))
}

/// Core shared N-leg procedural locomotion solver operating on `model_matrices`.
#[allow(clippy::too_many_arguments)]
fn solve_locomotion_core(
    world: &hecs::World,
    resources: &mut Resources,
    entity: hecs::Entity,
    transform: Transform,
    skeleton: &Skeleton,
    rig: &ResolvedRig,
    rest_model: &[Mat4],
    geom: &RigGeometry,
    model_matrices: &mut [Mat4],
    loco: &mut LeggedLocomotion,
    command: Option<&LocomotionCommand>,
    tick: u64,
    dt: f32,
) -> Result<LocomotionEvents, SystemError> {
    let mut events = LocomotionEvents::default();
    let scale_y = transform.scale.y.abs();
    if scale_y <= 1e-5 || !transform.position.is_finite() || dt <= 0.0 {
        return Ok(events);
    }

    let m_entity = Mat4::from_scale_rotation_translation(
        transform.scale,
        transform.rotation,
        transform.position,
    );
    let m_inv = m_entity.inverse();
    if !m_inv.is_finite() {
        return Ok(events);
    }

    let n_legs = loco.legs.len();
    let (gaits, hysteresis, blend_time) = loco.gaits.resolve(n_legs);
    // Excludes self (or `loco.body`) plus any `AttachedTo` hitboxes hanging
    // off this entity so ground probes never stand on the robot's own limb
    // weak points even with default `ground_mask = u32::MAX`.
    let mut exclude_list: Vec<hecs::Entity> = Vec::new();
    if let Some(physics) = resources.get::<PhysicsState>() {
        if let Some(ex) = resolve_exclude_body(world, physics, entity, loco.body.as_deref())? {
            exclude_list.push(ex);
        }
        let self_label = entity_label(world, entity);
        for (e, att) in world.query::<&crate::AttachedTo>().iter() {
            if att.animator == self_label && physics.has_body(e) {
                exclude_list.push(e);
            }
        }
    }
    let exclude = exclude_list.as_slice();

    // 1. Initialize runtime state cleanly on tick 0 (or after leg-count change).
    let needs_init = !loco.runtime.initialized || loco.runtime.legs.len() != n_legs;
    if needs_init {
        let g0 = &gaits[0];
        loco.runtime.initialized = true;
        loco.runtime.gait_index = 0;
        loco.runtime.active_duty_factor = g0.duty_factor;
        loco.runtime.active_step_height = g0.step_height;
        loco.runtime.active_body_bob = g0.body_bob;
        loco.runtime.prev_position = transform.position;
        loco.runtime.prev_rotation = transform.rotation;
        loco.runtime.filtered_velocity = Vec3::ZERO;
        loco.runtime.filtered_yaw_rate = 0.0;
        loco.runtime.filtered_accel = Vec3::ZERO;
        loco.runtime.speed_scale = 1.0;
        loco.runtime.legs = (0..n_legs)
            .map(|i| LegRuntime {
                active_phase: g0.phase_for(i, n_legs),
                ..LegRuntime::default()
            })
            .collect();
    }

    // 2. Measure or read chassis velocity, yaw rate, and horizontal acceleration.
    let measured_vel = (transform.position - loco.runtime.prev_position) / dt;
    let measured_yaw_rate =
        wrap_angle(yaw_of(transform.rotation) - yaw_of(loco.runtime.prev_rotation)) / dt;
    let raw_vel = command.and_then(|c| c.velocity).unwrap_or(measured_vel);
    let raw_yaw = command
        .and_then(|c| c.yaw_rate)
        .unwrap_or(measured_yaw_rate);

    let prev_filt_vel = loco.runtime.filtered_velocity;
    let a_vel = alpha(dt, 0.045);
    loco.runtime.filtered_velocity = prev_filt_vel.lerp(raw_vel, a_vel);
    if raw_vel.length_squared() < 1e-8 && loco.runtime.filtered_velocity.length_squared() < 1e-6 {
        loco.runtime.filtered_velocity = Vec3::ZERO;
    }
    loco.runtime.filtered_yaw_rate += (raw_yaw - loco.runtime.filtered_yaw_rate) * a_vel;
    if raw_yaw.abs() < 1e-4 && loco.runtime.filtered_yaw_rate.abs() < 1e-3 {
        loco.runtime.filtered_yaw_rate = 0.0;
    }
    let raw_accel = (loco.runtime.filtered_velocity - prev_filt_vel) / dt;
    loco.runtime.filtered_accel = loco.runtime.filtered_accel.lerp(raw_accel, alpha(dt, 0.12));
    if raw_accel.length_squared() < 1e-8 && loco.runtime.filtered_accel.length_squared() < 1e-6 {
        loco.runtime.filtered_accel = Vec3::ZERO;
    }

    loco.runtime.prev_position = transform.position;
    loco.runtime.prev_rotation = transform.rotation;

    let vel_xz = Vec3::new(
        loco.runtime.filtered_velocity.x,
        0.0,
        loco.runtime.filtered_velocity.z,
    );
    let yaw_rate = loco.runtime.filtered_yaw_rate;
    let speed_eff = vel_xz.length() + yaw_rate.abs() * geom.stance_radius;

    // 3. Evaluate combat leg health & overall stability status.
    let active_indices: Vec<usize> = loco
        .legs
        .iter()
        .enumerate()
        .filter(|(_, l)| l.state.is_active())
        .map(|(i, _)| i)
        .collect();
    let active_count = active_indices.len();
    let damaged_count = loco
        .legs
        .iter()
        .filter(|l| matches!(l.state, LegState::Damaged { .. }))
        .count();
    let min_viable = loco.effective_min_viable_legs();
    let collapsed = active_count < min_viable;
    loco.runtime.stability = if collapsed {
        StabilityStatus::Collapsed
    } else if active_count < n_legs || damaged_count > 0 {
        StabilityStatus::Limping
    } else {
        StabilityStatus::Stable
    };
    loco.runtime.speed_scale = if collapsed {
        0.0
    } else {
        let ratio = active_count as f32 / n_legs as f32;
        let damage_penalty = 1.0 - 0.15 * (damaged_count as f32 / n_legs as f32);
        (ratio * damage_penalty).clamp(0.35, 1.0)
    };
    events.collapsed = collapsed;

    // 4. Select active gait with hysteresis & blend parameters smoothly.
    let gait_override = command.and_then(|c| c.gait_override.as_deref());
    let next_gait = select_gait(
        &gaits,
        loco.runtime.gait_index,
        speed_eff,
        hysteresis,
        gait_override,
    );
    loco.runtime.gait_index = next_gait;
    let gait = &gaits[next_gait];

    let blend_a = alpha(dt, (blend_time * 0.35).max(0.02));
    // When limping on fewer legs, bias duty factor upward for extra support.
    let limp_duty_boost = if loco.runtime.stability == StabilityStatus::Limping {
        0.08
    } else {
        0.0
    };
    let target_duty = (gait.duty_factor + limp_duty_boost).clamp(0.20, 0.92);
    loco.runtime.active_duty_factor += (target_duty - loco.runtime.active_duty_factor) * blend_a;
    loco.runtime.active_step_height +=
        (gait.step_height - loco.runtime.active_step_height) * blend_a;
    loco.runtime.active_body_bob += (gait.body_bob - loco.runtime.active_body_bob) * blend_a;

    for (i, leg_rt) in loco.runtime.legs.iter_mut().enumerate().take(n_legs) {
        let target_phase = gait.phase_for(i, n_legs);
        let delta = circular_phase_delta(leg_rt.active_phase, target_phase);
        leg_rt.active_phase = (leg_rt.active_phase + delta * blend_a).rem_euclid(1.0);
    }

    // Cycle frequency mapped across the gait's speed range.
    let [s0, s1] = gait.speed_range;
    let speed_t = if s1 > s0 + 1e-4 {
        ((speed_eff - s0) / (s1 - s0)).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let cycle_freq =
        (gait.cycle_freq[0] + (gait.cycle_freq[1] - gait.cycle_freq[0]) * speed_t).max(0.2);

    // 5. Compute neutral world home & Raibert velocity-lead target for each leg,
    //    and probe walkable ground at each target.
    let duty = loco.runtime.active_duty_factor;
    let stance_duration = duty / cycle_freq;
    let swing_window = (1.0 - duty).clamp(0.14, 0.82);

    let mut home_worlds = Vec::with_capacity(n_legs);
    let mut target_samples: Vec<Option<GroundSample>> = Vec::with_capacity(n_legs);
    let mut highest_ground_rel = f32::NEG_INFINITY;

    for i in 0..n_legs {
        let home_local = Vec3::new(geom.legs[i].home_xz.x, 0.0, geom.legs[i].home_xz.y);
        let home_world = m_entity.transform_point3(home_local);
        home_worlds.push(home_world);

        if !loco.legs[i].state.is_active() {
            target_samples.push(None);
            continue;
        }

        // Instantaneous world XZ velocity of leg i's home spot from both linear
        // chassis velocity and yaw rotation: v_i = v + (0, w, 0) x r_i.
        let r_i = Vec3::new(
            home_world.x - transform.position.x,
            0.0,
            home_world.z - transform.position.z,
        );
        let v_i = vel_xz + Vec3::new(0.0, yaw_rate, 0.0).cross(r_i);
        let mut lead = v_i * (0.5 * stance_duration * gait.lead_gain);
        let max_lead = geom.legs[i].reach * 0.52 * scale_y;
        let lead_len = lead.length();
        if lead_len > max_lead && max_lead > 1e-4 {
            lead *= max_lead / lead_len;
        }
        let target_xz = home_world + lead;

        let sample = probe_ground(
            world,
            resources.get::<PhysicsState>(),
            entity,
            transform.position.y,
            scale_y,
            target_xz.x,
            target_xz.z,
            loco,
            exclude,
        )?;
        if let Some(s) = sample {
            highest_ground_rel = highest_ground_rel.max(s.rel_y);
        }
        target_samples.push(sample);

        // First-tick foot placement: plant directly onto ground at home.
        if !loco.runtime.legs[i].initialized {
            let init_sample = probe_ground(
                world,
                resources.get::<PhysicsState>(),
                entity,
                transform.position.y,
                scale_y,
                home_world.x,
                home_world.z,
                loco,
                exclude,
            )?
            .or(sample);
            if let Some(s) = init_sample {
                loco.runtime.legs[i].foot_world = s.point;
                loco.runtime.legs[i].foot_normal = s.normal;
            } else {
                loco.runtime.legs[i].foot_world = home_world;
                loco.runtime.legs[i].foot_normal = Vec3::Y;
            }
            loco.runtime.legs[i].initialized = true;
        }
    }

    // 6. Airborne & landing compression detection.
    let cmd_airborne = command.is_some_and(|c| c.airborne);
    let probe_airborne = active_count > 0
        && (highest_ground_rel == f32::NEG_INFINITY
            || highest_ground_rel < -loco.grounding.airborne_gap * scale_y);
    let was_airborne = loco.runtime.airborne;
    let is_airborne = cmd_airborne || probe_airborne;
    loco.runtime.airborne = is_airborne;

    if is_airborne {
        loco.runtime.fall_speed = loco
            .runtime
            .fall_speed
            .max((-loco.runtime.filtered_velocity.y).max(0.0));
        // Tuck legs smoothly while airborne.
        let tuck_a = alpha(dt, 0.08);
        for i in &active_indices {
            let tuck_local = Vec3::new(geom.legs[*i].home_xz.x, 0.0, geom.legs[*i].home_xz.y)
                + loco.grounding.air_tuck;
            let tuck_world = m_entity.transform_point3(tuck_local);
            loco.runtime.legs[*i].swinging = false;
            loco.runtime.legs[*i].foot_world =
                loco.runtime.legs[*i].foot_world.lerp(tuck_world, tuck_a);
            loco.runtime.legs[*i].foot_normal = loco.runtime.legs[*i]
                .foot_normal
                .lerp(Vec3::Y, tuck_a)
                .normalize_or(Vec3::Y);
        }
    } else if was_airborne {
        // Touchdown from jump/fall: inject landing compression impulse and plant feet.
        let fall = loco.runtime.fall_speed;
        loco.runtime.fall_speed = 0.0;
        let land_impulse = (fall * loco.suspension.landing_compression).clamp(0.0, 3.0);
        loco.runtime.suspension.height_vel -= land_impulse;

        for &i in &active_indices {
            let sample = target_samples[i];
            if let Some(s) = sample {
                loco.runtime.legs[i].foot_world = s.point;
                loco.runtime.legs[i].foot_normal = s.normal;
                loco.runtime.legs[i].swinging = false;
                loco.runtime.legs[i].stance_time = 0.0;
                let surface = match s.entity {
                    Some(hit_e) => surface_of(world, resources, hit_e, s.point).ok().flatten(),
                    None => None,
                };
                events.foot_events.push(FootEvent {
                    tick,
                    leg_id: loco.legs[i].id.clone(),
                    kind: FootEventKind::Touchdown,
                    position: s.point,
                    normal: s.normal,
                    surface,
                    impact_speed: fall.max(0.8),
                });
            }
        }
    }

    // 7. Advance gait clock, swing trajectories, and trigger new steps (when grounded & not collapsed).
    let moving = speed_eff > 0.06;
    let any_swinging = active_indices
        .iter()
        .any(|&i| loco.runtime.legs[i].swinging);
    let any_unsettled = active_indices.iter().any(|&i| {
        let d = (loco.runtime.legs[i].foot_world - home_worlds[i])
            .with_y(0.0)
            .length();
        d > loco.grounding.idle_settle_threshold * scale_y
    });

    if !is_airborne && !collapsed {
        if moving || any_swinging || any_unsettled {
            let clock_freq = if moving {
                cycle_freq
            } else {
                cycle_freq * 0.85
            };
            loco.runtime.cycle_phase = (loco.runtime.cycle_phase + dt * clock_freq).rem_euclid(1.0);
        }

        // 7a. Advance currently swinging legs.
        for &i in &active_indices {
            if !loco.runtime.legs[i].swinging {
                loco.runtime.legs[i].stance_time += dt;
                continue;
            }
            let dur = loco.runtime.legs[i].swing_duration.max(0.06);
            loco.runtime.legs[i].swing_progress += dt / dur;

            // Continuously update landing target during first 60% of swing so fast turns
            // and stair transitions stay crisp; lock for final 40% to prevent jitter.
            if loco.runtime.legs[i].swing_progress < 0.6 {
                if let Some(s) = target_samples[i] {
                    loco.runtime.legs[i].swing_target = s.point;
                    let step_h = loco.runtime.active_step_height * scale_y;
                    loco.runtime.legs[i].swing_apex_y =
                        loco.runtime.legs[i].swing_apex_y.max(s.point.y + step_h);
                }
            }

            let u = loco.runtime.legs[i].swing_progress;
            if u >= 1.0 {
                // Touchdown!
                let land_pos = loco.runtime.legs[i].swing_target;
                let land_sample = probe_ground(
                    world,
                    resources.get::<PhysicsState>(),
                    entity,
                    transform.position.y,
                    scale_y,
                    land_pos.x,
                    land_pos.z,
                    loco,
                    exclude,
                )?
                .or(target_samples[i]);
                let (pos, normal, hit_entity) = match land_sample {
                    Some(s) => (s.point, s.normal, s.entity),
                    None => (land_pos, Vec3::Y, None),
                };
                let prev_y = loco.runtime.legs[i].foot_world.y;
                let impact_speed = ((prev_y - pos.y) / dt).max(0.35);
                loco.runtime.legs[i].foot_world = pos;
                loco.runtime.legs[i].foot_normal = normal;
                loco.runtime.legs[i].swinging = false;
                loco.runtime.legs[i].swing_progress = 0.0;
                loco.runtime.legs[i].stance_time = 0.0;

                // Subtle physical weight impulse on touchdown.
                loco.runtime.suspension.height_vel -= (impact_speed * 0.04).clamp(0.0, 0.12);

                let surface = match hit_entity {
                    Some(he) => surface_of(world, resources, he, pos).ok().flatten(),
                    None => None,
                };
                events.foot_events.push(FootEvent {
                    tick,
                    leg_id: loco.legs[i].id.clone(),
                    kind: FootEventKind::Touchdown,
                    position: pos,
                    normal,
                    surface,
                    impact_speed,
                });
            } else {
                let s = quintic(u);
                let start = loco.runtime.legs[i].swing_start;
                let end = loco.runtime.legs[i].swing_target;
                let x = start.x + (end.x - start.x) * s;
                let z = start.z + (end.z - start.z) * s;
                let base_y = start.y + (end.y - start.y) * s;
                let mid_base = 0.5 * (start.y + end.y);
                let clearance = (loco.runtime.legs[i].swing_apex_y - mid_base)
                    .max(loco.runtime.active_step_height * scale_y);
                let arc = clearance * (PI * u).sin().max(0.0).powf(1.15);
                loco.runtime.legs[i].foot_world = Vec3::new(x, base_y + arc, z);
                // Relax foot normal toward up mid-swing.
                let swing_weight = (PI * u).sin().clamp(0.0, 1.0);
                loco.runtime.legs[i].foot_normal = loco.runtime.legs[i]
                    .foot_normal
                    .lerp(Vec3::Y, swing_weight * 0.35)
                    .normalize_or(Vec3::Y);
            }
        }

        // 7b. Evaluate step requests for grounded active legs.
        let mut requests: Vec<(usize, bool, f32)> = Vec::new();
        for &i in &active_indices {
            if loco.runtime.legs[i].swinging {
                continue;
            }
            let Some(sample) = target_samples[i] else {
                continue;
            };
            let foot_xz = Vec2::new(
                loco.runtime.legs[i].foot_world.x,
                loco.runtime.legs[i].foot_world.z,
            );
            let target_xz = Vec2::new(sample.point.x, sample.point.z);
            let home_xz = Vec2::new(home_worlds[i].x, home_worlds[i].z);

            let error = (foot_xz - target_xz).length();
            let home_dist = (foot_xz - home_xz).length();
            let emergency_dist =
                geom.legs[i].reach * loco.grounding.emergency_stretch_ratio * scale_y;
            let emergency = home_dist > emergency_dist;

            if !emergency && loco.runtime.legs[i].stance_time < loco.grounding.min_stance_time {
                continue;
            }

            let leg_phase =
                (loco.runtime.cycle_phase - loco.runtime.legs[i].active_phase).rem_euclid(1.0);
            let in_window = leg_phase < swing_window;

            let wants = if moving {
                (in_window && error > loco.grounding.step_threshold * scale_y) || emergency
            } else {
                home_dist > loco.grounding.idle_settle_threshold * scale_y
            };
            if wants {
                requests.push((i, emergency, error.max(home_dist)));
            }
        }

        // Prioritize emergencies first, then largest foot error.
        requests.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| b.2.total_cmp(&a.2))
                .then_with(|| a.0.cmp(&b.0))
        });

        let base_min_grounded = gait.min_grounded.min(active_count.saturating_sub(1));

        for (i, emergency, _) in requests {
            let grounded_others: Vec<usize> = active_indices
                .iter()
                .copied()
                .filter(|&j| j != i && !loco.runtime.legs[j].swinging)
                .collect();
            let remaining_count = grounded_others.len();

            let allowed = if emergency && (remaining_count >= 1 || active_count <= 1) {
                true
            } else if remaining_count < base_min_grounded {
                false
            } else if duty >= 0.6 && active_count >= 3 && !emergency {
                let rel_pts: Vec<Vec2> = grounded_others
                    .iter()
                    .map(|&j| {
                        Vec2::new(
                            loco.runtime.legs[j].foot_world.x - transform.position.x,
                            loco.runtime.legs[j].foot_world.z - transform.position.z,
                        )
                    })
                    .collect();
                is_support_stable(&rel_pts, geom.stance_radius * scale_y)
            } else {
                true
            };

            if !allowed {
                continue;
            }
            let Some(sample) = target_samples[i] else {
                continue;
            };
            let start = loco.runtime.legs[i].foot_world;
            let end = sample.point;

            // Midpoint obstacle probe for crisp stair / curb clearance!
            let mid_xz = 0.5 * (start + end);
            let mid_y = probe_ground(
                world,
                resources.get::<PhysicsState>(),
                entity,
                transform.position.y,
                scale_y,
                mid_xz.x,
                mid_xz.z,
                loco,
                exclude,
            )?
            .map_or(start.y.max(end.y), |s| s.point.y);

            let speed_scale = loco.legs[i].state.swing_speed_scale().max(0.25);
            let swing_dur = ((swing_window / cycle_freq) / speed_scale).clamp(0.11, 0.48);
            let step_h = loco.runtime.active_step_height * scale_y;

            loco.runtime.legs[i].swinging = true;
            loco.runtime.legs[i].swing_progress = 0.0;
            loco.runtime.legs[i].swing_duration = swing_dur;
            loco.runtime.legs[i].swing_start = start;
            loco.runtime.legs[i].swing_target = end;
            loco.runtime.legs[i].swing_apex_y = start.y.max(end.y).max(mid_y) + step_h;

            events.foot_events.push(FootEvent {
                tick,
                leg_id: loco.legs[i].id.clone(),
                kind: FootEventKind::Liftoff,
                position: start,
                normal: loco.runtime.legs[i].foot_normal,
                surface: None,
                impact_speed: 0.0,
            });
        }
    }

    // 8. Compute chassis suspension targets (height, pitch, roll, recoil, limp sag).
    let fwd_axis = loco.model_forward.forward();
    let right_axis = loco.model_forward.right();

    // Consume pending physical hit impulses into suspension spring velocities.
    if let Some(cmd) = command {
        let inv_rot = transform.rotation.inverse();
        for imp in &cmd.impulses {
            let local_imp = inv_rot * imp.impulse;
            let (sway_v, pitch_v, roll_v) = impulse_to_suspension_vel(
                local_imp,
                imp.local_offset,
                right_axis,
                fwd_axis,
                loco.suspension.hit_torque_gain,
            );
            loco.runtime.suspension.sway_vel += sway_v;
            loco.runtime.suspension.pitch_vel += pitch_v;
            loco.runtime.suspension.roll_vel += roll_v;
            loco.runtime.suspension.height_vel += local_imp.y * 0.5;
        }
    }

    // Gather grounded active feet in model space for plane fitting & ride height.
    let mut grounded_rfy: Vec<(f32, f32, f32)> = Vec::with_capacity(n_legs);
    let mut height_sum = 0.0_f32;
    let mut height_count = 0usize;
    for &i in &active_indices {
        let foot_m = m_inv.transform_point3(loco.runtime.legs[i].foot_world);
        if !loco.runtime.legs[i].swinging {
            let r = foot_m.dot(right_axis);
            let f = foot_m.dot(fwd_axis);
            grounded_rfy.push((r, f, foot_m.y));
            height_sum += foot_m.y;
            height_count += 1;
        }
    }
    // If fewer than 2 legs are currently grounded (e.g. gallop flight phase),
    // supplement with probed ground targets so chassis follows slopes smoothly.
    if grounded_rfy.len() < 2 {
        for &i in &active_indices {
            if let Some(s) = target_samples[i] {
                let p_m = m_inv.transform_point3(s.point);
                grounded_rfy.push((p_m.dot(right_axis), p_m.dot(fwd_axis), p_m.y));
                height_sum += p_m.y;
                height_count += 1;
            }
        }
    }

    let (slope_pitch, slope_roll) = fit_support_plane_tilt(&grounded_rfy);

    // Acceleration pitch & turn banking in chassis local frame.
    let inv_rot = transform.rotation.inverse();
    let accel_local = inv_rot * loco.runtime.filtered_accel;
    let vel_local = inv_rot * vel_xz;
    let accel_fwd = accel_local.dot(fwd_axis);
    let vel_fwd = vel_local.dot(fwd_axis);
    let accel_pitch = -accel_fwd * loco.suspension.accel_pitch_gain;
    let turn_roll = vel_fwd * yaw_rate * loco.suspension.turn_bank_gain;

    // Rhythmic gait bob & pitch/roll oscillation scaled by motion activity.
    let gait_amp = (speed_eff / (gait.speed_range[0].max(0.5))).clamp(0.0, 1.0);
    let phase_rad = loco.runtime.cycle_phase * TAU;
    let bob = if !is_airborne && !collapsed && moving {
        -loco.runtime.active_body_bob * (2.0 * phase_rad).sin().abs() * gait_amp
    } else {
        0.0
    };
    let gait_pitch = if !is_airborne && !collapsed && moving {
        gait.body_pitch_amp * phase_rad.sin() * gait_amp
    } else {
        0.0
    };
    let gait_roll = if !is_airborne && !collapsed && moving {
        gait.body_roll_amp * phase_rad.cos() * gait_amp
    } else {
        0.0
    };

    // Asymmetric limp sag toward missing/disabled leg corners.
    let disabled_rf: Vec<(f32, f32)> = loco
        .legs
        .iter()
        .enumerate()
        .filter(|(_, l)| !l.state.is_active())
        .map(|(i, _)| {
            let h = Vec3::new(geom.legs[i].home_xz.x, 0.0, geom.legs[i].home_xz.y);
            (h.dot(right_axis), h.dot(fwd_axis))
        })
        .collect();
    let (limp_pitch, limp_roll) =
        compute_limp_sag(&disabled_rf, n_legs, loco.suspension.limp_sag_angle);
    let disabled_frac = disabled_rf.len() as f32 / n_legs.max(1) as f32;
    let limp_drop = -disabled_frac * loco.suspension.limp_sag_drop;

    let crouch = command.map_or(0.0, |c| c.crouch);
    let mean_foot_y = if height_count > 0 && !is_airborne {
        height_sum / height_count as f32
    } else {
        0.0
    };

    let mut target_height = if collapsed {
        -(geom.chassis_rest_pos.y * 0.72).min(loco.suspension.max_drop)
    } else {
        mean_foot_y + crouch + bob + limp_drop
    };

    // 3D reach-ceiling clamp: lower chassis whenever a grounded leg standing on
    // lower terrain (slope/stairs/drop) would otherwise over-extend past its
    // reach envelope, without collapsing ride height on flat-ground sprints.
    if !is_airborne && !collapsed {
        let mut reach_ceiling = f32::INFINITY;
        for &i in &active_indices {
            if loco.runtime.legs[i].swinging {
                continue;
            }
            let foot_m = m_inv.transform_point3(loco.runtime.legs[i].foot_world)
                + Vec3::new(0.0, geom.legs[i].sole_offset, 0.0);
            let hip_at_zero = geom.chassis_rest_pos + geom.legs[i].hip_from_chassis;
            let horiz_sq = (foot_m.x - hip_at_zero.x).powi(2) + (foot_m.z - hip_at_zero.z).powi(2);
            let max_r = geom.legs[i].reach * loco.legs[i].limits.max_extension * 0.985;
            let max_dy = (max_r * max_r - horiz_sq).max(0.0).sqrt();
            let raw_needed = foot_m.y + max_dy - hip_at_zero.y;
            // Limit flat-ground stride drop to a subtle athletic crouch (5 cm),
            // while allowing full drop for genuinely lower downhill/stair feet.
            let terrain_drop = (mean_foot_y - (foot_m.y - geom.legs[i].sole_offset)).max(0.0);
            let min_allowed = mean_foot_y - (terrain_drop + 0.05);
            reach_ceiling = reach_ceiling.min(raw_needed.max(min_allowed));
        }
        if reach_ceiling.is_finite() {
            target_height = target_height.min(reach_ceiling);
        }
    }
    target_height = target_height.clamp(-loco.suspension.max_drop, loco.suspension.max_lift);

    let (target_pitch, target_roll) = if collapsed {
        (limp_pitch * 1.4, limp_roll * 1.6)
    } else if is_airborne {
        (accel_pitch, turn_roll)
    } else {
        (
            slope_pitch * loco.suspension.terrain_align + accel_pitch + gait_pitch + limp_pitch,
            slope_roll * loco.suspension.terrain_align + turn_roll + gait_roll + limp_roll,
        )
    };

    let is_settled = !moving && !any_swinging && !any_unsettled && !is_airborne;
    if needs_init {
        loco.runtime.suspension.height = target_height;
        loco.runtime.suspension.pitch =
            target_pitch.clamp(-loco.suspension.max_tilt, loco.suspension.max_tilt);
        loco.runtime.suspension.roll =
            target_roll.clamp(-loco.suspension.max_tilt, loco.suspension.max_tilt);
    } else {
        loco.runtime.suspension.step(
            &loco.suspension,
            target_height,
            target_pitch,
            target_roll,
            is_settled,
            dt,
        );
    }

    // 9. Apply chassis suspension transform rigidly to `chassis` subtree.
    let susp = loco.runtime.suspension;
    let chassis_delta = Vec3::new(susp.sway.x, susp.height, susp.sway.y);
    translate_subtree(skeleton, model_matrices, rig.chassis, chassis_delta);
    let chassis_pivot = model_matrices[rig.chassis as usize].w_axis.truncate();
    let chassis_tilt = (Quat::from_axis_angle(right_axis, susp.pitch)
        * Quat::from_axis_angle(fwd_axis, susp.roll))
    .normalize();
    rotate_subtree_about(
        skeleton,
        model_matrices,
        rig.chassis,
        chassis_pivot,
        chassis_tilt,
    );

    // 10. Solve every leg's IK chain (or apply disabled-leg Fold/Drag/Detached pose).
    let up_model = (inv_rot * Vec3::Y).normalize_or(Vec3::Y);
    for (i, (def, chain)) in loco.legs.iter().zip(&rig.legs).enumerate() {
        match def.state {
            LegState::Disabled {
                mode: DisabledLegMode::Detached,
            } => {
                scale_subtree_about(skeleton, model_matrices, chain.root(), Vec3::ZERO);
                continue;
            }
            LegState::Disabled {
                mode: DisabledLegMode::Fold,
            } => {
                let p_hip = model_matrices[chain.upper() as usize].w_axis.truncate();
                let tuck_target = p_hip + Vec3::new(0.0, -geom.legs[i].reach * 0.38, 0.0)
                    - fwd_axis * (geom.legs[i].reach * 0.12);
                let pole_cur = (chassis_tilt * geom.legs[i].pole_model).normalize_or_zero();
                solve_leg_chain(
                    skeleton,
                    model_matrices,
                    rest_model,
                    chain,
                    tuck_target,
                    pole_cur,
                    geom.legs[i].foot_rest_rot,
                    Quat::IDENTITY,
                    &def.limits,
                );
                continue;
            }
            LegState::Disabled {
                mode: DisabledLegMode::Drag,
            } => {
                let p_hip = model_matrices[chain.upper() as usize].w_axis.truncate();
                let drag_local = Vec3::new(geom.legs[i].home_xz.x, 0.0, geom.legs[i].home_xz.y)
                    - fwd_axis * (geom.legs[i].reach * 0.30);
                let drag_world = m_entity.transform_point3(drag_local);
                let drag_sample = probe_ground(
                    world,
                    resources.get::<PhysicsState>(),
                    entity,
                    transform.position.y,
                    scale_y,
                    drag_world.x,
                    drag_world.z,
                    loco,
                    exclude,
                )?;
                let target_world = drag_sample.map_or(drag_world, |s| s.point);
                loco.runtime.legs[i].foot_world = loco.runtime.legs[i]
                    .foot_world
                    .lerp(target_world, alpha(dt, 0.18));
                let target_model = m_inv.transform_point3(loco.runtime.legs[i].foot_world)
                    + Vec3::new(0.0, geom.legs[i].sole_offset, 0.0);
                let _ = p_hip;
                let pole_cur = (chassis_tilt * geom.legs[i].pole_model).normalize_or_zero();
                solve_leg_chain(
                    skeleton,
                    model_matrices,
                    rest_model,
                    chain,
                    target_model,
                    pole_cur,
                    geom.legs[i].foot_rest_rot,
                    Quat::IDENTITY,
                    &def.limits,
                );
                if moving && tick % 12 == 0 {
                    events.foot_events.push(FootEvent {
                        tick,
                        leg_id: def.id.clone(),
                        kind: FootEventKind::DragScrape,
                        position: loco.runtime.legs[i].foot_world,
                        normal: Vec3::Y,
                        surface: None,
                        impact_speed: vel_xz.length() * 0.3,
                    });
                }
                continue;
            }
            LegState::Healthy | LegState::Damaged { .. } => {}
        }

        let normal_model = (inv_rot * loco.runtime.legs[i].foot_normal).normalize_or(up_model);
        let (q_slope, clamped_angle) =
            clamped_slope_rotation(up_model, normal_model, def.limits.max_foot_angle);
        let plant_w = if loco.runtime.legs[i].swinging {
            let u = loco.runtime.legs[i].swing_progress.clamp(0.0, 1.0);
            (1.0 - (PI * u).sin()).clamp(0.0, 1.0)
        } else if is_airborne {
            0.0
        } else {
            1.0
        };
        let q_align = Quat::IDENTITY.slerp(q_slope, plant_w);

        // Slope-compensated vertical ankle clearance so tilted foot sole rests flush.
        let cos_tilt = clamped_angle.cos().max(0.5);
        let ankle_clearance = geom.legs[i].sole_offset * (1.0 / cos_tilt);
        let target_model = m_inv.transform_point3(loco.runtime.legs[i].foot_world)
            + Vec3::new(0.0, ankle_clearance, 0.0);

        let pole_cur = (chassis_tilt * geom.legs[i].pole_model).normalize_or_zero();
        solve_leg_chain(
            skeleton,
            model_matrices,
            rest_model,
            chain,
            target_model,
            pole_cur,
            geom.legs[i].foot_rest_rot,
            q_align,
            &def.limits,
        );
    }

    Ok(events)
}

#[allow(clippy::too_many_arguments)]
fn solve_leg_chain(
    skeleton: &Skeleton,
    model_matrices: &mut [Mat4],
    rest_model: &[Mat4],
    chain: &ResolvedChain,
    target_foot: Vec3,
    pole_model: Vec3,
    foot_rest_rot: Quat,
    foot_align: Quat,
    limits: &crate::locomotion::rig::LegLimits,
) {
    let two_bone = TwoBoneParams {
        max_extension: limits.max_extension,
        soft_start: limits.soft_start,
        min_knee_angle: limits.knee_range[0],
        max_knee_angle: limits.knee_range[1],
    };
    match chain {
        ResolvedChain::TwoBone {
            upper, lower, foot, ..
        } => {
            solve_two_bone_chain(
                skeleton,
                model_matrices,
                *upper,
                *lower,
                *foot,
                target_foot,
                pole_model,
                foot_rest_rot,
                foot_align,
                two_bone,
            );
        }
        ResolvedChain::AbductTwoBone {
            hip,
            hip_axis,
            upper,
            lower,
            foot,
            ..
        } => {
            let params = AbductTwoBoneParams {
                hip_axis_local: *hip_axis,
                hip_min: limits.hip_range[0],
                hip_max: limits.hip_range[1],
                two_bone,
            };
            solve_abduct_two_bone(
                skeleton,
                model_matrices,
                rest_model,
                *hip,
                *upper,
                *lower,
                *foot,
                target_foot,
                pole_model,
                foot_rest_rot,
                foot_align,
                params,
            );
        }
        ResolvedChain::MultiBone {
            joints,
            cones,
            foot,
            ..
        } => {
            let f_limits: Vec<FabrikJointLimit> = cones
                .iter()
                .map(|&max_cone_angle| FabrikJointLimit { max_cone_angle })
                .collect();
            let params = FabrikParams {
                max_extension: limits.max_extension,
                soft_start: limits.soft_start,
                ..FabrikParams::default()
            };
            solve_fabrik_chain(
                skeleton,
                model_matrices,
                joints,
                *foot,
                &f_limits,
                target_foot,
                pole_model,
                foot_rest_rot,
                foot_align,
                params,
            );
        }
    }
}

/// Checks whether a `JointRef` can be resolved on a `RigBackend::ArticulatedNodes`
/// entity (used by validation tests).
#[allow(dead_code)]
pub(crate) fn is_named_ref(r: &JointRef) -> bool {
    matches!(r, JointRef::Name(_))
}
