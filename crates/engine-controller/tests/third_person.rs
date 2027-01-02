//! The third-person controller and camera (ADR-0090) driven tick by tick
//! on their own, with physics and no scene: the body stands from its
//! first tick, moves relative to the camera and faces its way, runs in
//! any direction, reports what got through against a wall, and comes to
//! rest exactly; its model is placed on it and its gait chosen; the
//! camera orbits behind, is pulled in at once by what's between it and
//! the body, eases back out and eases its zoom.

use std::f32::consts::FRAC_PI_2;

use engine_anim::Animator;
use engine_controller::{
    third_person_camera_system, third_person_system, Gait, Locomotion, ModelForward, ThirdPerson,
    ThirdPersonCamera,
};
use engine_core::sim::Sim;
use engine_core::{Camera, Input, KeyCode, SceneName, Transform};
use engine_physics::{physics_step, physics_sync, BodyType, Collider, ColliderShape, RigidBody};
use glam::{Quat, Vec2, Vec3};

const DT: f32 = 1.0 / 60.0;
/// Capsule centre above the ground it stands on: half-height 0.6 plus
/// radius 0.3, plus rapier's skin.
const STANDING: f32 = 0.918;

fn fixed(sim: &mut Sim, shape: ColliderShape, at: Vec3) -> hecs::Entity {
    sim.world.spawn((
        RigidBody {
            body_type: BodyType::Fixed,
            linear_damping: 0.0,
            angular_damping: 0.0,
        },
        Collider::new(shape),
        Transform::from_position(at),
    ))
}

struct World {
    sim: Sim,
    body: hecs::Entity,
    camera: hecs::Entity,
}

