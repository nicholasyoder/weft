use super::*;
use engine_core::sim::Sim;
use engine_core::{DropEnd, FluidProfile};
use engine_physics::{physics_step, physics_sync, BodyType, Collider, ColliderShape, RigidBody};
use glam::Vec3;

const DT: f32 = 1.0 / 60.0;

fn sim(seed: u64) -> Sim {
    let mut sim = Sim::new(seed, DT);
    let scheduler = sim.scheduler_mut();
    scheduler.add_tick_start("physics", physics_sync);
    scheduler.add_system("physics", physics_step);
    scheduler.add_system("fluids", fluids_step);
    sim
}

fn slab(sim: &mut Sim, body_type: BodyType, position: Vec3, half: Vec3) -> hecs::Entity {
    sim.world.spawn((
        RigidBody {
            body_type,
            linear_damping: 0.0,
            angular_damping: 0.0,
        },
        Collider::new(ColliderShape::Box { half_extents: half }),
        Transform {
            position,
            ..Transform::default()
        },
    ))
}

/// A floor at 0 and a wall whose face is at x = 2.
fn room(seed: u64) -> Sim {
    let mut sim = sim(seed);
    let floor = Vec3::new(20.0, 0.5, 20.0);
    slab(&mut sim, BodyType::Fixed, Vec3::new(0.0, -0.5, 0.0), floor);
    let wall = Vec3::new(0.5, 10.0, 20.0);
    slab(&mut sim, BodyType::Fixed, Vec3::new(2.5, 10.0, 0.0), wall);
    sim
}

fn burst() -> DropletBurst {
    DropletBurst {
        direction: [1.0, 0.3, 0.0],
        speed: 5.0,
        count: 100,
        ..DropletBurst::new("blood")
    }
}

fn throw_at(sim: &mut Sim, burst: DropletBurst) -> hecs::Entity {
    let transform = Transform {
        position: Vec3::new(0.0, 1.2, 0.0),
        ..Transform::default()
    };
    sim.world.spawn((transform, burst))
}

fn thrown(sim: &Sim, entity: hecs::Entity) -> Thrown {
    let burst = sim.world.get::<&DropletBurst>(entity).unwrap();
    burst.thrown.clone().unwrap()
}

#[test]
fn drops_land_on_the_wall_and_the_floor_on_their_arcs_end() {
    let mut sim = room(1);
    let entity = throw_at(&mut sim, burst());
    sim.step().unwrap();
    let thrown = thrown(&sim, entity);
    let drag = FluidProfile::built_in("blood").unwrap().drag;
    let (mut wall, mut floor) = (0, 0);
    for drop in thrown.drops.iter() {
        let DropEnd::Mark(mark) = drop.end else {
            panic!("everything is caught: {drop:?}");
        };
        let normal = mark.rotation * Vec3::Y;
        if (normal - Vec3::NEG_X).length() < 1e-3 {
            assert!((mark.position.x - 2.0).abs() < 1e-3, "{mark:?}");
            wall += 1;
        } else {
            assert!((normal - Vec3::Y).length() < 1e-3, "{normal}");
            assert!(mark.position.y.abs() < 1e-3, "{mark:?}");
            floor += 1;
        }
        // It's in the air up to its last tick, and there when it lands.
        let t = drop.end_tick as f32 * DT;
        let near = drop.velocity_at(t, drag).length() * DT + 2e-3;
        let off = (drop.position(t, drag) - mark.position).length();
        assert!(off <= near, "{off} past {near}");
        // Its length lies along its way over the surface.
        let way = drop.velocity_at(t, drag);
        let along = (way - normal * way.dot(normal)).normalize();
        assert!((mark.rotation * Vec3::X).dot(along) > 0.98);
        assert!(mark.size[0] >= mark.size[1] && mark.size[1] > drop.size);
    }
    assert!(wall > 20 && floor > 10, "{wall} {floor}");
}

#[test]
fn a_burst_comes_from_its_seed_or_the_sims_and_keeps_to_where_it_was_thrown() {
    let digest = |seed, burst: DropletBurst| {
        let mut sim = room(seed);
        let entity = throw_at(&mut sim, burst);
        sim.step().unwrap();
        let first = thrown(&sim, entity);
        // Its entity wanders off; its drops don't.
        sim.world.get::<&mut Transform>(entity).unwrap().position.x = 50.0;
        sim.run(30).unwrap();
        let later = thrown(&sim, entity);
        assert_eq!(first.drops, later.drops);
        assert_eq!(later.ticks, 30);
        later.summary().digest
    };
    let seeded = DropletBurst {
        seed: Some(7),
        ..burst()
    };
    assert_eq!(digest(1, burst()), digest(1, burst()));
    assert_ne!(digest(1, burst()), digest(2, burst()));
    assert_eq!(digest(1, seeded.clone()), digest(2, seeded));
}

