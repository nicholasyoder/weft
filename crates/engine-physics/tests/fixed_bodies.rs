//! A town's worth of fixed colliders costs a tick next to nothing
//! (ADR-0132), and is still followed when something does change.

use std::time::Instant;

use engine_core::sim::Sim;
use engine_core::Transform;
use engine_physics::{
    BodyType, CharacterSettings, Collider, ColliderShape, PhysicsState, RigidBody,
};
use glam::Vec3;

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

/// `count` fixed boxes on a grid 3 m apart, their tops at y = 0.5.
fn town(count: usize) -> (Sim, Vec<hecs::Entity>) {
    let mut sim = Sim::new(1, 1.0 / 60.0);
    sim.scheduler_mut()
        .add_tick_start("physics", engine_physics::physics_sync);
    sim.scheduler_mut()
        .add_system("physics", engine_physics::physics_step);
    let fixed = (0..count)
        .map(|i| {
            let at = Vec3::new((i % 55) as f32 * 3.0, 0.0, (i / 55) as f32 * 3.0);
            sim.world.spawn((
                Transform::from_position(at),
                body(BodyType::Fixed),
                cube(0.5),
            ))
        })
        .collect();
    (sim, fixed)
}

fn move_to(sim: &Sim, entity: hecs::Entity, at: Vec3) {
    sim.world.get::<&mut Transform>(entity).unwrap().position = at;
}

/// What's straight under (`x`, `z`), and how high.
fn under(sim: &Sim, x: f32, z: f32) -> Option<(hecs::Entity, f32)> {
    sim.resources
        .required::<PhysicsState>()
        .cast_ray(Vec3::new(x, 50.0, z), Vec3::NEG_Y, 100.0, None)
        .unwrap()
        .map(|hit| (hit.entity, hit.point.y))
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.02
}

#[test]
fn things_land_and_stay_on_fixed_bodies_all_over_a_town() {
    let (mut sim, fixed) = town(3_000);
    let landed: Vec<_> = (0..3_000)
        .step_by(97)
        .map(|i| {
            let on = sim.world.get::<&Transform>(fixed[i]).unwrap().position;
            let at = Transform::from_position(on + Vec3::Y * 1.2);
            sim.world.spawn((at, body(BodyType::Dynamic), cube(0.3)))
        })
        .collect();
    sim.run(120).unwrap();
    for entity in landed {
        let y = sim.world.get::<&Transform>(entity).unwrap().position.y;
        assert!(close(y, 0.8), "{entity:?} at {y}");
    }
}

/// A fixed body can't be moved once it has been stepped, and saying so
/// doesn't depend on when it's moved, or what else is.
#[test]
fn a_fixed_body_moved_is_still_noticed_ticks_later() {
    for later in [1, 2, 50] {
        let (mut sim, fixed) = town(300);
        sim.run(later).unwrap();
        // Written with what it was, it hasn't moved.
        let was = sim.world.get::<&Transform>(fixed[123]).unwrap().position;
        move_to(&sim, fixed[123], was);
        sim.step().unwrap();
        move_to(&sim, fixed[123], was + Vec3::Y);
        for _ in 0..2 {
            let error = sim.step().unwrap_err();
            assert_eq!(error.1.code, "PHYSICS_BODY_NOT_KINEMATIC");
        }
        // Put back, all's well.
        move_to(&sim, fixed[123], was);
        sim.step().unwrap();
    }
}

#[test]
fn a_fixed_body_moved_before_its_first_step_starts_there() {
    let (mut sim, fixed) = town(300);
    sim.scheduler_mut().add_system("noop", |_| Ok(()));
    sim.step().unwrap();
    let late = sim.world.spawn((
        Transform::from_position(Vec3::new(-20.0, 0.0, 0.0)),
        body(BodyType::Fixed),
        cube(0.5),
    ));
    move_to(&sim, late, Vec3::new(-30.0, 2.0, 0.0));
    sim.step().unwrap();
    assert_eq!(under(&sim, -30.0, 0.0), Some((late, 2.5)));
    assert_eq!(under(&sim, -20.0, 0.0), None);
    assert_eq!(under(&sim, 0.0, 0.0), Some((fixed[0], 0.5)));
}

