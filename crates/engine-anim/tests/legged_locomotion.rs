//! Integration tests for general N-legged procedural locomotion:
//! - 2-leg biped/mech, 4-leg Spot quadruped (`hip_* -> upper_* -> lower_* -> foot_*`),
//!   and 6-leg hexapod rigs
//! - Flat ground walk → trot → gallop transitions, turn-in-place, bit-identical idle
//! - Slopes, stairs, and hit-impulse recoil suspension
//! - Damaged/disabled legs (Fold, Drag, Detached, limping, Collapse)
//! - Procedural footstep audio events (`Footsteps { procedural = true }`)
//! - Articulated `ChildOf` node-hierarchy backend (`RigBackend::ArticulatedNodes`)
//! - Strict tick-for-tick determinism

use std::collections::BTreeMap;
use std::path::PathBuf;

use engine_anim::{
    animation_step, footsteps_step, Animator, DisabledLegMode, FootEventKind, Footsteps,
    GaitPreset, GaitSchedule, JointOverrides, JointPalette, LegChain, LegDef, LegState,
    LeggedLocomotion, LocomotionCommand, LocomotionEvents, ModelForward, OverrideMode, RigBackend,
    StabilityStatus,
};
use engine_assets::skeleton::{Joint, Skeleton, Trs};
use engine_assets::AssetStore;
use engine_core::sim::Sim;
use engine_core::{AssetsDir, ChildOf, SceneName, SoundEventQueue, Transform};
use engine_physics::{physics_step, BodyType, Collider, ColliderShape, RigidBody};
use glam::{Mat4, Quat, Vec3};

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("engine-anim-nleg-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn trs(t: [f32; 3]) -> Trs {
    Trs {
        translation: t,
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0, 1.0, 1.0],
    }
}

fn finalize_ibms(s: &mut Skeleton) {
    let mut world = Vec::with_capacity(s.joints.len());
    for joint in &s.joints {
        let t = &joint.local_rest_transform;
        let local = Mat4::from_scale_rotation_translation(
            Vec3::from(t.scale),
            Quat::from_array(t.rotation),
            Vec3::from(t.translation),
        );
        let m = match joint.parent {
            Some(p) => world[p as usize] * local,
            None => local,
        };
        world.push(m);
    }
    for (joint, m) in s.joints.iter_mut().zip(&world) {
        joint.inverse_bind_matrix = m.inverse().to_cols_array_2d();
    }
}

/// Spot-style quadruped skeleton facing -Z matching the Apex Lost rig contract:
/// `root -> chassis -> head` + 4x `hip_* -> upper_* -> lower_* -> foot_*`.
fn spot_quadruped_skeleton() -> Skeleton {
    let j = |name: &str, parent, t| Joint {
        name: Some(name.into()),
        parent,
        inverse_bind_matrix: Mat4::IDENTITY.to_cols_array_2d(),
        local_rest_transform: trs(t),
    };
    let mut joints = vec![
        j("root", None, [0.0, 0.0, 0.0]),        // 0
        j("chassis", Some(0), [0.0, 0.56, 0.0]), // 1
        j("head", Some(1), [0.0, 0.08, -0.42]),  // 2
    ];
    let corners = [
        ("fl", -0.16_f32, -0.07_f32, -0.36_f32),
        ("fr", 0.16, 0.07, -0.36),
        ("bl", -0.16, -0.07, 0.36),
        ("br", 0.16, 0.07, 0.36),
    ];
    for (tag, hx, ox, hz) in corners {
        let hip_i = joints.len() as u16;
        joints.push(j(&format!("hip_{tag}"), Some(1), [hx, 0.0, hz]));
        let upper_i = joints.len() as u16;
        joints.push(j(&format!("upper_{tag}"), Some(hip_i), [ox, 0.0, 0.0]));
        let lower_i = joints.len() as u16;
        // Backward-bending Spot knee (+Z when facing -Z), standing height 0.56 m.
        joints.push(j(
            &format!("lower_{tag}"),
            Some(upper_i),
            [0.0, -0.28, 0.13],
        ));
        joints.push(j(
            &format!("foot_{tag}"),
            Some(lower_i),
            [0.0, -0.28, -0.13],
        ));
    }
    let mut s = Skeleton { joints };
    finalize_ibms(&mut s);
    s
}

