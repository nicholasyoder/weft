use std::collections::BTreeMap;
use std::path::PathBuf;

use engine_anim::{animation_step, Animator, AttachedTo, FootIk, FootIkLeg, JointPalette, PosedBy};
use engine_assets::animation::AnimationClip;
use engine_assets::skeleton::{Joint, Skeleton, Trs};
use engine_assets::AssetStore;
use engine_core::sim::Sim;
use engine_core::{AssetsDir, SceneName, Transform};
use engine_physics::{physics_step, BodyType, Collider, ColliderShape, RigidBody};
use glam::{Mat4, Quat, Vec3};

fn scratch_dir(tag: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("engine-anim-foot-ik-{}-{tag}", std::process::id()));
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

/// Biped with feet split forward/backward (+0.35 m and -0.35 m along +Z) to
/// mimic mid-stride double support on a slope.
fn stride_skeleton() -> Skeleton {
    let j = |parent, t| Joint {
        name: None,
        parent,
        inverse_bind_matrix: Mat4::IDENTITY.to_cols_array_2d(),
        local_rest_transform: trs(t),
    };
    let mut s = Skeleton {
        joints: vec![
            j(None, [0.0, 0.0, 0.0]),        // 0: root
            j(Some(0), [0.0, 0.90, 0.0]),    // 1: pelvis
            j(Some(1), [0.10, 0.0, 0.0]),    // 2: L hip
            j(Some(2), [0.0, -0.38, 0.25]),  // 3: L knee (forward stride)
            j(Some(3), [0.0, -0.42, 0.10]),  // 4: L ankle at z=+0.35, y=0.10
            j(Some(4), [0.0, -0.10, 0.12]),  // 5: L toe at z=+0.47, y=0.00
            j(Some(1), [-0.10, 0.0, 0.0]),   // 6: R hip
            j(Some(6), [0.0, -0.38, -0.10]), // 7: R knee (back stride)
            j(Some(7), [0.0, -0.42, -0.25]), // 8: R ankle at z=-0.35, y=0.10
            j(Some(8), [0.0, -0.10, 0.12]),  // 9: R toe at z=-0.23, y=0.00
        ],
    };
    s.joints[1].name = Some("pelvis".into());
    s.joints[4].name = Some("ankle".into());
    // Fill proper inverse bind matrices so skinning matrices reflect world poses.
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
    s
}

fn rest_positions(skeleton: &Skeleton) -> Vec<Vec3> {
    skeleton
        .joints
        .iter()
        .map(|j| {
            Mat4::from_cols_array_2d(&j.inverse_bind_matrix)
                .inverse()
                .w_axis
                .truncate()
        })
        .collect()
}

fn joint_world(transform: Transform, palette: &JointPalette, rest: &[Vec3], joint: usize) -> Vec3 {
    let local = Mat4::from_cols_array_2d(&palette.matrices[joint]).transform_point3(rest[joint]);
    Mat4::from_scale_rotation_translation(transform.scale, transform.rotation, transform.position)
        .transform_point3(local)
}

fn setup_store(tag: &str, skeleton: &Skeleton) -> (PathBuf, String, String) {
    let dir = scratch_dir(tag);
    let store = AssetStore::new(&dir);
    let skel_hash = store
        .put(&engine_assets::skeleton::encode(skeleton).unwrap())
        .unwrap();
    let clip = AnimationClip {
        duration: 1.0,
        tracks: vec![],
        root_motion: None,
    };
    let clip_hash = store
        .put(&engine_assets::animation::encode(&clip).unwrap())
        .unwrap();
    (dir, skel_hash, clip_hash)
}

fn two_legs() -> Vec<FootIkLeg> {
    vec![
        FootIkLeg {
            hip: 2,
            knee: 3,
            ankle: 4,
            toe: Some(5),
        },
        FootIkLeg {
            hip: 6,
            knee: 7,
            ankle: 8,
            toe: Some(9),
        },
    ]
}

