//! Living entities leaving physics and coming back (ADR-0124): a part that
//! stops colliding, one let go of to fall, one picked up again.

use engine_core::sim::Sim;
use engine_core::Transform;
use engine_physics::{
    physics_step, physics_sync, BodyType, CharacterSettings, Collider, ColliderShape,
    InitialVelocity, PhysicsState, RigidBody,
};
use glam::{Quat, Vec3};

fn sim() -> Sim {
    let mut sim = Sim::new(1, 1.0 / 60.0);
    sim.scheduler_mut().add_tick_start("physics", physics_sync);
    sim.scheduler_mut().add_system("physics", physics_step);
    sim
}

fn body(body_type: BodyType) -> RigidBody {
    RigidBody {
        body_type,
        linear_damping: 0.0,
        angular_damping: 0.0,
    }
}

fn cube(half: f32) -> Collider {
    Collider::new(ColliderShape::Box {
        half_extents: Vec3::splat(half),
    })
}

fn spawn(sim: &mut Sim, body_type: BodyType, half: f32, at: Vec3) -> hecs::Entity {
    sim.world
        .spawn((body(body_type), cube(half), Transform::from_position(at)))
}

fn at(sim: &Sim, e: hecs::Entity) -> Vec3 {
    sim.world.get::<&Transform>(e).unwrap().position
}

fn physics(sim: &Sim) -> &PhysicsState {
    sim.resources.required::<PhysicsState>()
}

fn hit_from_above(sim: &Sim) -> Option<hecs::Entity> {
    let down = physics(sim).cast_ray(Vec3::Y * 10.0, Vec3::NEG_Y, 50.0, None);
    down.unwrap().map(|hit| hit.entity)
}

#[test]
fn a_living_entity_leaves_physics_and_what_rested_on_it_falls() {
    for both in [true, false] {
        let mut sim = sim();
        let shelf = spawn(&mut sim, BodyType::Fixed, 0.5, Vec3::ZERO);
        let crate_ = spawn(&mut sim, BodyType::Dynamic, 0.25, Vec3::Y * 0.75);
        sim.run(240).unwrap();
        let rest = at(&sim, crate_);
        assert!((rest.y - 0.75).abs() < 0.01, "{rest}");

        if both {
            sim.world.remove::<(RigidBody, Collider)>(shelf).unwrap();
        } else {
            sim.world.remove_one::<Collider>(shelf).unwrap();
        }
        sim.step().unwrap();
        assert!(!physics(&sim).has_body(shelf));
        assert_eq!(physics(&sim).world.bodies.len(), 1);
        assert_eq!(physics(&sim).world.colliders.len(), 1);
        sim.run(60).unwrap();
        assert!(at(&sim, crate_).y < -2.0, "{}", at(&sim, crate_));
        // It's still there, and its Transform is anyone's to write.
        assert_eq!(at(&sim, shelf), Vec3::ZERO);
        sim.world.get::<&mut Transform>(shelf).unwrap().position = Vec3::X;
        sim.step().unwrap();
        assert_eq!(at(&sim, shelf), Vec3::X);
    }
}

#[test]
fn it_comes_back_where_it_is_and_as_what_it_now_is() {
    let mut sim = sim();
    let part = spawn(&mut sim, BodyType::KinematicPositionBased, 0.5, Vec3::ZERO);
    sim.run(3).unwrap();
    assert_eq!(hit_from_above(&sim), Some(part));
    let (rb, col) = sim.world.remove::<(RigidBody, Collider)>(part).unwrap();
    sim.run(3).unwrap();
    assert_eq!(hit_from_above(&sim), None);

    sim.world.get::<&mut Transform>(part).unwrap().position = Vec3::Y * 3.0;
    sim.world.insert(part, (rb, col)).unwrap();
    sim.run(2).unwrap();
    assert_eq!(hit_from_above(&sim), Some(part));
    assert_eq!(at(&sim, part), Vec3::Y * 3.0);

    // Out again, and back as a dynamic body, thrown.
    sim.world.remove_one::<RigidBody>(part).unwrap();
    sim.run(2).unwrap();
    let throw = InitialVelocity::linear(Vec3::X * 6.0);
    sim.world
        .insert(part, (body(BodyType::Dynamic), throw))
        .unwrap();
    sim.run(30).unwrap();
    let p = at(&sim, part);
    assert!((p.x - 3.0).abs() < 0.05 && p.y < 2.0, "{p}");
}