fn spot_quadruped_locomotion() -> LeggedLocomotion {
    let legs = ["fl", "fr", "bl", "br"]
        .into_iter()
        .map(|tag| LegDef {
            id: tag.into(),
            chain: LegChain::AbductTwoBone {
                hip: format!("hip_{tag}").into(),
                hip_axis: Vec3::Z,
                upper: format!("upper_{tag}").into(),
                lower: format!("lower_{tag}").into(),
                foot: format!("foot_{tag}").into(),
                toe: None,
            },
            pole: Some(Vec3::Z),
            home_offset: None,
            sole_offset: None,
            limits: Default::default(),
            state: LegState::Healthy,
        })
        .collect();
    let mut loco = LeggedLocomotion::new("chassis", legs);
    loco.model_forward = ModelForward::MinusZ;
    loco.gaits = GaitSchedule::Preset(GaitPreset::QuadrupedSpot);
    loco
}

/// 6-leg hexapod skeleton with coxa yaw about +Y and upward-arched knees.
fn hexapod_skeleton() -> Skeleton {
    let j = |name: &str, parent, t| Joint {
        name: Some(name.into()),
        parent,
        inverse_bind_matrix: Mat4::IDENTITY.to_cols_array_2d(),
        local_rest_transform: trs(t),
    };
    let mut joints = vec![
        j("root", None, [0.0, 0.0, 0.0]),
        j("chassis", Some(0), [0.0, 0.36, 0.0]),
    ];
    let specs = [
        ("fl", -1.0_f32, -0.34_f32),
        ("fr", 1.0, -0.34),
        ("ml", -1.0, 0.0),
        ("mr", 1.0, 0.0),
        ("bl", -1.0, 0.34),
        ("br", 1.0, 0.34),
    ];
    for (tag, side, z) in specs {
        let hip_i = joints.len() as u16;
        joints.push(j(&format!("hip_{tag}"), Some(1), [side * 0.22, 0.0, z]));
        let upper_i = joints.len() as u16;
        joints.push(j(
            &format!("upper_{tag}"),
            Some(hip_i),
            [side * 0.05, 0.0, 0.0],
        ));
        let lower_i = joints.len() as u16;
        joints.push(j(
            &format!("lower_{tag}"),
            Some(upper_i),
            [side * 0.24, 0.14, 0.0],
        ));
        joints.push(j(
            &format!("foot_{tag}"),
            Some(lower_i),
            [side * 0.16, -0.50, 0.0],
        ));
    }
    let mut s = Skeleton { joints };
    finalize_ibms(&mut s);
    s
}

fn hexapod_locomotion() -> LeggedLocomotion {
    let legs = ["fl", "fr", "ml", "mr", "bl", "br"]
        .into_iter()
        .map(|tag| LegDef {
            id: tag.into(),
            chain: LegChain::AbductTwoBone {
                hip: format!("hip_{tag}").into(),
                hip_axis: Vec3::Y,
                upper: format!("upper_{tag}").into(),
                lower: format!("lower_{tag}").into(),
                foot: format!("foot_{tag}").into(),
                toe: None,
            },
            pole: Some(Vec3::Y),
            home_offset: None,
            sole_offset: None,
            limits: Default::default(),
            state: LegState::Healthy,
        })
        .collect();
    let mut loco = LeggedLocomotion::new("chassis", legs);
    loco.model_forward = ModelForward::MinusZ;
    loco.gaits = GaitSchedule::Preset(GaitPreset::Hexapod);
    loco
}

fn joint_world(
    skeleton: &Skeleton,
    transform: Transform,
    palette: &JointPalette,
    name: &str,
) -> Vec3 {
    let idx = skeleton.joint_named(name).unwrap();
    let rest = Mat4::from_cols_array_2d(&skeleton.joints[idx].inverse_bind_matrix)
        .inverse()
        .w_axis
        .truncate();
    let model = Mat4::from_cols_array_2d(&palette.matrices[idx]).transform_point3(rest);
    Mat4::from_scale_rotation_translation(transform.scale, transform.rotation, transform.position)
        .transform_point3(model)
}

