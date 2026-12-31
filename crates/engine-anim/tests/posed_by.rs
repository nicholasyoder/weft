//! One animator per skeleton (ADR-0087), in a world built in Rust: a
//! `PosedBy` entity takes its animator's `Transform` and `JointPalette`
//! every tick, sampled once; an animator is named the way `inspect` names
//! it (its id, without a `SceneName`); and a clip or animator that isn't
//! there fails the tick with a stable code and the entity named.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use engine_anim::{animation_step, Animator, PosedBy};
use engine_assets::animation::{self, AnimationClip, JointTrack, Keyframes};
use engine_assets::skeleton::{self, Joint, Skeleton, Trs};
use engine_assets::AssetStore;
use engine_core::sim::Sim;
use engine_core::{AssetsDir, JointPalette, SceneName, Transform};
use glam::{Mat4, Quat, Vec3};

fn store(name: &str) -> (PathBuf, String, BTreeMap<String, String>) {
    let dir = std::env::temp_dir().join(format!("engine-anim-posed-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = AssetStore::new(&dir);
    let skeleton = Skeleton {
        joints: vec![Joint {
            name: None,
            parent: None,
            inverse_bind_matrix: Mat4::IDENTITY.to_cols_array_2d(),
            local_rest_transform: Trs {
                translation: [0.0; 3],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0; 3],
            },
        }],
    };
    let clip = AnimationClip {
        duration: 1.0,
        tracks: vec![JointTrack {
            joint: 0,
            translation: None,
            rotation: Some(Keyframes {
                times: vec![0.0, 1.0],
                values: vec![
                    Quat::IDENTITY.to_array(),
                    Quat::from_rotation_z(1.0).to_array(),
                ],
            }),
            scale: None,
        }],
        root_motion: None,
    };
    let skeleton = store.put(&skeleton::encode(&skeleton).unwrap()).unwrap();
    let hash = store.put(&animation::encode(&clip).unwrap()).unwrap();
    let clips = BTreeMap::from([("turn".to_string(), hash)]);
    (dir, skeleton, clips)
}

fn sim(dir: &Path) -> Sim {
    let mut sim = Sim::new(1, 1.0 / 60.0);
    sim.resources.insert(AssetsDir(dir.to_path_buf()));
    sim.scheduler_mut().add_system("animation", animation_step);
    sim
}

#[test]
fn a_posed_mesh_takes_its_animators_pose_and_place() {
    let (dir, skeleton, clips) = store("follow");
    let mut sim = sim(&dir);
    let placed = Transform {
        position: Vec3::new(2.0, 0.0, -1.0),
        rotation: Quat::from_rotation_y(0.5),
        scale: Vec3::ONE,
    };
    // No SceneName: it's named by its id, as `inspect` shows it.
    let leader = sim
        .world
        .spawn((placed, Animator::new(skeleton, clips, "turn")));
    let follower = sim.world.spawn((
        Transform::default(),
        PosedBy {
            animator: format!("{leader:?}"),
        },
    ));
    sim.run(30).unwrap();
    let palette = |e| JointPalette::clone(&sim.world.get::<&JointPalette>(e).unwrap());
    assert_eq!(palette(follower), palette(leader));
    assert_ne!(
        palette(leader).matrices[0],
        Mat4::IDENTITY.to_cols_array_2d()
    );
    assert_eq!(*sim.world.get::<&Transform>(follower).unwrap(), placed);

    // Moved before the system runs, it's followed the same tick.
    sim.world.get::<&mut Transform>(leader).unwrap().position.x = 5.0;
    sim.step().unwrap();
    assert_eq!(
        sim.world.get::<&Transform>(follower).unwrap().position.x,
        5.0
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_clip_or_animator_that_isnt_there_fails_the_tick() {
    let (dir, skeleton, clips) = store("errors");
    let mut sim = sim(&dir);
    let leader = sim.world.spawn((
        SceneName("rig".into()),
        Transform::default(),
        Animator::new(skeleton.clone(), clips.clone(), "turn"),
    ));
    // A Rust system writing a name the set doesn't have.
    sim.world.get::<&mut Animator>(leader).unwrap().clip = "run".into();
    let (system, error) = sim.step().unwrap_err();
    assert_eq!(system, "animation");
    assert_eq!(error.code, "ANIMATION_UNKNOWN_CLIP");
    assert_eq!(error.entity.as_deref(), Some("rig"));
    assert!(
        error.message.contains("no clip named 'run' (clips: turn)"),
        "{}",
        error.message
    );
    sim.world.get::<&mut Animator>(leader).unwrap().clip = "turn".into();

    // Two animators by one name: a follower can't tell which.
    sim.world.spawn((
        SceneName("rig".into()),
        Transform::default(),
        Animator::new(skeleton, clips, "turn"),
    ));
    sim.world.spawn((
        SceneName("jacket".into()),
        Transform::default(),
        PosedBy {
            animator: "rig".into(),
        },
    ));
    let (_, error) = sim.step().unwrap_err();
    assert_eq!(error.code, "ANIMATION_UNKNOWN_ANIMATOR");
    assert_eq!(error.entity.as_deref(), Some("jacket"));
    assert!(error.message.contains("more than one"), "{}", error.message);
    std::fs::remove_dir_all(&dir).ok();
}
