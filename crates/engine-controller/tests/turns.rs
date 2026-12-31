//! Turning (ADR-0096): on the spot, by clips whose own turn carries the
//! facing round to where the camera looks, and while carried, about the
//! foot the figure stands on. Made-up clips on a one-joint skeleton: an
//! idle, a walk (1.4 m in a second), and turns of 90 and 180 degrees, a
//! second each. The real clips are `games/hiker/tests/turns.rs`.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use engine_anim::{animation_step, Animator, MovedBy, RootMotion};
use engine_assets::animation::{self, AnimationClip, JointTrack, Keyframes};
use engine_assets::skeleton::{self, Joint, Skeleton, Trs};
use engine_assets::AssetStore;
use engine_controller::{
    third_person_camera_system, third_person_system, Gait, Locomotion, ThirdPerson,
    ThirdPersonCamera,
};
use engine_core::scheduler::SystemError;
use engine_core::sim::Sim;
use engine_core::{AssetsDir, Camera, Input, KeyCode, SceneName, Transform};
use engine_physics::{physics_step, physics_sync, BodyType, Collider, ColliderShape, RigidBody};
use glam::{Mat4, Quat, Vec3};
use serde_json::json;

const DT: f32 = 1.0 / 60.0;

/// Stores the skeleton and clips, giving the `Animator`'s JSON for them.
fn animator() -> (&'static Path, serde_json::Value) {
    static STORE: OnceLock<(PathBuf, serde_json::Value)> = OnceLock::new();
    let (dir, animator) = STORE.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("engine-turns-{}", std::process::id()));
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
        // The root `metres` along +Z and `degrees` round, evenly over a
        // second.
        let clip = |metres: f32, degrees: f32| {
            let times: Vec<f32> = (0..=10).map(|k| k as f32 / 10.0).collect();
            let mut clip = AnimationClip {
                duration: 1.0,
                tracks: vec![JointTrack {
                    joint: 0,
                    translation: Some(Keyframes {
                        times: times.clone(),
                        values: times.iter().map(|t| [0.0, 0.0, metres * t]).collect(),
                    }),
                    rotation: Some(Keyframes {
                        times: times.clone(),
                        values: times
                            .iter()
                            .map(|t| Quat::from_rotation_y(degrees.to_radians() * t).to_array())
                            .collect(),
                    }),
                    scale: None,
                }],
                root_motion: None,
            };
            clip.root_motion = animation::RootMotion::extract(&clip, &skeleton);
            store.put(&animation::encode(&clip).unwrap()).unwrap()
        };
        let animator = json!({
            "skeleton": store.put(&skeleton::encode(&skeleton).unwrap()).unwrap(),
            "clip": "idle",
            "root_motion": "controller",
            "clips": {
                "idle": clip(0.0, 0.0),
                "walk": clip(1.4, 0.0),
                "run": clip(3.5, 0.0),
                "l90": clip(0.0, 90.0),
                "r90": clip(0.0, -90.0),
                "l180": clip(0.0, 180.0),
                "r180": clip(0.0, -180.0),
            },
        });
        (dir, animator)
    });
    (dir, animator.clone())
}

struct World {
    sim: Sim,
    body: hecs::Entity,
    figure: hecs::Entity,
    camera: hecs::Entity,
}