#[test]
fn drops_leave_no_mark_on_what_moves_and_pass_their_own_body() {
    let mut sim = sim(1);
    slab(
        &mut sim,
        BodyType::KinematicPositionBased,
        Vec3::ZERO,
        Vec3::splat(3.0),
    );
    let down = DropletBurst {
        direction: [0.0, -1.0, 0.0],
        spread_degrees: 5.0,
        lifetime: 1.0,
        ..burst()
    };
    let above = Transform {
        position: Vec3::new(0.0, 4.0, 0.0),
        ..Transform::default()
    };
    let hit = sim.world.spawn((above, down.clone()));
    // On a body of its own: thrown from within it, and out.
    let own = slab(
        &mut sim,
        BodyType::Fixed,
        Vec3::new(20.0, 4.0, 0.0),
        Vec3::splat(0.5),
    );
    sim.world.insert_one(own, down).unwrap();
    sim.step().unwrap();
    for (entity, ends) in [(hit, 0..20), (own, 60..61)] {
        for drop in thrown(&sim, entity).drops.iter() {
            assert_eq!(drop.end, DropEnd::Gone);
            assert!(ends.contains(&drop.end_tick), "{drop:?}");
        }
    }
}

#[test]
fn a_delayed_burst_waits_and_what_dries_clear_despawns() {
    let mut sim = room(1);
    let mut fluids = Fluids::default();
    let quick = FluidProfile {
        dry_time: 0.5,
        ..FluidProfile::built_in("water").unwrap()
    };
    fluids.insert("water", quick).unwrap();
    let stain = FluidProfile {
        dry_time: 0.5,
        ..FluidProfile::built_in("blood").unwrap()
    };
    fluids.insert("blood", stain).unwrap();
    sim.resources.insert(fluids);
    let water = DropletBurst {
        fluid: "water".to_string(),
        delay: 0.1,
        despawn: true,
        ..burst()
    };
    let blood = DropletBurst {
        fluid: "blood".to_string(),
        ..water.clone()
    };
    let (water, blood) = (throw_at(&mut sim, water), throw_at(&mut sim, blood));
    sim.run(6).unwrap();
    let waiting = |sim: &Sim, e| {
        let burst = sim.world.get::<&DropletBurst>(e).unwrap();
        burst.thrown.is_none()
    };
    assert!(waiting(&sim, water));
    sim.step().unwrap();
    assert!(!waiting(&sim, water));
    assert_eq!(thrown(&sim, water).tick, 6);
    // Every drop lands within 2 seconds and is dry half a second on.
    sim.run(160).unwrap();
    assert!(!sim.world.contains(water), "dried clear");
    assert!(sim.world.contains(blood), "stains stay");
}

#[test]
fn queued_events_spawn_and_past_the_most_marks_the_oldest_go() {
    let mut sim = room(1);
    sim.step().unwrap();
    let many = DropletBurst {
        count: 1000,
        despawn: true,
        ..burst()
    };
    let queue = |sim: &mut Sim, event| {
        let queue = sim.resources.get_mut::<FluidEventQueue>().unwrap();
        queue.0.push(event);
    };
    let mut ages = Vec::new();
    for _ in 0..4 {
        let event = FluidEvent::Burst {
            position: Vec3::new(0.0, 1.0, 0.0),
            burst: many.clone(),
            from: None,
        };
        queue(&mut sim, event);
        sim.step().unwrap();
        ages = sim
            .world
            .query::<&DropletBurst>()
            .iter()
            .map(|(_, b)| b.thrown.as_ref().unwrap().ticks)
            .collect();
        ages.sort();
    }
    assert_eq!(ages, [0, 1, 2], "the oldest of four made way");
    let decal = Decal {
        despawn: true,
        ..Decal::new("water", [1.0, 1.0])
    };
    let event = FluidEvent::Decal {
        transform: Transform::default(),
        decal,
    };
    queue(&mut sim, event);
    sim.step().unwrap();
    assert_eq!(sim.world.query::<&Decal>().iter().count(), 1);
}

#[test]
fn bad_fluids_and_a_missing_physics_fail_the_tick_by_entity() {
    let code = |sim: &mut Sim| sim.step().unwrap_err().1;
    let mut a = room(1);
    a.world
        .spawn((Transform::default(), Decal::new("lava", [1.0, 1.0])));
    let error = code(&mut a);
    assert_eq!(error.code, "FLUID_UNKNOWN_PROFILE");
    assert!(error.entity.is_some() && error.message.contains("water"));

    let mut b = room(1);
    b.world
        .spawn((Transform::default(), Decal::new("water", [0.0, 1.0])));
    assert_eq!(code(&mut b).code, "FLUID_INVALID_DECAL");

    let mut c = room(1);
    throw_at(
        &mut c,
        DropletBurst {
            count: 0,
            ..burst()
        },
    );
    assert_eq!(code(&mut c).code, "FLUID_INVALID_BURST");

    let mut d = Sim::new(1, DT);
    d.scheduler_mut().add_system("fluids", fluids_step);
    throw_at(&mut d, burst());
    assert_eq!(code(&mut d).code, "FLUID_NO_PHYSICS");
}