/// Off and on again between two ticks is a change like any other: the
/// body keeps its handle and how it was moving.
#[test]
fn replaced_within_a_tick_it_never_left() {
    let mut sim = sim();
    let ball = spawn(&mut sim, BodyType::Dynamic, 0.5, Vec3::ZERO);
    sim.world
        .insert_one(ball, InitialVelocity::linear(Vec3::X * 2.0))
        .unwrap();
    sim.run(5).unwrap();
    let parts = sim.world.remove::<(RigidBody, Collider)>(ball).unwrap();
    sim.world.insert(ball, parts).unwrap();
    let before = at(&sim, ball).x;
    sim.run(30).unwrap();
    assert!((at(&sim, ball).x - before - 1.0).abs() < 1e-3);
}

/// A kinematic part placed by a system and let go of in the same tick, as a
/// robot's arm is when it's shot off: it falls from where it was put, going
/// as it went, unless it's told how.
#[test]
fn a_placed_kinematic_part_becomes_dynamic_where_it_is() {
    for thrown in [None, Some(Vec3::new(-3.0, 0.0, 0.0))] {
        let mut sim = sim();
        let arm = spawn(
            &mut sim,
            BodyType::KinematicPositionBased,
            0.1,
            Vec3::Y * 5.0,
        );
        for i in 1..=30 {
            sim.world.get::<&mut Transform>(arm).unwrap().position.x = i as f32 * 0.05;
            sim.step().unwrap();
        }
        let turned = Quat::from_rotation_y(0.4);
        {
            let mut t = sim.world.get::<&mut Transform>(arm).unwrap();
            t.position.x = 1.55;
            t.rotation = turned;
        }
        sim.world.get::<&mut RigidBody>(arm).unwrap().body_type = BodyType::Dynamic;
        if let Some(v) = thrown {
            sim.world
                .insert_one(arm, InitialVelocity::linear(v))
                .unwrap();
        }
        sim.step().unwrap();
        let p = at(&sim, arm);
        assert!((p.x - 1.55).abs() < 0.06, "{p}");
        sim.run(30).unwrap();
        let p = at(&sim, arm);
        let speed = thrown.map_or(3.0, |v| v.x);
        assert!((p.x - 1.55 - speed * 31.0 / 60.0).abs() < 0.05, "{p}");
        assert!(p.y < 4.0, "{p}");
        // From then on its pose is physics' own.
        sim.world.get::<&mut Transform>(arm).unwrap().position.y = 9.0;
        assert_eq!(sim.step().unwrap_err().1.code, "PHYSICS_BODY_NOT_KINEMATIC");
    }
}

#[test]
fn what_was_never_a_body_is_still_a_mistake() {
    let mut sim = sim();
    sim.step().unwrap();
    let lone = sim.world.spawn((cube(0.5), Transform::default()));
    assert_eq!(sim.step().unwrap_err().1.code, "PHYSICS_BODY_INCOMPLETE");
    sim.world.despawn(lone).unwrap();

    // A body without a place is too, and a push on what has left.
    let e = spawn(&mut sim, BodyType::Dynamic, 0.5, Vec3::ZERO);
    sim.step().unwrap();
    sim.world.remove_one::<Transform>(e).unwrap();
    assert_eq!(sim.step().unwrap_err().1.code, "PHYSICS_BODY_INCOMPLETE");
    sim.world.insert_one(e, Transform::default()).unwrap();
    sim.world.remove_one::<Collider>(e).unwrap();
    sim.step().unwrap();
    let state = sim.resources.get_mut::<PhysicsState>().unwrap();
    let error = state.apply_impulse(e, Vec3::X).unwrap_err();
    assert_eq!(error.code(), "PHYSICS_UNKNOWN_BODY");
    sim.world
        .insert_one(e, InitialVelocity::linear(Vec3::X))
        .unwrap();
    assert_eq!(sim.step().unwrap_err().1.code, "PHYSICS_BODY_INCOMPLETE");
}

/// Its character settings wait for it.
#[test]
fn a_character_leaves_and_returns_with_its_settings() {
    let mut sim = sim();
    let e = spawn(&mut sim, BodyType::KinematicPositionBased, 0.5, Vec3::ZERO);
    let settings = CharacterSettings {
        step_height: 0.25,
        ..CharacterSettings::default()
    };
    sim.world.insert_one(e, settings).unwrap();
    sim.step().unwrap();
    let (rb, col) = sim.world.remove::<(RigidBody, Collider)>(e).unwrap();
    sim.run(2).unwrap();
    sim.world.insert(e, (rb, col)).unwrap();
    sim.step().unwrap();
    assert_eq!(physics(&sim).character_settings(e).step_height, 0.25);
}
