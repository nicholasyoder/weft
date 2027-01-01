//! Any body put somewhere else at once (ADR-0128).

use engine_core::sim::Sim;
use engine_core::{ChildOf, Transform};
use engine_physics::{
    physics_step, physics_sync, BodyType, Collider, ColliderShape, InitialVelocity, PhysicsState,
    QueryFilter, RigidBody,
};
use glam::{Quat, Vec3};

fn sim() -> Sim {
    let mut sim = Sim::new(1, 1.0 / 60.0);
    sim.scheduler_mut()
        .add_tick_start("physics", physics_sync)
        .add_system("physics", physics_step);
    sim
}

fn cube(sim: &mut Sim, body_type: BodyType, at: Vec3) -> hecs::Entity {
    sim.world.spawn((
        RigidBody {
            body_type,
            linear_damping: 0.0,
            angular_damping: 0.0,
        },
        Collider::new(ColliderShape::Box {
            half_extents: Vec3::splat(0.5),
        }),
        Transform::from_position(at),
    ))
}

fn send(sim: &mut Sim, e: hecs::Entity, to: Vec3, turn: Option<Quat>) -> Result<(), String> {
    let physics = sim.resources.required_mut::<PhysicsState>();
    let sent = physics.teleport(&mut sim.world, e, to, turn);
    sent.map_err(|e| e.code.to_string())
}

fn at(sim: &Sim, e: hecs::Entity) -> Transform {
    *sim.world.get::<&Transform>(e).unwrap()
}

#[test]
fn a_falling_crate_is_put_back_at_rest() {
    let mut sim = sim();
    let e = cube(&mut sim, BodyType::Dynamic, Vec3::Y * 50.0);
    let spin = InitialVelocity {
        linear: Vec3::X * 9.0,
        angular: Vec3::Y * 5.0,
    };
    sim.world.insert_one(e, spin).unwrap();
    sim.run(60).unwrap();
    let home = Vec3::new(3.0, 20.0, 1.0);
    send(&mut sim, e, home, Some(Quat::IDENTITY)).unwrap();
    assert_eq!(at(&sim, e), Transform::from_position(home));
    sim.step().unwrap();
    let now = at(&sim, e);
    assert!(now.position.distance(home) < 0.01, "{now:?}");
    assert!(now.rotation.angle_between(Quat::IDENTITY) < 1e-4);
}

#[test]
fn what_is_on_the_way_isnt_pushed_and_what_is_on_it_comes() {
    let mut sim = sim();
    sim.resources.insert(PhysicsState::default());
    sim.resources.required_mut::<PhysicsState>().world.gravity = Vec3::ZERO;
    let lift = cube(&mut sim, BodyType::KinematicPositionBased, Vec3::ZERO);
    let eye = cube(&mut sim, BodyType::KinematicPositionBased, Vec3::Y * 2.0);
    let lens = cube(&mut sim, BodyType::KinematicPositionBased, Vec3::Y * 4.0);
    let link = ChildOf::of(&sim.world, lift);
    sim.world.insert_one(eye, link).unwrap();
    let link = ChildOf::of(&sim.world, eye);
    sim.world.insert_one(lens, link).unwrap();
    let between = cube(&mut sim, BodyType::Dynamic, Vec3::X * 5.0);
    sim.run(2).unwrap();

    let quarter = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
    // A move asked for first is dropped, and another can be after.
    let physics = sim.resources.required_mut::<PhysicsState>();
    physics
        .set_kinematic_translation(lift, Vec3::Z * 9.0)
        .unwrap();
    send(&mut sim, lift, Vec3::X * 10.0, Some(quarter)).unwrap();
    for (e, x) in [(lift, 10.0), (eye, 8.0), (lens, 6.0)] {
        assert!(at(&sim, e).position.distance(Vec3::X * x) < 1e-4);
        let physics = sim.resources.get::<PhysicsState>().unwrap();
        let ray = physics.cast_ray_filtered(
            Vec3::new(x, 5.0, 0.0),
            Vec3::NEG_Y,
            9.0,
            &QueryFilter::default(),
        );
        assert_eq!(ray.unwrap().unwrap().entity, e);
    }
    let physics = sim.resources.required_mut::<PhysicsState>();
    physics
        .set_kinematic_translation(lift, Vec3::X * 10.5)
        .unwrap();
    sim.step().unwrap();
    assert!(at(&sim, lift).position.distance(Vec3::X * 10.5) < 1e-4);
    assert!(at(&sim, lens).position.distance(Vec3::X * 6.5) < 1e-4);
    sim.run(20).unwrap();
    assert_eq!(at(&sim, between).position, Vec3::X * 5.0);
}

#[test]
fn what_cant_be_put_anywhere_is_refused() {
    let mut sim = sim();
    let wall = cube(&mut sim, BodyType::Fixed, Vec3::ZERO);
    let lift = cube(&mut sim, BodyType::KinematicPositionBased, Vec3::X * 4.0);
    let nothing = sim.world.spawn((Transform::default(),));
    sim.step().unwrap();
    let refused = |r: Result<(), String>| r.unwrap_err();
    assert_eq!(
        refused(send(&mut sim, wall, Vec3::Y, None)),
        "PHYSICS_BODY_NOT_KINEMATIC"
    );
    assert_eq!(
        refused(send(&mut sim, nothing, Vec3::Y, None)),
        "PHYSICS_UNKNOWN_BODY"
    );
    assert_eq!(
        refused(send(&mut sim, lift, Vec3::NAN, None)),
        "PHYSICS_INVALID_POSE"
    );
    assert_eq!(
        refused(send(
            &mut sim,
            lift,
            Vec3::Y,
            Some(Quat::from_xyzw(0.0, 0.0, 0.0, 0.0))
        )),
        "PHYSICS_INVALID_POSE"
    );
    assert_eq!(at(&sim, lift).position, Vec3::X * 4.0);
}