#[test]
fn foot_ik_plants_both_feet_on_28_percent_slope_lowers_pelvis_and_settles_identically() {
    let skeleton = stride_skeleton();
    let rest = rest_positions(&skeleton);
    let (dir, skel_hash, clip_hash) = setup_store("slope", &skeleton);

    let mut sim = Sim::new(0, 1.0 / 60.0);
    sim.resources.insert(AssetsDir(dir.clone()));
    sim.scheduler_mut().add_system("physics", physics_step);
    sim.scheduler_mut().add_system("animation", animation_step);

    // 28% uphill slope rising toward +Z: plane y = 0.28 * z.
    let slope = 0.28_f32;
    let angle = slope.atan();
    let mut ramp_collider = Collider::new(ColliderShape::Box {
        half_extents: Vec3::new(10.0, 0.5, 10.0),
    });
    ramp_collider.offset = Vec3::new(0.0, -0.5, 0.0);
    sim.world.spawn((
        RigidBody {
            body_type: BodyType::Fixed,
            linear_damping: 0.0,
            angular_damping: 0.0,
        },
        ramp_collider,
        Transform {
            position: Vec3::ZERO,
            rotation: Quat::from_rotation_x(-angle),
            scale: Vec3::ONE,
        },
    ));

    // Player capsule collider at origin (excluded via `FootIk.body = "player"`).
    sim.world.spawn((
        SceneName("player".into()),
        RigidBody {
            body_type: BodyType::KinematicPositionBased,
            linear_damping: 0.0,
            angular_damping: 0.0,
        },
        Collider::new(ColliderShape::Capsule {
            half_height: 0.6,
            radius: 0.3,
        }),
        Transform::from_position(Vec3::new(0.0, 0.915, 0.0)),
    ));

    let mut clips = BTreeMap::new();
    clips.insert("idle".into(), clip_hash);
    let mut ik = FootIk::new(1, two_legs());
    ik.body = Some("player".into());

    let character = sim.world.spawn((
        SceneName("hero/body".into()),
        Transform::from_position(Vec3::ZERO),
        Animator::new(skel_hash, clips, "idle"),
        ik,
    ));
    let head = sim.world.spawn((
        SceneName("hero/head".into()),
        Transform::from_position(Vec3::ZERO),
        PosedBy {
            animator: "hero/body".into(),
        },
    ));
    // Held by the pelvis, 0.2 m behind it, and by the uphill ankle
    // (ADR-0098): both are moved by the IK.
    let hold = |joint: &str, offset| {
        (
            Transform::default(),
            AttachedTo {
                animator: "hero/body".into(),
                joint: joint.into(),
                offset: Transform::from_position(offset),
            },
        )
    };
    let behind = Vec3::new(0.0, 0.0, -0.2);
    let pack = sim.world.spawn(hold("pelvis", behind));
    let bell = sim.world.spawn(hold("ankle", Vec3::ZERO));

    // Tick 1: snaps pelvis_offset immediately and plants both feet.
    sim.step().unwrap();
    let palette1 = JointPalette::clone(&sim.world.get::<&JointPalette>(character).unwrap());
    let head_palette = JointPalette::clone(&sim.world.get::<&JointPalette>(head).unwrap());
    assert_eq!(
        palette1, head_palette,
        "PosedBy follower must receive the FootIk-adjusted JointPalette"
    );

    let ik_state = FootIk::clone(&sim.world.get::<&FootIk>(character).unwrap());
    let pelvis_drop = ik_state.pelvis_offset.expect("pelvis_offset initialized");
    assert!(
        pelvis_drop < -0.08 && pelvis_drop > -0.14,
        "expected pelvis drop ~-0.095 m on 28% slope, got {pelvis_drop}"
    );

    // What it holds is on the pose as the IK left it, the same tick.
    let at = |e| sim.world.get::<&Transform>(e).unwrap().position;
    let figure = *sim.world.get::<&Transform>(character).unwrap();
    let pelvis = joint_world(figure, &palette1, &rest, 1);
    assert!((pelvis.y - (0.90 + pelvis_drop)).abs() < 1e-5, "{pelvis}");
    assert!(at(pack).distance(pelvis + behind) < 1e-5, "{}", at(pack));
    let ankle = joint_world(figure, &palette1, &rest, 4);
    assert!(at(bell).distance(ankle) < 1e-5, "{} {ankle}", at(bell));
    assert!((ankle.y - 0.10).abs() > 0.02, "the IK moved it: {ankle}");

    let t = *sim.world.get::<&Transform>(character).unwrap();
    for (label, toe_idx) in [("uphill L toe", 5), ("downhill R toe", 9)] {
        let p = joint_world(t, &palette1, &rest, toe_idx);
        let ground_y = slope * p.z;
        let err = p.y - ground_y;
        assert!(
            err.abs() < 0.005,
            "{label} missed slope plane y={ground_y:.4} by {err:.4} m (pos={p})"
        );
    }

    // Standing still on subsequent ticks: pose must remain bit-identical (ADR-0092).
    sim.step().unwrap();
    let palette2 = JointPalette::clone(&sim.world.get::<&JointPalette>(character).unwrap());
    assert_eq!(palette1, palette2, "standing pose drifted between ticks");

    // Lift character into the air (jumping, 0.5 m above ground): pelvis eases back to 0.
    sim.world
        .get::<&mut Transform>(character)
        .unwrap()
        .position
        .y = 0.5;
    for _ in 0..45 {
        sim.step().unwrap();
    }
    let air_offset = sim.world.get::<&FootIk>(character).unwrap().pelvis_offset;
    assert_eq!(
        air_offset,
        Some(0.0),
        "airborne character should relax pelvis_offset to 0"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn bad_foot_ik_topology_or_unknown_body_fails_with_structured_error() {
    let skeleton = stride_skeleton();
    let (dir, skel_hash, clip_hash) = setup_store("errors", &skeleton);

    // 1. Invalid skeleton joint index fails with ANIMATION_INVALID_FOOT_IK even without physics.
    let mut sim = Sim::new(0, 1.0 / 60.0);
    sim.resources.insert(AssetsDir(dir.clone()));
    sim.scheduler_mut().add_system("animation", animation_step);
    let mut clips = BTreeMap::new();
    clips.insert("idle".into(), clip_hash.clone());
    sim.world.spawn((
        SceneName("broken".into()),
        Transform::default(),
        Animator::new(skel_hash.clone(), clips.clone(), "idle"),
        FootIk::new(
            1,
            vec![FootIkLeg {
                hip: 2,
                knee: 3,
                ankle: 99,
                toe: None,
            }],
        ),
    ));
    let (_, err) = sim.step().unwrap_err();
    assert_eq!(err.code, "ANIMATION_INVALID_FOOT_IK", "{err:?}");
    assert_eq!(err.entity.as_deref(), Some("broken"));

    // 2. Missing body entity fails with ANIMATION_UNKNOWN_BODY.
    let mut sim = Sim::new(0, 1.0 / 60.0);
    sim.resources.insert(AssetsDir(dir.clone()));
    sim.scheduler_mut().add_system("physics", physics_step);
    sim.scheduler_mut().add_system("animation", animation_step);
    let mut ik = FootIk::new(1, two_legs());
    ik.body = Some("ghost".into());
    sim.world.spawn((
        SceneName("hero".into()),
        Transform::default(),
        Animator::new(skel_hash, clips, "idle"),
        ik,
    ));
    let (_, err) = sim.step().unwrap_err();
    assert_eq!(err.code, "ANIMATION_UNKNOWN_BODY", "{err:?}");
    assert_eq!(err.entity.as_deref(), Some("hero"));

    std::fs::remove_dir_all(&dir).ok();
}

/// Leaving the ground (ADR-0100), the legs let go of it over `air_fade` from
/// where it had them, whatever the ground does under them then, and take
/// it up again the same way on landing: the pose has no jump, the legs in
/// the air are the clip's bit for bit, and landed they're where they were.
#[test]
fn airborne_the_legs_fade_to_the_clips_own_and_back() {
    let skeleton = stride_skeleton();
    let rest = rest_positions(&skeleton);
    let (dir, skel_hash, clip_hash) = setup_store("air", &skeleton);
    let mut sim = Sim::new(0, 1.0 / 60.0);
    sim.resources.insert(AssetsDir(dir.clone()));
    sim.scheduler_mut().add_system("physics", physics_step);
    sim.scheduler_mut().add_system("animation", animation_step);
    let mut slope = Collider::new(ColliderShape::Box {
        half_extents: Vec3::new(10.0, 0.5, 10.0),
    });
    slope.offset = Vec3::new(0.0, -0.5, 0.0);
    sim.world.spawn((
        RigidBody {
            body_type: BodyType::Fixed,
            linear_damping: 0.0,
            angular_damping: 0.0,
        },
        slope,
        Transform {
            rotation: Quat::from_rotation_x(-0.28_f32.atan()),
            ..Transform::default()
        },
    ));
    let clips = BTreeMap::from([("idle".to_string(), clip_hash)]);
    let figure = |ik: Option<FootIk>, sim: &mut Sim, x: f32| {
        let e = sim.world.spawn((
            SceneName(format!("figure{x}")),
            Transform::from_position(Vec3::X * x),
            Animator::new(skel_hash.clone(), clips.clone(), "idle"),
        ));
        if let Some(ik) = ik {
            sim.world.insert_one(e, ik).unwrap();
        }
        e
    };
    let hero = figure(Some(FootIk::new(1, two_legs())), &mut sim, 0.0);
    let plain = figure(None, &mut sim, 0.0);
    let palette = |sim: &Sim, e| JointPalette::clone(&sim.world.get::<&JointPalette>(e).unwrap());
    let feet = |sim: &Sim| {
        let p = palette(sim, hero);
        let t = *sim.world.get::<&Transform>(hero).unwrap();
        [4, 8].map(|j| joint_world(t, &p, &rest, j).y)
    };
    sim.run(30).unwrap();
    let (stood, planted) = (palette(&sim, hero), feet(&sim));
    assert_ne!(stood, palette(&sim, plain), "the slope moves the legs");

    let fly = |sim: &mut Sim, airborne: bool| {
        sim.world.get::<&mut FootIk>(hero).unwrap().airborne = airborne;
    };
    let mut last = planted;
    let mut step = |sim: &mut Sim, y: f32| {
        for e in [hero, plain] {
            sim.world.get::<&mut Transform>(e).unwrap().position.y = y;
        }
        sim.step().unwrap();
        let now = feet(sim);
        for i in 0..2 {
            let by = (now[i] - last[i]).abs();
            // The figure's own 4.7 cm, and the fade's share.
            assert!(
                by < 0.047 + 0.025,
                "foot {i} jumped {by} m at y {y}: {now:?}"
            );
        }
        last = now;
    };
    // Up at 2.8 m/s, the way a 0.4 m jump leaves.
    fly(&mut sim, true);
    for t in 1..=20 {
        step(&mut sim, t as f32 * 2.8 / 60.0);
        if t == 9 {
            let let_go = sim.world.get::<&FootIk>(hero).unwrap().let_go;
            assert!((let_go - 1.0).abs() < 1e-4, "let go in 0.15 s: {let_go}");
        }
    }
    for t in 20..=40 {
        step(&mut sim, t as f32 * 2.8 / 60.0);
    }
    assert_eq!(palette(&sim, hero), palette(&sim, plain), "the clip's own");
    // Down, and the ground's again.
    for t in (0..40).rev() {
        step(&mut sim, t as f32 * 2.8 / 60.0);
    }
    fly(&mut sim, false);
    for _ in 0..60 {
        step(&mut sim, 0.0);
    }
    let landed = feet(&sim);
    for i in 0..2 {
        assert!(
            (landed[i] - planted[i]).abs() < 1e-3,
            "{landed:?} {planted:?}"
        );
    }
    let ik = FootIk::clone(&sim.world.get::<&FootIk>(hero).unwrap());
    assert_eq!((ik.let_go, ik.left.len()), (0.0, 0));
    std::fs::remove_dir_all(&dir).ok();
}