fn add_flat_ground(sim: &mut Sim, surface: Option<&str>) {
    let mut collider = Collider::new(ColliderShape::HalfSpace {});
    collider.surface = surface.map(str::to_string);
    sim.world.spawn((
        SceneName("ground".into()),
        Transform::default(),
        RigidBody {
            body_type: BodyType::Fixed,
            linear_damping: 0.0,
            angular_damping: 0.0,
        },
        collider,
    ));
}

#[test]
fn quadruped_walks_transitions_gaits_emits_footsteps_and_settles_bit_identically() {
    let dir = scratch_dir("quad_walk");
    let store = AssetStore::new(&dir);
    let skeleton = spot_quadruped_skeleton();
    let skel_hash = store
        .put(&engine_assets::skeleton::encode(&skeleton).unwrap())
        .unwrap();

    let mut sim = Sim::new(42, 1.0 / 60.0);
    sim.resources.insert(AssetsDir(dir.clone()));
    sim.scheduler_mut().add_system("physics", physics_step);
    sim.scheduler_mut().add_system("animation", animation_step);
    sim.scheduler_mut().add_system("footsteps", footsteps_step);
    add_flat_ground(&mut sim, Some("concrete"));

    let mut surfaces: BTreeMap<String, Vec<String>> = BTreeMap::new();
    surfaces.insert("concrete".into(), vec!["step_c1".into(), "step_c2".into()]);
    let footsteps: Footsteps = serde_json::from_value(serde_json::json!({
        "procedural": true,
        "surfaces": surfaces,
        "default": "concrete",
        "pace": [0.2, 4.0],
        "volume": [0.4, 0.9]
    }))
    .unwrap();

    let bot = sim.world.spawn((
        SceneName("spot".into()),
        Transform::default(),
        Animator::rest_pose(skel_hash),
        spot_quadruped_locomotion(),
        LocomotionCommand::default(),
        footsteps,
    ));

    // Phase A: Walk forward at 1.5 m/s for 90 ticks (1.5 s).
    let mut touchdowns = 0usize;
    let mut concrete_sounds = 0usize;
    for _ in 0..90 {
        {
            let mut t = sim.world.get::<&mut Transform>(bot).unwrap();
            t.position.z -= 1.5 * sim.dt;
        }
        sim.step().unwrap();
        let ev = sim.world.get::<&LocomotionEvents>(bot).unwrap();
        for fe in &ev.foot_events {
            if fe.kind == FootEventKind::Touchdown {
                touchdowns += 1;
                assert_eq!(fe.surface.as_deref(), Some("concrete"));
                assert!(
                    fe.position.y.abs() < 0.03,
                    "foot off ground: {:?}",
                    fe.position
                );
            }
        }
        if let Some(q) = sim.resources.get_mut::<SoundEventQueue>() {
            concrete_sounds += q.0.len();
            q.0.clear();
        }
    }
    assert!(
        touchdowns >= 4,
        "expected multiple footsteps during walk, got {touchdowns}"
    );
    assert_eq!(
        concrete_sounds, touchdowns,
        "every touchdown should emit a spatial sound"
    );

    // Phase B: Accelerate to 3.4 m/s (should transition to trot gait).
    for _ in 0..60 {
        {
            let mut t = sim.world.get::<&mut Transform>(bot).unwrap();
            t.position.z -= 3.4 * sim.dt;
        }
        sim.step().unwrap();
    }
    let loco = sim.world.get::<&LeggedLocomotion>(bot).unwrap();
    assert_eq!(loco.runtime.gait_index, 1, "expected trot gait at 3.4 m/s");
    drop(loco);

    // Verify all 4 feet remain finite and bone lengths preserved.
    let t = *sim.world.get::<&Transform>(bot).unwrap();
    let palette = JointPalette::clone(&sim.world.get::<&JointPalette>(bot).unwrap());
    for tag in ["fl", "fr", "bl", "br"] {
        let p_u = joint_world(&skeleton, t, &palette, &format!("upper_{tag}"));
        let p_l = joint_world(&skeleton, t, &palette, &format!("lower_{tag}"));
        let p_f = joint_world(&skeleton, t, &palette, &format!("foot_{tag}"));
        assert!(p_f.is_finite());
        let expected_len = (0.28_f32).hypot(0.13);
        assert!(((p_l - p_u).length() - expected_len).abs() < 1e-3);
        assert!(((p_f - p_l).length() - expected_len).abs() < 1e-3);
    }

    // Phase C: Stop and settle -> JointPalette becomes bit-identical tick to tick.
    for _ in 0..90 {
        sim.step().unwrap();
    }
    let p1 = JointPalette::clone(&sim.world.get::<&JointPalette>(bot).unwrap());
    sim.step().unwrap();
    let p2 = JointPalette::clone(&sim.world.get::<&JointPalette>(bot).unwrap());
    assert_eq!(
        p1, p2,
        "settled idle pose must be bit-identical for shadow caching"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn hexapod_traverses_uphill_slope_and_body_pitches_to_match() {
    let dir = scratch_dir("hex_slope");
    let store = AssetStore::new(&dir);
    let skeleton = hexapod_skeleton();
    let skel_hash = store
        .put(&engine_assets::skeleton::encode(&skeleton).unwrap())
        .unwrap();

    let mut sim = Sim::new(7, 1.0 / 60.0);
    sim.resources.insert(AssetsDir(dir.clone()));
    sim.scheduler_mut().add_system("physics", physics_step);
    sim.scheduler_mut().add_system("animation", animation_step);

    // 18-degree uphill ramp rising toward -Z.
    let slope_rad = 18.0_f32.to_radians();
    sim.world.spawn((
        SceneName("ramp".into()),
        Transform {
            position: Vec3::new(0.0, 0.0, 0.0),
            rotation: Quat::from_rotation_x(slope_rad),
            scale: Vec3::ONE,
        },
        RigidBody {
            body_type: BodyType::Fixed,
            linear_damping: 0.0,
            angular_damping: 0.0,
        },
        Collider::new(ColliderShape::HalfSpace {}),
    ));

    let hex = sim.world.spawn((
        SceneName("hex".into()),
        Transform::default(),
        Animator::rest_pose(skel_hash),
        hexapod_locomotion(),
    ));

    // Climb along the ramp surface at 2.0 m/s for 90 ticks, averaging pitch over final 20 ticks.
    let mut pitch_sum = 0.0_f32;
    for tick in 0..90 {
        {
            let mut t = sim.world.get::<&mut Transform>(hex).unwrap();
            t.position.z -= 2.0 * sim.dt;
            t.position.y = (-t.position.z) * slope_rad.tan();
        }
        sim.step().unwrap();
        if tick >= 70 {
            pitch_sum += sim
                .world
                .get::<&LeggedLocomotion>(hex)
                .unwrap()
                .runtime
                .suspension
                .pitch;
        }
    }

    let loco = sim.world.get::<&LeggedLocomotion>(hex).unwrap();
    let avg_pitch = pitch_sum / 20.0;
    assert_eq!(
        loco.runtime.gait_index, 1,
        "expected fast tripod gait at 2.0 m/s"
    );
    assert!(
        avg_pitch > 0.10,
        "chassis should pitch uphill on 18-deg ramp, got avg_pitch={avg_pitch}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn hit_impulse_rocks_chassis_while_planted_feet_stay_locked_and_damage_triggers_limp_and_collapse()
{
    let dir = scratch_dir("quad_combat");
    let store = AssetStore::new(&dir);
    let skeleton = spot_quadruped_skeleton();
    let skel_hash = store
        .put(&engine_assets::skeleton::encode(&skeleton).unwrap())
        .unwrap();

    let mut sim = Sim::new(9, 1.0 / 60.0);
    sim.resources.insert(AssetsDir(dir.clone()));
    sim.scheduler_mut().add_system("physics", physics_step);
    sim.scheduler_mut().add_system("animation", animation_step);
    add_flat_ground(&mut sim, None);

    let bot = sim.world.spawn((
        SceneName("bruiser".into()),
        Transform::default(),
        Animator::rest_pose(skel_hash),
        spot_quadruped_locomotion(),
        LocomotionCommand::default(),
        JointOverrides {
            entries: vec![engine_anim::JointOverride {
                joint: "head".into(),
                mode: OverrideMode::LookAtWorld {
                    target: Vec3::new(4.0, 1.5, -5.0),
                    local_forward: Vec3::NEG_Z,
                    local_up: Vec3::Y,
                    max_yaw: 1.4,
                    max_pitch: 0.7,
                    weight: 1.0,
                },
            }],
        },
    ));

    // Settle on flat ground.
    sim.run(10).unwrap();
    let t = *sim.world.get::<&Transform>(bot).unwrap();
    let p_before = JointPalette::clone(&sim.world.get::<&JointPalette>(bot).unwrap());
    let fl_before = joint_world(&skeleton, t, &p_before, "foot_fl");

    // Apply strong lateral shotgun impulse (+X) at chassis top.
    sim.world
        .get::<&mut LocomotionCommand>(bot)
        .unwrap()
        .apply_impulse(Vec3::new(1.8, 0.0, 0.0), Vec3::new(0.0, 0.25, 0.0));
    sim.run(6).unwrap();

    let loco = sim.world.get::<&LeggedLocomotion>(bot).unwrap();
    assert!(
        loco.runtime.suspension.sway.x.abs() > 0.03,
        "expected visible lateral sway recoil, got {:?}",
        loco.runtime.suspension.sway
    );
    drop(loco);
    let p_recoil = JointPalette::clone(&sim.world.get::<&JointPalette>(bot).unwrap());
    let fl_recoil = joint_world(&skeleton, t, &p_recoil, "foot_fl");
    assert!(
        (fl_recoil - fl_before).length() < 0.02,
        "planted foot should stay locked during chassis recoil: {fl_before} -> {fl_recoil}"
    );

    // Disable 1 leg (FL -> Detached): rig enters Limping with reduced speed_scale and asymmetric sag.
    sim.world
        .get::<&mut LeggedLocomotion>(bot)
        .unwrap()
        .set_leg_state(
            "fl",
            LegState::Disabled {
                mode: DisabledLegMode::Detached,
            },
        );
    sim.run(30).unwrap();
    let loco = sim.world.get::<&LeggedLocomotion>(bot).unwrap();
    assert_eq!(loco.runtime.stability, StabilityStatus::Limping);
    assert!(loco.runtime.speed_scale < 0.9);
    assert!(
        loco.runtime.suspension.pitch < -0.05 && loco.runtime.suspension.roll < -0.05,
        "expected sag toward front-left corner: pitch={}, roll={}",
        loco.runtime.suspension.pitch,
        loco.runtime.suspension.roll
    );
    drop(loco);

    // Disable 2 more legs (only 1 left < min_viable 2) -> Collapsed!
    {
        let mut loco = sim.world.get::<&mut LeggedLocomotion>(bot).unwrap();
        loco.set_leg_state(
            "fr",
            LegState::Disabled {
                mode: DisabledLegMode::Fold,
            },
        );
        loco.set_leg_state(
            "bl",
            LegState::Disabled {
                mode: DisabledLegMode::Drag,
            },
        );
    }
    sim.run(20).unwrap();
    let loco = sim.world.get::<&LeggedLocomotion>(bot).unwrap();
    let ev = sim.world.get::<&LocomotionEvents>(bot).unwrap();
    assert_eq!(loco.runtime.stability, StabilityStatus::Collapsed);
    assert!(ev.collapsed);
    assert!(loco.runtime.suspension.height < -0.2);

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn articulated_child_of_backend_drives_biped_without_animator_or_assets() {
    let mut sim = Sim::new(3, 1.0 / 60.0);
    sim.scheduler_mut().add_system("physics", physics_step);
    sim.scheduler_mut().add_system("animation", animation_step);
    add_flat_ground(&mut sim, None);

    // Build a 2-leg reverse-knee mech purely from ChildOf entities (no Skeleton asset!).
    let legs = ["l", "r"]
        .into_iter()
        .map(|side| LegDef {
            id: side.into(),
            chain: LegChain::TwoBone {
                upper: format!("upper_{side}").into(),
                lower: format!("lower_{side}").into(),
                foot: format!("foot_{side}").into(),
                toe: None,
            },
            pole: Some(Vec3::Z),
            home_offset: None,
            sole_offset: None,
            limits: Default::default(),
            state: LegState::Healthy,
        })
        .collect();
    let mut loco = LeggedLocomotion::new("chassis", legs);
    loco.backend = RigBackend::ArticulatedNodes;
    loco.model_forward = ModelForward::MinusZ;
    loco.gaits = GaitSchedule::Preset(GaitPreset::Biped);

    let root = sim
        .world
        .spawn((SceneName("mech".into()), Transform::default(), loco));
    sim.world.spawn((
        SceneName("mech/chassis".into()),
        Transform::default(),
        ChildOf::new("mech").at(Transform::from_position(Vec3::new(0.0, 0.90, 0.0))),
    ));
    for (side, x) in [("l", -0.22_f32), ("r", 0.22)] {
        sim.world.spawn((
            SceneName(format!("mech/upper_{side}")),
            Transform::default(),
            ChildOf::new("mech/chassis").at(Transform::from_position(Vec3::new(x, 0.0, 0.0))),
        ));
        sim.world.spawn((
            SceneName(format!("mech/lower_{side}")),
            Transform::default(),
            ChildOf::new(format!("mech/upper_{side}"))
                .at(Transform::from_position(Vec3::new(0.0, -0.45, 0.14))),
        ));
        sim.world.spawn((
            SceneName(format!("mech/foot_{side}")),
            Transform::default(),
            ChildOf::new(format!("mech/lower_{side}"))
                .at(Transform::from_position(Vec3::new(0.0, -0.45, -0.14))),
        ));
    }

    let mut steps = 0usize;
    for _ in 0..80 {
        {
            let mut t = sim.world.get::<&mut Transform>(root).unwrap();
            t.position.z -= 1.8 * sim.dt;
        }
        sim.step().unwrap();
        let ev = sim.world.get::<&LocomotionEvents>(root).unwrap();
        steps += ev
            .foot_events
            .iter()
            .filter(|e| e.kind == FootEventKind::Touchdown)
            .count();
    }
    assert!(
        steps >= 2,
        "expected articulated biped to take alternating steps, got {steps}"
    );
}

#[test]
fn attached_query_only_kinematic_hitbox_tracks_moving_limb_for_same_tick_raycast() {
    let dir = scratch_dir("attached_hitbox");
    let store = AssetStore::new(&dir);
    let skeleton = spot_quadruped_skeleton();
    let skel_hash = store
        .put(&engine_assets::skeleton::encode(&skeleton).unwrap())
        .unwrap();

    let mut sim = Sim::new(11, 1.0 / 60.0);
    sim.resources.insert(AssetsDir(dir.clone()));
    sim.scheduler_mut()
        .add_tick_start("physics", engine_physics::physics_sync);
    sim.scheduler_mut().add_system("physics", physics_step);
    sim.scheduler_mut().add_system("animation", animation_step);
    add_flat_ground(&mut sim, None);

    let bot = sim.world.spawn((
        SceneName("scout".into()),
        Transform::default(),
        Animator::rest_pose(skel_hash),
        spot_quadruped_locomotion(),
    ));

    // Weak-point hitbox attached to front-left knee (`lower_fl`), kinematic + filter = 0.
    let mut weak_col = Collider::new(ColliderShape::Sphere { radius: 0.10 });
    weak_col.membership = 8;
    weak_col.filter = 0;
    let hitbox = sim.world.spawn((
        SceneName("scout/weak_fl".into()),
        Transform::default(),
        RigidBody {
            body_type: BodyType::KinematicPositionBased,
            linear_damping: 0.0,
            angular_damping: 0.0,
        },
        weak_col,
        engine_anim::AttachedTo {
            animator: "scout".into(),
            joint: "lower_fl".into(),
            offset: Transform::default(),
        },
    ));

    // Walk forward 2 metres over 60 ticks.
    for _ in 0..60 {
        sim.world.get::<&mut Transform>(bot).unwrap().position.z -= 2.0 * sim.dt;
        sim.step().unwrap();
    }

    // Raycast directly at the knee joint's world position on the SAME tick:
    // the attached hitbox collider must be hit at that exact position!
    let t = *sim.world.get::<&Transform>(bot).unwrap();
    let palette = JointPalette::clone(&sim.world.get::<&JointPalette>(bot).unwrap());
    let knee_world = joint_world(&skeleton, t, &palette, "lower_fl");

    let physics = sim.resources.get::<engine_physics::PhysicsState>().unwrap();
    let filter = engine_physics::QueryFilter::new().mask(8);
    let hit = physics
        .cast_ray_filtered(
            knee_world + Vec3::new(-1.5, 0.0, 0.0),
            Vec3::X,
            3.0,
            &filter,
        )
        .unwrap()
        .expect("raycast must hit query-only kinematic AttachedTo hitbox on the same tick");
    assert_eq!(hit.entity, hitbox);
    assert!(
        (hit.point.y - knee_world.y).abs() < 0.12 && (hit.point.z - knee_world.z).abs() < 0.12,
        "hitbox drifted from knee: hit={:?} vs knee={:?}",
        hit.point,
        knee_world
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// A robot moved by `move_character` walks as far with a hitbox
/// `AttachedTo` a joint inside or ahead of its body as with none.
#[test]
fn a_robot_moved_as_a_character_isnt_stopped_by_its_own_attached_hitboxes() {
    let dir = scratch_dir("attached_hitbox_walk");
    let skeleton = spot_quadruped_skeleton();
    let skel_hash = AssetStore::new(&dir)
        .put(&engine_assets::skeleton::encode(&skeleton).unwrap())
        .unwrap();
    let kinematic = || RigidBody {
        body_type: BodyType::KinematicPositionBased,
        linear_damping: 0.0,
        angular_damping: 0.0,
    };
    let walked = |hitboxes: &[(&str, Vec3)]| {
        let mut sim = Sim::new(11, 1.0 / 60.0);
        sim.resources.insert(AssetsDir(dir.clone()));
        let scheduler = sim.scheduler_mut();
        scheduler.add_tick_start("physics", engine_physics::physics_sync);
        scheduler.add_system("walk", |args| {
            let bot = args.world.query::<&Animator>().iter().next().unwrap().0;
            let step = Vec3::new(0.0, -0.05, -2.0 * args.dt);
            let physics = args
                .resources
                .get_mut::<engine_physics::PhysicsState>()
                .unwrap();
            physics.move_character(bot, step)?;
            Ok(())
        });
        scheduler.add_system("physics", physics_step);
        scheduler.add_system("animation", animation_step);
        add_flat_ground(&mut sim, None);
        let mut capsule = Collider::new(ColliderShape::Capsule {
            half_height: 0.1,
            radius: 0.3,
        });
        capsule.offset = Vec3::new(0.0, 0.42, 0.0);
        let bot = sim.world.spawn((
            SceneName("scout".into()),
            Transform::default(),
            Animator::rest_pose(skel_hash.clone()),
            spot_quadruped_locomotion(),
            kinematic(),
            capsule,
        ));
        for (joint, offset) in hitboxes {
            let mut weak = Collider::new(ColliderShape::Sphere { radius: 0.12 });
            weak.membership = 8;
            weak.filter = 0;
            sim.world.spawn((
                Transform::default(),
                kinematic(),
                weak,
                engine_anim::AttachedTo {
                    animator: "scout".into(),
                    joint: (*joint).into(),
                    offset: Transform::from_position(*offset),
                },
            ));
        }
        sim.run(120).unwrap();
        let at = sim.world.get::<&Transform>(bot).unwrap().position;
        at
    };

    let alone = walked(&[]);
    assert!((alone.z + 4.0).abs() < 0.1, "{alone}");
    let armed = walked(&[
        ("lower_fl", Vec3::ZERO),
        ("lower_fr", Vec3::ZERO),
        ("hip_fl", Vec3::new(0.0, 0.0, -0.1)),
    ]);
    assert_eq!(armed, alone);

    std::fs::remove_dir_all(&dir).ok();
}
