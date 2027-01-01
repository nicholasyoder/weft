//! Bodies that are children of others (ADR-0125).

use engine_core::sim::Sim;
use engine_core::{ChildOf, Transform};
use engine_physics::{
    physics_step, physics_sync, BodyType, Collider, ColliderShape, PhysicsState, RigidBody,
};
use glam::Vec3;

fn kinematic() -> RigidBody {
    RigidBody {
        body_type: BodyType::KinematicPositionBased,
        linear_damping: 0.0,
        angular_damping: 0.0,
    }
}

/// A robot walks with what it carries, whichever groups that's in: a weak
/// point inside its capsule and a shield before it.
#[test]
fn a_character_isnt_stopped_by_its_own_children() {
    for filter in [0, u32::MAX] {
        let mut sim = Sim::new(1, 1.0 / 60.0);
        sim.scheduler_mut().add_tick_start("physics", physics_sync);
        sim.scheduler_mut().add_system("physics", physics_step);
        let capsule = Collider::new(ColliderShape::Capsule {
            half_height: 0.5,
            radius: 0.4,
        });
        let robot = sim
            .world
            .spawn((kinematic(), capsule, Transform::default()));
        for at in [Vec3::new(0.3, 0.2, 0.0), Vec3::new(0.7, 0.0, 0.0)] {
            let mut part = Collider::new(ColliderShape::Sphere { radius: 0.2 });
            part.filter = filter;
            let on = ChildOf::of(&sim.world, robot).at(Transform::from_position(at));
            sim.world
                .spawn((kinematic(), part, Transform::default(), on));
        }
        sim.step().unwrap();
        for _ in 0..30 {
            let physics = sim.resources.get_mut::<PhysicsState>().unwrap();
            physics.move_character(robot, Vec3::X * 0.05).unwrap();
            sim.step().unwrap();
        }
        let x = sim.world.get::<&Transform>(robot).unwrap().position.x;
        assert!((x - 1.5).abs() < 1e-3, "filter {filter}: {x}");
    }
}