/// The ways a fixed body does change: its collider, its type, its leaving
/// and coming back. Each among hundreds that don't.
#[test]
fn a_changed_fixed_body_is_followed() {
    let (mut sim, fixed) = town(300);
    sim.run(5).unwrap();
    let on = |i: usize| ((i % 55) as f32 * 3.0, (i / 55) as f32 * 3.0);

    let (raised, lift, gone, away) = (fixed[60], fixed[70], fixed[80], fixed[90]);
    sim.world.get::<&mut Collider>(raised).unwrap().offset = Vec3::Y;
    sim.world.get::<&mut RigidBody>(lift).unwrap().body_type = BodyType::KinematicPositionBased;
    sim.world.despawn(gone).unwrap();
    let (_, shape) = sim.world.remove::<(RigidBody, Collider)>(away).unwrap();
    sim.step().unwrap();
    let height = |sim: &Sim, i| under(sim, on(i).0, on(i).1).map(|(_, y)| y);
    assert_eq!(height(&sim, 60), Some(1.5));
    assert_eq!(height(&sim, 80), None);
    assert_eq!(height(&sim, 90), None);

    // Made kinematic, it goes where it's written; back in physics, the
    // other is where it was put meanwhile.
    for _ in 0..10 {
        sim.world.get::<&mut Transform>(lift).unwrap().position.y += 0.1;
        sim.step().unwrap();
    }
    assert!(close(height(&sim, 70).unwrap(), 1.5));
    let (x, z) = on(90);
    move_to(&sim, away, Vec3::new(x, 3.0, z));
    sim.world
        .insert(away, (body(BodyType::Fixed), shape))
        .unwrap();
    sim.step().unwrap();
    assert_eq!(height(&sim, 90), Some(3.5));

    // And fixed again, it stays there.
    sim.world.get::<&mut RigidBody>(lift).unwrap().body_type = BodyType::Fixed;
    sim.run(3).unwrap();
    assert!(close(height(&sim, 70).unwrap(), 1.5));
    sim.world.get::<&mut Transform>(lift).unwrap().position.y += 0.1;
    let error = sim.step().unwrap_err();
    assert_eq!(error.1.code, "PHYSICS_BODY_NOT_KINEMATIC");
}

/// Another component put on an entity moves it to other storage, which is
/// no change to its body.
#[test]
fn an_unrelated_component_changes_nothing() {
    struct Tag;
    let (mut sim, fixed) = town(300);
    sim.run(3).unwrap();
    for entity in fixed.iter().step_by(7) {
        sim.world.insert_one(*entity, Tag).unwrap();
    }
    sim.run(3).unwrap();
    move_to(&sim, fixed[7], Vec3::Y * 9.0);
    assert!(sim.step().is_err());
    let bodies = sim.resources.required::<PhysicsState>().world.bodies.len();
    assert_eq!(bodies, 300);
}

/// What a tick costs with 3,000 fixed bodies over what it costs with none.
/// `cargo test --release -p engine-physics --test fixed_bodies -- --ignored --nocapture`
#[test]
#[ignore = "a measurement"]
fn tick_cost() {
    for count in [0, 3_000] {
        let (mut sim, _) = town(count);
        for i in 0..20 {
            sim.world.spawn((
                Transform::from_position(Vec3::new(i as f32 * 3.0, 1.5, 0.0)),
                body(BodyType::Dynamic),
                cube(0.4),
            ));
        }
        sim.world.spawn((
            Transform::from_position(Vec3::new(1.5, 5.0, 1.5)),
            body(BodyType::KinematicPositionBased),
            cube(0.4),
            CharacterSettings::default(),
        ));
        for _ in 0..120 {
            sim.step().unwrap();
        }
        let mut times: Vec<f64> = (0..600)
            .map(|_| {
                let start = Instant::now();
                sim.step().unwrap();
                start.elapsed().as_secs_f64() * 1e3
            })
            .collect();
        times.sort_by(f64::total_cmp);
        let stepped = {
            let physics = sim.resources.get_mut::<PhysicsState>().unwrap();
            let start = Instant::now();
            for _ in 0..200 {
                physics.world.step();
            }
            start.elapsed().as_secs_f64() * 1e3 / 200.0
        };
        println!(
            "{count} fixed: median {:.3} ms, p95 {:.3} ms (rapier's own step {stepped:.3} ms)",
            times[300], times[570]
        );
    }
}
