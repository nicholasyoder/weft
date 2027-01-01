//! A respawn in one tick (ADR-0128): a controlled body put somewhere else
//! from before its controller, between it and physics, after physics, and
//! by component. It's there in that tick, at rest, looking as it's told,
//! with no quarrel over its pose, and walks on from there in the next.

use engine_controller::{
    first_person_camera_system, first_person_system, teleport, third_person_camera_system,
    third_person_system, FirstPerson, FirstPersonCamera, ModelForward, Teleport, ThirdPerson,
    ThirdPersonCamera,
};
use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::sim::Sim;
use engine_core::{Camera, ChildOf, Input, KeyCode, SceneName, Transform};
use engine_physics::{
    physics_step, physics_sync, BodyType, Collider, ColliderShape, PhysicsState, QueryFilter,
    RigidBody,
};
use glam::{Quat, Vec2, Vec3};

const DT: f32 = 1.0 / 60.0;
const STANDING: f32 = 0.918;
/// Forty metres off, beyond a wall.
const SPAWN: Vec3 = Vec3::new(40.0, STANDING, -7.0);

/// The body, and what a system is to do with it this tick and where in it.
struct Asked {
    body: hecs::Entity,
    to: Option<(When, Teleport)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum When {
    First,
    Staged,
    Stepped,
    Last,
}

fn ask(args: &mut SystemArgs, when: When) -> Result<(), SystemError> {
    let asked = args.resources.required_mut::<Asked>();
    let body = asked.body;
    match asked.to.take_if(|(w, _)| *w == when) {
        Some((_, to)) => teleport(args.world, args.resources, body, &to),
        None => Ok(()),
    }
}

fn body(sim: &mut Sim, body_type: BodyType, shape: ColliderShape, at: Vec3) -> hecs::Entity {
    sim.world.spawn((
        RigidBody {
            body_type,
            linear_damping: 0.0,
            angular_damping: 0.0,
        },
        Collider::new(shape),
        Transform::from_position(at),
    ))
}

/// A floor, a wall at x = 20, a player at the origin with a hitbox on its
/// head, and a camera: first person, or third with a model.
fn world(third: bool) -> (Sim, hecs::Entity, hecs::Entity) {
    let mut sim = Sim::new(1, DT);
    let s = sim.scheduler_mut();
    s.add_tick_start("physics", physics_sync);
    s.add_system("first", |args: &mut SystemArgs| ask(args, When::First));
    match third {
        false => s.add_system("first_person", first_person_system),
        true => s.add_system("third_person", third_person_system),
    };
    s.add_system("staged", |args: &mut SystemArgs| ask(args, When::Staged));
    s.add_system("physics", physics_step);
    s.add_system("stepped", |args: &mut SystemArgs| ask(args, When::Stepped));
    match third {
        false => s.add_system("first_person_camera", first_person_camera_system),
        true => s.add_system("third_person_camera", third_person_camera_system),
    };
    s.add_system("last", |args: &mut SystemArgs| ask(args, When::Last));
    body(
        &mut sim,
        BodyType::Fixed,
        ColliderShape::HalfSpace {},
        Vec3::ZERO,
    );
    let wall = ColliderShape::Box {
        half_extents: Vec3::new(0.5, 5.0, 50.0),
    };
    body(&mut sim, BodyType::Fixed, wall, Vec3::new(20.0, 5.0, 0.0));
    let player = body(
        &mut sim,
        BodyType::KinematicPositionBased,
        ColliderShape::Capsule {
            half_height: 0.6,
            radius: 0.3,
        },
        Vec3::Y * STANDING,
    );
    let camera: Camera = serde_json::from_str(r#"{"target": [0.0, 0.0, -1.0]}"#).unwrap();
    let camera = sim.world.spawn((Transform::default(), camera));
    if third {
        let model = (SceneName("model".into()), Transform::default());
        sim.world.spawn(model);
        let tp = ThirdPerson {
            model: Some("model".into()),
            model_offset: Vec3::new(0.0, -0.9, 0.1),
            model_forward: ModelForward::MinusZ,
            ..ThirdPerson::default()
        };
        sim.world.insert_one(player, tp).unwrap();
        let rig = ThirdPersonCamera::default();
        sim.world.insert_one(camera, rig).unwrap();
    } else {
        sim.world
            .insert_one(player, FirstPerson::default())
            .unwrap();
        sim.world.insert_one(camera, FirstPersonCamera {}).unwrap();
    }
    let head = body(
        &mut sim,
        BodyType::KinematicPositionBased,
        ColliderShape::Sphere { radius: 0.15 },
        Vec3::Y * (STANDING + 1.2),
    );
    let link = ChildOf::of(&sim.world, player);
    sim.world.insert_one(head, link).unwrap();
    sim.resources.insert(Asked {
        body: player,
        to: None,
    });
    (sim, player, head)
}

fn hold(sim: &mut Sim, keys: &[KeyCode]) {
    let mut input = Input::default();
    for &key in keys {
        input.set_held(key, true);
    }
    sim.resources.insert(input);
}

fn place(sim: &Sim, e: hecs::Entity) -> Vec3 {
    sim.world.get::<&Transform>(e).unwrap().position
}

/// The camera's place and where it looks.
fn view(sim: &Sim) -> (Vec3, Vec3) {
    let mut q = sim.world.query::<(&Transform, &Camera)>();
    let (_, (t, c)) = q.iter().next().unwrap();
    (t.position, (c.target - t.position).normalize())
}

/// What a ray down onto `at` meets first.
fn from_above(sim: &Sim, at: Vec3) -> Option<hecs::Entity> {
    let physics = sim.resources.get::<PhysicsState>().unwrap();
    let hit = physics.cast_ray_filtered(
        at + Vec3::Y * 4.0,
        Vec3::NEG_Y,
        3.9,
        &QueryFilter::default(),
    );
    hit.unwrap().map(|h| h.entity)
}

const WHENS: [When; 4] = [When::First, When::Staged, When::Stepped, When::Last];

#[test]
fn a_first_person_body_respawns_in_one_tick_from_anywhere_in_it() {
    for when in WHENS {
        let (mut sim, player, head) = world(false);
        // Running and in the air, as a player that's shot is.
        hold(&mut sim, &[KeyCode::W, KeyCode::LeftShift, KeyCode::Space]);
        sim.run(20).unwrap();
        assert!(place(&sim, player).y > STANDING + 0.1);
        let was = place(&sim, player);

        hold(&mut sim, &[]);
        sim.resources.required_mut::<Asked>().to =
            Some((when, Teleport::to(SPAWN).looking(-1.0, 0.25)));
        sim.step().unwrap();
        // There, through the wall, in that tick: body, child, camera and
        // colliders. With a controller still to run it's settled too.
        let at = place(&sim, player);
        assert!(at.distance(SPAWN) < 0.01, "{when:?}: {at}");
        assert!(place(&sim, head).distance(at + Vec3::Y * 1.2) < 1e-4);
        assert_eq!(from_above(&sim, SPAWN), Some(head), "{when:?}");
        assert_eq!(from_above(&sim, was), None, "{when:?}");
        let fp = *sim.world.get::<&FirstPerson>(player).unwrap();
        assert_eq!((fp.yaw, fp.pitch), (-1.0, 0.25));
        assert_eq!((fp.velocity, fp.vertical), (Vec2::ZERO, 0.0), "{when:?}");
        let (eye, way) = view(&sim);
        assert!(eye.distance(at + Vec3::Y * fp.eye_offset) < 1e-4);
        assert!(way.distance(fp.forward()) < 1e-4, "{when:?}");

        // It walks on from there in the very next, at the ground's rate,
        // the way it now looks.
        hold(&mut sim, &[KeyCode::W]);
        sim.step().unwrap();
        let fp = *sim.world.get::<&FirstPerson>(player).unwrap();
        assert!(fp.grounded, "{when:?}");
        assert!((fp.velocity.length() - 8.0 * DT).abs() < 1e-5, "{when:?}");
        sim.run(59).unwrap();
        let went = place(&sim, player) - at;
        let ahead = Quat::from_rotation_y(-1.0) * Vec3::NEG_Z;
        assert!(went.dot(ahead) > 1.2, "{when:?}: {went}");
        assert!((went - ahead * went.dot(ahead)).length() < 0.02, "{went}");
    }
}

#[test]
fn a_third_person_body_its_model_and_its_camera_do_too() {
    for when in WHENS {
        let (mut sim, player, head) = world(true);
        hold(&mut sim, &[KeyCode::W, KeyCode::LeftShift]);
        sim.run(40).unwrap();

        hold(&mut sim, &[]);
        sim.resources.required_mut::<Asked>().to =
            Some((when, Teleport::to(SPAWN).looking(2.0, -0.3)));
        sim.step().unwrap();
        let at = place(&sim, player);
        assert!(at.distance(SPAWN) < 0.01, "{when:?}: {at}");
        assert_eq!(from_above(&sim, SPAWN), Some(head), "{when:?}");
        let tp = (*sim.world.get::<&ThirdPerson>(player).unwrap()).clone();
        assert_eq!(
            (tp.wish, tp.velocity, tp.facing),
            (Vec2::ZERO, Vec2::ZERO, 2.0)
        );
        let model = engine_core::entity_named(&sim.world, "model").unwrap();
        let drawn = *sim.world.get::<&Transform>(model).unwrap();
        let turned = Quat::from_rotation_y(2.0);
        let feet = at + turned * tp.model_offset;
        assert!(drawn.position.distance(feet) < 1e-3, "{when:?}: {drawn:?}");
        assert!(drawn.rotation.angle_between(turned) < 1e-3);
        // Behind it, looking its way, and not where it was pulled in to.
        let (eye, way) = view(&sim);
        let rig = ThirdPersonCamera {
            yaw: 2.0,
            pitch: -0.3,
            ..ThirdPersonCamera::default()
        };
        let boom = turned * Vec3::X * rig.shoulder - rig.forward() * rig.distance;
        let expected = at + Vec3::Y * rig.pivot + boom;
        assert!(eye.distance(expected) < 1e-2, "{when:?}: {eye} {expected}");
        assert!(way.distance(rig.forward()) < 1e-3);

        hold(&mut sim, &[KeyCode::W]);
        sim.run(60).unwrap();
        let went = place(&sim, player) - at;
        assert!(went.dot(turned * Vec3::NEG_Z) > 1.2, "{when:?}: {went}");
    }
}

#[test]
fn by_component_its_there_as_the_controller_next_runs_and_the_component_gone() {
    for third in [false, true] {
        let (mut sim, player, _) = world(third);
        sim.run(5).unwrap();
        let to = Teleport {
            yaw: Some(0.5),
            ..Teleport::to(SPAWN)
        };
        sim.world.insert_one(player, to).unwrap();
        sim.step().unwrap();
        assert!(place(&sim, player).distance(SPAWN) < 0.01);
        assert!(sim.world.get::<&Teleport>(player).is_err());
        sim.run(10).unwrap();
        assert!(place(&sim, player).distance(SPAWN) < 0.01, "it stays");
    }
}

#[test]
fn through_a_portal_it_keeps_its_speed() {
    let (mut sim, player, _) = world(false);
    hold(&mut sim, &[KeyCode::W]);
    sim.run(30).unwrap();
    let to = Teleport::to(SPAWN + Vec3::Y * 3.0).keeping_velocity();
    sim.resources.required_mut::<Asked>().to = Some((When::Staged, to));
    sim.step().unwrap();
    let fp = *sim.world.get::<&FirstPerson>(player).unwrap();
    assert!((fp.velocity.length() - fp.walk_speed).abs() < 1e-4);
    sim.run(5).unwrap();
    let went = place(&sim, player) - to.position;
    assert!(went.z < -0.1 && went.y < -0.01, "{went}");
}

#[test]
fn what_cant_be_is_refused_and_nothing_moves() {
    let (mut sim, player, head) = world(false);
    sim.run(2).unwrap();
    let was = place(&sim, player);
    let nowhere = Teleport::to(Vec3::new(0.0, f32::NAN, 0.0));
    let mut code = |body, to: &Teleport| {
        let error = teleport(&mut sim.world, &mut sim.resources, body, to).unwrap_err();
        error.code
    };
    assert_eq!(code(player, &nowhere), "CONTROLLER_INVALID_TELEPORT");
    assert_eq!(
        code(head, &Teleport::to(SPAWN)),
        "CONTROLLER_INVALID_TELEPORT"
    );
    assert_eq!(place(&sim, player), was);
    for bad in [
        r#"{"yaw": 1.0}"#,
        r#"{"position": [0, 0, 0], "roll": 1}"#,
        r#"{"position": [0, 1e999, 0]}"#,
    ] {
        assert!(serde_json::from_str::<Teleport>(bad).is_err(), "{bad}");
    }
}