impl World {
    /// Half-space ground at y = 0, a body a centimetre and a half over it
    /// at the origin, and a camera.
    fn new(body: ThirdPerson, rig: ThirdPersonCamera) -> Self {
        let mut sim = Sim::new(1, DT);
        sim.scheduler_mut()
            .add_tick_start("physics", physics_sync)
            .add_system("third_person", third_person_system)
            .add_system("physics", physics_step)
            .add_system("third_person_camera", third_person_camera_system);
        fixed(&mut sim, ColliderShape::HalfSpace {}, Vec3::ZERO);
        let body = sim.world.spawn((
            Transform::from_position(Vec3::Y * (STANDING + 0.015)),
            RigidBody {
                body_type: BodyType::KinematicPositionBased,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            Collider::new(ColliderShape::Capsule {
                half_height: 0.6,
                radius: 0.3,
            }),
            body,
        ));
        let camera: Camera = serde_json::from_str(r#"{"target": [0.0, 0.0, -1.0]}"#).unwrap();
        let camera = sim.world.spawn((Transform::default(), camera, rig));
        Self { sim, body, camera }
    }

    fn plain() -> Self {
        Self::new(
            ThirdPerson {
                model_forward: ModelForward::MinusZ,
                ..ThirdPerson::default()
            },
            ThirdPersonCamera::default(),
        )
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

    fn at(&self) -> Transform {
        *self.sim.world.get::<&Transform>(self.body).unwrap()
    }

    fn tp(&self) -> ThirdPerson {
        (*self.sim.world.get::<&ThirdPerson>(self.body).unwrap()).clone()
    }

    fn rig(&self) -> ThirdPersonCamera {
        *self
            .sim
            .world
            .get::<&ThirdPersonCamera>(self.camera)
            .unwrap()
    }

    fn eye(&self) -> (Vec3, Vec3) {
        let t = *self.sim.world.get::<&Transform>(self.camera).unwrap();
        let c = *self.sim.world.get::<&Camera>(self.camera).unwrap();
        (t.position, c.target)
    }

    fn turn_view(&mut self, yaw: f32) {
        self.sim
            .world
            .get::<&mut ThirdPersonCamera>(self.camera)
            .unwrap()
            .yaw = yaw;
    }
}

/// hiker P19: a body placed just over the ground stands from its first
/// tick, so the first tick of holding W accelerates at the ground's rate.
#[test]
fn a_body_placed_just_over_the_ground_stands_from_its_first_tick() {
    let mut world = World::plain();
    world.hold(&[KeyCode::W]);
    world.run(1);
    let tp = world.tp();
    assert!((tp.wish.length() - 8.0 * DT).abs() < 1e-5, "{}", tp.wish);
}

#[test]
fn it_moves_relative_to_the_camera_and_faces_its_way() {
    let mut world = World::plain();
    // The view turned a quarter left: forward is −X.
    world.turn_view(FRAC_PI_2);
    world.hold(&[KeyCode::W]);
    world.run(60);
    let at = world.at();
    assert!(at.position.x < -0.9 && at.position.z.abs() < 1e-3, "{at:?}");
    // The body (its mesh facing −Z) turned to face −X.
    let facing = at.rotation * Vec3::NEG_Z;
    assert!(facing.dot(Vec3::NEG_X) > 0.999, "{facing}");
    let tp = world.tp();
    assert!(
        (tp.velocity - Vec2::new(-1.4, 0.0)).length() < 1e-3,
        "{}",
        tp.velocity
    );
    assert_eq!(world.rig().yaw, FRAC_PI_2, "moving doesn't turn the view");
}

/// hiker P14: Shift runs whichever way the body is asked to go: it faces
/// its way, so every way is forward.
#[test]
fn it_runs_in_any_direction() {
    for keys in [
        [KeyCode::W, KeyCode::LeftShift],
        [KeyCode::S, KeyCode::LeftShift],
        [KeyCode::A, KeyCode::LeftShift],
    ] {
        let mut world = World::plain();
        world.hold(&keys);
        world.run(60);
        let tp = world.tp();
        assert!(tp.running);
        assert!(
            (tp.velocity.length() - 3.5).abs() < 1e-3,
            "{keys:?}: {}",
            tp.velocity
        );
        let ahead = world.at().rotation * Vec3::NEG_Z;
        let going = Vec3::new(tp.velocity.x, 0.0, tp.velocity.y).normalize();
        assert!(
            ahead.dot(going) > 0.999,
            "{keys:?}: faces {ahead}, goes {going}"
        );
    }
}

/// Another's hitbox with `filter = 0` isn't in the way: the body walks
/// through it at full speed, never blocked.
#[test]
fn a_hitbox_that_touches_nothing_doesnt_block_the_way() {
    let mut world = World::plain();
    let hitbox = fixed(
        &mut world.sim,
        ColliderShape::Box {
            half_extents: Vec3::new(5.0, 2.0, 0.5),
        },
        Vec3::new(0.0, 2.0, -1.5),
    );
    {
        let mut collider = world.sim.world.get::<&mut Collider>(hitbox).unwrap();
        (collider.membership, collider.filter) = (8, 0);
    }
    world.hold(&[KeyCode::W]);
    for tick in 0..120 {
        world.run(1);
        assert!(!world.tp().blocked, "tick {tick}: {:?}", world.at());
    }
    assert!(world.at().position.z < -2.5, "{:?}", world.at());
}

/// hiker P14: `velocity` is what got through. Walking into a wall it's
/// zero, and the way is blocked; along it at a glance, it slides and
/// isn't.
#[test]
fn against_a_wall_velocity_is_what_got_through_and_the_way_is_blocked() {
    let mut world = World::plain();
    // A wall across −Z, its face at z = −1.
    fixed(
        &mut world.sim,
        ColliderShape::Box {
            half_extents: Vec3::new(5.0, 2.0, 0.5),
        },
        Vec3::new(0.0, 2.0, -1.5),
    );
    world.hold(&[KeyCode::W]);
    world.run(90);
    let tp = world.tp();
    assert!(tp.velocity.length() < 1e-2, "{}", tp.velocity);
    assert!(tp.wish.length() > 1.3, "still asking: {}", tp.wish);
    assert!(tp.blocked);
    assert!(world.at().position.z > -0.75, "{:?}", world.at());
    // Half right along it: it slides, and isn't blocked.
    world.hold(&[KeyCode::W, KeyCode::D]);
    world.run(30);
    let tp = world.tp();
    assert!(!tp.blocked);
    assert!(tp.velocity.x > 0.5, "{}", tp.velocity);
}

#[test]
fn letting_go_it_and_the_camera_come_to_rest_exactly() {
    let mut world = World::plain();
    world.hold(&[KeyCode::W, KeyCode::D]);
    world.run(60);
    world.hold(&[]);
    world.run(60);
    let (at, eye, rig) = (world.at(), world.eye(), world.rig());
    for tick in 0..300 {
        world.run(1);
        assert_eq!(world.at(), at, "body, {tick} ticks after resting");
        assert_eq!(world.eye(), eye, "camera, {tick} ticks after resting");
        assert_eq!(world.rig(), rig, "rig, {tick} ticks after resting");
    }
    assert!((at.position.y - STANDING).abs() < 2e-3, "{at:?}");
}

#[test]
fn the_camera_sits_behind_and_right_of_the_pivot_looking_ahead() {
    let mut world = World::plain();
    world.run(2);
    let rig = world.rig();
    let pivot = world.at().position + Vec3::Y * rig.pivot;
    let (eye, target) = world.eye();
    let back = eye - pivot;
    // Yaw 0 looks down −Z: behind is +Z, right is +X; pitched down 0.2.
    let boom = (3.0f32 * 3.0 + 0.4 * 0.4).sqrt();
    assert!((back.length() - boom).abs() < 1e-4, "{back}");
    assert!(
        (back.x - 0.4).abs() < 1e-5 && back.z > 2.9 && back.y > 0.5,
        "{back}"
    );
    assert!((target - eye).normalize().dot(rig.forward()) > 0.99);
}

/// hiker P11, P18: a wall between the body and the camera pulls it in at
/// once, to a sphere's width short of it; gone, the camera eases back
/// out rather than snapping.
#[test]
fn what_comes_between_pulls_the_camera_in_at_once_and_it_eases_back_out() {
    let mut world = World::plain();
    world.run(2);
    let rig = world.rig();
    let boom = (3.0f32 * 3.0 + 0.4 * 0.4).sqrt();
    // A wall behind the body, its face 1.5 m behind the pivot along +Z.
    let wall = fixed(
        &mut world.sim,
        ColliderShape::Box {
            half_extents: Vec3::new(5.0, 5.0, 0.5),
        },
        Vec3::new(0.0, 0.0, 2.0),
    );
    world.run(1);
    let pivot = world.at().position + Vec3::Y * rig.pivot;
    let reach = (world.eye().0 - pivot).length();
    // Along the boom, the sphere's centre stops its radius short of the
    // face (z = 1.5): the boom's z share is 3/boom·cos(pitch).
    assert!(reach < 1.6 && reach > 1.0, "pulled in to {reach}");
    assert!(world.eye().0.z < 1.5 - 0.19, "{}", world.eye().0);
    world.sim.world.despawn(wall).unwrap();
    world.run(1);
    let first = (world.eye().0 - pivot).length();
    assert!(first > reach && first < reach + 0.3, "{reach} -> {first}");
    world.run(30);
    let half = (world.eye().0 - pivot).length();
    assert!(half > first + 0.5 && half < boom - 0.05, "{half}");
    world.run(150);
    let later = (world.eye().0 - pivot).length();
    assert!((later - boom).abs() < 1e-4, "{later}");
    assert_eq!(world.rig().pulled_in, 0.0);
}

/// ADR-0089, ADR-0090: a notch of the wheel sets the distance at once
/// and the camera eases to it.
#[test]
fn the_wheel_zooms_and_the_camera_eases_to_it() {
    let mut world = World::plain();
    world.run(2);
    let mut input = Input::default();
    input.set_scroll(-2.0);
    world.sim.resources.insert(input);
    world.run(1);
    world.hold(&[]);
    let want = 3.0 / 0.85 / 0.85;
    assert!((world.rig().distance - want).abs() < 1e-4);
    let zoomed = world.rig().zoomed.unwrap();
    assert!(zoomed > 3.0 && zoomed < want - 0.3, "{zoomed}");
    world.run(120);
    assert_eq!(world.rig().zoomed, Some(world.rig().distance));
}

#[test]
fn mouse_and_arrows_turn_the_view_and_the_pitch_stays_in_range() {
    let mut world = World::plain();
    let mut input = Input::default();
    input.set_held(KeyCode::Left, true);
    input.set_held(KeyCode::Up, true);
    world.sim.resources.insert(input);
    world.run(60);
    let rig = world.rig();
    assert!((rig.yaw - 100f32.to_radians()).abs() < 1e-3, "{}", rig.yaw);
    assert_eq!(rig.pitch, rig.max_pitch);
}

/// A model, by name: placed on the body (its offset in the facing's
/// frame) and turned to face its way, the body itself unturned.
#[test]
fn the_model_is_placed_on_the_body_and_faces_its_way() {
    let mut world = World::new(
        ThirdPerson {
            model: Some("figure".to_string()),
            model_offset: Vec3::new(0.0, -0.915, 0.0),
            ..ThirdPerson::default()
        },
        ThirdPersonCamera::default(),
    );
    let figure = world
        .sim
        .world
        .spawn((Transform::default(), SceneName("figure".to_string())));
    world.hold(&[KeyCode::D]);
    world.run(40);
    let model = *world.sim.world.get::<&Transform>(figure).unwrap();
    let at = world.at();
    // Where the body's move put it, to rapier's rounding.
    assert!(
        model
            .position
            .abs_diff_eq(at.position - Vec3::Y * 0.915, 1e-5),
        "{model:?} on {at:?}"
    );
    // Facing +Z unturned (the default), turned to face +X.
    assert!((model.rotation * Vec3::Z).dot(Vec3::X) > 0.999);
    assert_eq!(at.rotation, Quat::IDENTITY);

    // A name that matches nothing fails the tick, naming the body.
    world
        .sim
        .world
        .get::<&mut ThirdPerson>(world.body)
        .unwrap()
        .model = Some("nobody".to_string());
    let (_, err) = world.sim.step().unwrap_err();
    assert_eq!(err.code, "CONTROLLER_UNKNOWN_MODEL", "{err:?}");
    assert!(err.message.contains("nobody"), "{}", err.message);
}

fn animator() -> Animator {
    serde_json::from_value(serde_json::json!({
        "skeleton": "s",
        "clip": "idle",
        "clips": {"idle": "i", "walk": "w", "run": "r", "walk_stop": "ws"},
    }))
    .unwrap()
}

/// The gait from what the player asks for (no store, so nothing is
/// sampled and a stop counts as ended): walking, running, letting go
/// through the stop to the idle, and the idle against a wall.
#[test]
fn the_gait_follows_what_is_asked_and_stands_against_a_wall() {
    let mut world = World::plain();
    let locomotion = Locomotion {
        walk_stop: Some("walk_stop".to_string()),
        ..serde_json::from_str("{}").unwrap()
    };
    world
        .sim
        .world
        .insert(world.body, (animator(), locomotion))
        .unwrap();
    let gait = |world: &World| {
        let l = world.sim.world.get::<&Locomotion>(world.body).unwrap().gait;
        let a = world
            .sim
            .world
            .get::<&Animator>(world.body)
            .unwrap()
            .clip
            .clone();
        (l, a)
    };
    world.hold(&[KeyCode::W]);
    world.run(30);
    assert_eq!(gait(&world), (Gait::Walk, "walk".to_string()));
    world.hold(&[KeyCode::W, KeyCode::LeftShift]);
    world.run(30);
    assert_eq!(gait(&world), (Gait::Run, "run".to_string()));
    assert!(world.sim.world.get::<&Animator>(world.body).unwrap().sync);
    world.hold(&[]);
    world.run(1);
    // No run stop named: straight to the idle.
    assert_eq!(gait(&world), (Gait::Idle, "idle".to_string()));
    world.hold(&[KeyCode::W]);
    world.run(30);
    world.hold(&[]);
    world.run(1);
    assert_eq!(gait(&world), (Gait::WalkStop, "walk_stop".to_string()));
    world.run(1);
    assert_eq!(gait(&world).0, Gait::Idle);

    // Into a wall: the walk, then the idle once it's blocked.
    let ahead = world_ahead(&world, 1.5);
    fixed(
        &mut world.sim,
        ColliderShape::Box {
            half_extents: Vec3::new(5.0, 2.0, 0.5),
        },
        ahead,
    );
    world.hold(&[KeyCode::W]);
    world.run(120);
    assert!(world.tp().blocked);
    assert_eq!(gait(&world), (Gait::Idle, "idle".to_string()));

    // A clip it names that the Animator doesn't have fails the tick.
    world
        .sim
        .world
        .get::<&mut Locomotion>(world.body)
        .unwrap()
        .run = "sprint".to_string();
    let (_, err) = world.sim.step().unwrap_err();
    assert_eq!(err.code, "ANIMATION_UNKNOWN_CLIP", "{err:?}");
}

/// A point `metres` ahead of the body down −Z, at wall height.
fn world_ahead(world: &World, metres: f32) -> Vec3 {
    world.at().position.with_y(2.0) - Vec3::Z * (metres + 0.5)
}