impl World {
    /// A body on flat ground carrying a figure with `locomotion`, facing
    /// the way the camera looks.
    fn new(locomotion: serde_json::Value) -> Self {
        let (assets, animator) = animator();
        let mut sim = Sim::new(1, DT);
        sim.scheduler_mut()
            .add_tick_start("physics", physics_sync)
            .add_system("third_person", third_person_system)
            .add_system("physics", physics_step)
            .add_system("animation", animation_step)
            .add_system("third_person_camera", third_person_camera_system);
        sim.resources.insert(AssetsDir(assets.to_path_buf()));
        sim.world.spawn((
            RigidBody {
                body_type: BodyType::Fixed,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            Collider::new(ColliderShape::HalfSpace {}),
            Transform::default(),
        ));
        let animator: Animator = serde_json::from_value(animator).unwrap();
        let locomotion: Locomotion = serde_json::from_value(locomotion).unwrap();
        let figure = sim.world.spawn((
            SceneName("figure".into()),
            Transform::default(),
            animator,
            locomotion,
        ));
        let tp: ThirdPerson =
            serde_json::from_value(json!({"model": "figure", "model_offset": [0.0, -0.915, 0.0]}))
                .unwrap();
        let body = sim.world.spawn((
            SceneName("player".into()),
            Transform::from_position(Vec3::Y * 0.933),
            RigidBody {
                body_type: BodyType::KinematicPositionBased,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            Collider::new(ColliderShape::Capsule {
                half_height: 0.6,
                radius: 0.3,
            }),
            tp,
            MovedBy {
                animator: "figure".into(),
            },
        ));
        let camera: Camera = serde_json::from_value(json!({"target": [0.0, 0.0, -1.0]})).unwrap();
        let camera = sim
            .world
            .spawn((Transform::default(), camera, ThirdPersonCamera::default()));
        Self {
            sim,
            body,
            figure,
            camera,
        }
    }

    /// With every turn clip named.
    fn turning() -> Self {
        Self::new(turns())
    }

    fn look(&mut self, degrees: f32) {
        let mut rig = self
            .sim
            .world
            .get::<&mut ThirdPersonCamera>(self.camera)
            .unwrap();
        rig.yaw = degrees.to_radians();
    }

    fn hold(&mut self, keys: &[KeyCode]) {
        let mut input = Input::default();
        for &key in keys {
            input.set_held(key, true);
        }
        self.sim.resources.insert(input);
    }

    fn run(&mut self, ticks: u64) {
        self.sim.run(ticks).unwrap();
    }

    fn fails(&mut self) -> SystemError {
        self.sim.step().unwrap_err().1
    }

    fn facing(&self) -> f32 {
        let tp = self.sim.world.get::<&ThirdPerson>(self.body).unwrap();
        tp.facing.to_degrees()
    }

    fn gait(&self) -> Gait {
        let l = self.sim.world.get::<&Locomotion>(self.figure).unwrap();
        l.gait
    }

    /// Steps `ticks`, giving the gaits it went through and the most the
    /// facing turned in one tick, degrees.
    fn watch(&mut self, ticks: u64) -> (Vec<Gait>, f32) {
        let mut gaits = vec![self.gait()];
        let mut most = 0.0f32;
        for _ in 0..ticks {
            let before = self.facing();
            self.run(1);
            let turned = (self.facing() - before + 180.0).rem_euclid(360.0) - 180.0;
            most = most.max(turned.abs());
            if gaits.last() != Some(&self.gait()) {
                gaits.push(self.gait());
            }
        }
        (gaits, most)
    }
}

fn turns() -> serde_json::Value {
    json!({
        "turn_left_90": "l90", "turn_right_90": "r90",
        "turn_left_180": "l180", "turn_right_180": "r180",
    })
}

/// Each way and each clip: the turn ends facing where the camera looks,
/// carried evenly by the clip, and hands over to the idle.
#[test]
fn standing_it_turns_to_where_the_camera_looks_by_the_clips_own_turn() {
    use Gait::*;
    for (look, turn) in [
        (90.0, TurnLeft90),
        (-90.0, TurnRight90),
        (175.0, TurnLeft180),
        (-175.0, TurnRight180),
        // Scaled down and up: the 90s from 60 to 135 degrees.
        (61.0, TurnLeft90),
        (-134.0, TurnRight90),
        (136.0, TurnLeft180),
    ] {
        let mut world = World::turning();
        world.run(5);
        world.look(look);
        let (gaits, most) = world.watch(120);
        assert_eq!(gaits, [Idle, turn, Idle], "{look}");
        let facing = world.facing();
        assert!((facing - look).abs() < 0.5, "{look}: faces {facing}");
        // The rigid spin is 8.6 degrees a tick, a 180 played evenly 3.
        assert!(most < 5.0, "{look}: {most} degrees in a tick");
        // The figure faces there too (a +Z model, half a turn round).
        let at = *world.sim.world.get::<&Transform>(world.figure).unwrap();
        let ahead = Quat::from_rotation_y(facing.to_radians()) * Vec3::NEG_Z;
        assert!((at.rotation * Vec3::Z).dot(ahead) > 0.9999, "{at:?}");
        // At rest, exactly.
        world.run(1);
        assert_eq!(world.facing(), facing);
    }
}

#[test]
fn it_waits_past_the_threshold_for_the_delay() {
    let mut world = World::turning();
    world.look(59.0);
    assert_eq!(world.watch(60).0, [Gait::Idle]);
    assert_eq!(world.facing(), 0.0);
    // Off for less than the 0.2 s: nothing; and the wait starts over.
    for _ in 0..3 {
        world.look(80.0);
        assert_eq!(world.watch(10).0, [Gait::Idle]);
        world.look(0.0);
        assert_eq!(world.watch(2).0, [Gait::Idle]);
    }
    // One sweep past the 90s is one turn, a 180.
    for tick in 0..=17 {
        world.look(tick as f32 * 10.0);
        world.run(1);
    }
    assert_eq!(
        world.watch(100).0,
        [Gait::Idle, Gait::TurnLeft180, Gait::Idle],
        "chosen once the camera has swept"
    );

    // The threshold and the delay are the scene's.
    let mut eager = turns();
    eager["turn_threshold"] = json!(0.3);
    eager["turn_delay"] = json!(0.0);
    let mut world = World::new(eager);
    world.look(20.0);
    world.run(1);
    assert_eq!(world.gait(), Gait::TurnLeft90);
    world.run(80);
    assert!((world.facing() - 20.0).abs() < 0.5, "{}", world.facing());
}

/// The camera moved on mid-turn: the turn lands on where it looks now if
/// the clip can, and a further turn follows if it can't.
#[test]
fn a_camera_that_keeps_turning_is_followed() {
    use Gait::*;
    let mut world = World::turning();
    world.look(80.0);
    world.run(30);
    assert_eq!(world.gait(), TurnLeft90);
    world.look(110.0);
    assert_eq!(world.watch(80).0, [TurnLeft90, Idle]);
    assert!((world.facing() - 110.0).abs() < 0.5, "{}", world.facing());

    let mut world = World::turning();
    world.look(90.0);
    world.run(50);
    world.look(-150.0);
    let (gaits, most) = world.watch(200);
    assert_eq!(
        gaits,
        [TurnLeft90, TurnLeft90, Idle][1..],
        "one more, then rest"
    );
    assert!(most < 4.6, "{most}");
    assert!((world.facing() + 150.0).abs() < 0.5, "{}", world.facing());

    // Swung back: it doesn't turn past.
    let mut world = World::turning();
    world.look(90.0);
    world.run(40);
    let part = world.facing();
    world.look(part);
    world.run(80);
    assert_eq!(world.gait(), Idle);
    assert!((world.facing() - part).abs() < 0.5, "{}", world.facing());
}

#[test]
fn walking_off_mid_turn_takes_over_at_once() {
    let mut world = World::turning();
    world.look(90.0);
    world.run(40);
    assert_eq!(world.gait(), Gait::TurnLeft90);
    world.hold(&[KeyCode::W]);
    world.run(1);
    assert_eq!(world.gait(), Gait::Walk);
    world.run(60);
    assert!((world.facing() - 90.0).abs() < 1e-3, "{}", world.facing());
    let at = *world.sim.world.get::<&Transform>(world.body).unwrap();
    assert!(at.position.x < -0.8, "{at:?}");
    // And letting go, it stands: no turn is left over.
    world.hold(&[]);
    assert_eq!(world.watch(60).0, [Gait::Walk, Gait::Idle]);
}

/// Asked to go into a wall behind it, it turns to it by the clip too,
/// rather than spinning in the idle.
#[test]
fn blocked_it_turns_by_the_clips_as_well() {
    let mut world = World::turning();
    world.sim.world.spawn((
        RigidBody {
            body_type: BodyType::Fixed,
            linear_damping: 0.0,
            angular_damping: 0.0,
        },
        Collider::new(ColliderShape::Box {
            half_extents: Vec3::new(5.0, 2.0, 0.5),
        }),
        Transform::from_position(Vec3::Z * 0.85),
    ));
    world.run(2);
    world.hold(&[KeyCode::S]);
    let (gaits, most) = world.watch(120);
    assert_eq!(gaits.len(), 3, "{gaits:?}");
    assert!(gaits[1].turning().is_some(), "{gaits:?}");
    assert!(most < 4.6, "{most}");
    assert!(
        (world.facing().abs() - 180.0).abs() < 0.5,
        "{}",
        world.facing()
    );
}

/// Without turn clips nothing changes: it stands as it is while the
/// camera orbits. Nor does it turn with no store to play them from.
#[test]
fn without_clips_or_a_store_it_stands_as_it_is() {
    let mut world = World::new(json!({}));
    world.look(170.0);
    assert_eq!(world.watch(60), (vec![Gait::Idle], 0.0));
    let mut world = World::turning();
    world.sim.resources.remove::<AssetsDir>();
    world.look(170.0);
    assert_eq!(world.watch(60), (vec![Gait::Idle], 0.0));
}

#[test]
fn a_clip_that_cannot_turn_it_fails_naming_the_figure() {
    // Named for the other way.
    let mut world = World::new(json!({"turn_left_90": "r90"}));
    world.look(90.0);
    world.run(11);
    let err = world.fails();
    assert_eq!(err.code, "CONTROLLER_TURN_CLIP", "{err:?}");
    assert_eq!(err.entity.as_deref(), Some("figure"));
    assert!(err.message.contains("'r90'"), "{}", err.message);

    // Its turn not left for the controller.
    let mut world = World::turning();
    let mut animator = world.sim.world.get::<&mut Animator>(world.figure).unwrap();
    animator.root_motion = engine_anim::RootMotionMode::Off;
    drop(animator);
    world.sim.world.remove_one::<MovedBy>(world.body).unwrap();
    let err = world.fails();
    assert_eq!(err.code, "CONTROLLER_TURN_CLIP", "{err:?}");
    assert!(err.message.contains("root_motion"), "{}", err.message);

    // Not in the Animator's set.
    let mut world = World::new(json!({"turn_left_90": "spin"}));
    let err = world.fails();
    assert_eq!(err.code, "ANIMATION_UNKNOWN_CLIP", "{err:?}");
}

/// A carried body steered off its clips' way turns about the foot it
/// stands on, which stays where it is; with none down, about itself.
#[test]
fn a_carried_body_turns_about_its_planted_foot() {
    for pivot in [Some(Vec3::new(0.1, 0.0, -0.3)), None] {
        let mut world = World::new(json!({}));
        world.run(5);
        // Only the controller and physics from here: the clips' motion is
        // written by hand, a figure standing on one foot and still.
        let mut sim = std::mem::replace(&mut world.sim, Sim::new(1, DT));
        let mut bare = Sim::new(1, DT);
        bare.scheduler_mut()
            .add_tick_start("physics", physics_sync)
            .add_system("third_person", third_person_system)
            .add_system("physics", physics_step);
        std::mem::swap(&mut bare.world, &mut sim.world);
        world.sim = bare;
        world.run(2);
        world.hold(&[KeyCode::A]);
        let at = |world: &World| {
            world
                .sim
                .world
                .get::<&Transform>(world.body)
                .unwrap()
                .position
        };
        let start = at(&world);
        let mut foot = pivot;
        for _ in 0..8 {
            let was = (at(&world), world.facing());
            let motion = RootMotion {
                pivot: foot,
                ..RootMotion::default()
            };
            world.sim.world.insert_one(world.figure, motion).unwrap();
            world.run(1);
            let turned = Quat::from_rotation_y((world.facing() - was.1).to_radians());
            // The foot goes round with the figure, and stays put.
            if let Some(f) = foot {
                let now = turned * f;
                let slid = (at(&world) + now - was.0 - f).with_y(0.0).length();
                assert!(slid < 1e-3, "slid {slid}");
                foot = Some(now);
            }
        }
        assert!(world.facing() > 60.0, "{}", world.facing());
        let moved = (at(&world) - start).with_y(0.0).length();
        assert_eq!(moved > 0.2, pivot.is_some(), "moved {moved}");
    }
}
