//! `PhysicsState::move_character` is stopped by what its collider would
//! collide with in the solver, and by nothing its collision groups leave
//! out: a hitbox with `filter = 0` (ADR-0119), its own or another's, isn't
//! in its way.

use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::{hecs, sim::Sim, Transform};
use engine_physics::{
    physics_step, physics_sync, BodyType, CharacterSettings, Collider, ColliderShape, PhysicsState,
    RigidBody,
};
use glam::{Quat, Vec3};

struct Walker;
/// A hitbox kept this far from the walker, as `animation` keeps one that's
/// `AttachedTo` a joint.
struct Limb(Vec3);

const START: Vec3 = Vec3::new(0.0, 0.62, 0.0);

fn walk(args: &mut SystemArgs) -> Result<(), SystemError> {
    let walker = args.world.query::<&Walker>().iter().next().unwrap().0;
    // Down by about what gravity asks of it on the ground in a tick.
    let step = Vec3::new(0.0, -0.01, -2.0 * args.dt);
    let physics = args.resources.get_mut::<PhysicsState>().unwrap();
    physics.move_character(walker, step)?;
    Ok(())
}

fn attach(args: &mut SystemArgs) -> Result<(), SystemError> {
    let walker = args.world.query::<&Walker>().iter().next().unwrap().0;
    let from = args.world.get::<&Transform>(walker).unwrap().position;
    let physics = args.resources.get_mut::<PhysicsState>().unwrap();
    for (limb, (Limb(offset), at)) in args.world.query_mut::<(&Limb, &mut Transform)>() {
        at.position = from + *offset;
        physics.sync_attached_hitbox(limb, at.position, Quat::IDENTITY)?;
    }
    Ok(())
}

fn body(body_type: BodyType) -> RigidBody {
    RigidBody {
        body_type,
        linear_damping: 0.0,
        angular_damping: 0.0,
    }
}

fn grouped(shape: ColliderShape, (membership, filter): (u32, u32)) -> Collider {
    Collider {
        membership,
        filter,
        ..Collider::new(shape)
    }
}

const DEFAULT: (u32, u32) = (1, u32::MAX);
const HITBOX: (u32, u32) = (8, 0);

/// A floor and a walker in these groups, with `more` in the scene, after
/// two seconds' walk toward -Z (4 m with nothing in the way).
fn walked(groups: (u32, u32), more: impl FnOnce(&mut hecs::World)) -> (Vec3, Option<hecs::Entity>) {
    let mut sim = Sim::new(1, 1.0 / 60.0);
    let scheduler = sim.scheduler_mut();
    scheduler.add_tick_start("physics", physics_sync);
    scheduler.add_system("walk", walk);
    scheduler.add_system("physics", physics_step);
    scheduler.add_system("attach", attach);
    sim.world.spawn((
        body(BodyType::Fixed),
        Collider::new(ColliderShape::HalfSpace {}),
        Transform::default(),
    ));
    let capsule = ColliderShape::Capsule {
        half_height: 0.25,
        radius: 0.35,
    };
    let walker = sim.world.spawn((
        Walker,
        body(BodyType::KinematicPositionBased),
        grouped(capsule, groups),
        CharacterSettings {
            step_height: 0.25,
            ..CharacterSettings::default()
        },
        Transform::from_position(START),
    ));
    more(&mut sim.world);
    sim.run(120).unwrap();
    let at = sim.world.get::<&Transform>(walker).unwrap().position;
    let physics = sim.resources.get::<PhysicsState>().unwrap();
    (at, physics.ground_entity(walker))
}

/// A box across the way, its near face at z = -1.5 and its top at `height`.
fn across(world: &mut hecs::World, height: f32, body_type: BodyType, groups: (u32, u32)) {
    let half_extents = Vec3::new(2.0, height / 2.0, 2.0);
    world.spawn((
        body(body_type),
        grouped(ColliderShape::Box { half_extents }, groups),
        Transform::from_position(Vec3::new(0.0, height / 2.0, -3.5)),
    ));
}

#[test]
fn a_walker_isnt_stopped_by_its_own_hitboxes() {
    let alone = walked(DEFAULT, |_| {});
    assert!((alone.0.z + 4.0).abs() < 0.05, "{alone:?}");
    for offset in [
        Vec3::new(0.3, 0.0, -0.35),
        Vec3::new(0.0, 0.0, -0.48),
        Vec3::new(0.0, 0.0, -0.3),
        Vec3::new(0.0, 0.1, 0.0),
        Vec3::new(0.3, -0.3, -0.3),
        Vec3::new(0.0, -0.6, 0.0),
    ] {
        let carrying = walked(DEFAULT, |world| {
            world.spawn((
                Limb(offset),
                body(BodyType::KinematicPositionBased),
                grouped(ColliderShape::Sphere { radius: 0.12 }, HITBOX),
                Transform::from_position(START + offset),
            ));
        });
        // To the bit, and standing on the floor, not on the hitbox.
        assert_eq!(carrying, alone, "hitbox at {offset}");
    }
}

#[test]
fn a_walker_isnt_stopped_by_anothers_hitbox() {
    let alone = walked(DEFAULT, |_| {});
    for body_type in [BodyType::Fixed, BodyType::KinematicPositionBased] {
        // A wall of one, and one low enough to step onto.
        for height in [2.0, 0.2] {
            let past = walked(DEFAULT, |w| across(w, height, body_type, HITBOX));
            assert_eq!(past, alone, "{body_type:?}, {height} m");
        }
    }
}

#[test]
fn a_walker_is_stopped_only_where_both_sides_groups_meet() {
    let wall = |walker, wall| walked(walker, |w| across(w, 2.0, BodyType::Fixed, wall)).0;
    let stopped = wall(DEFAULT, DEFAULT);
    // At the face, its own radius and a skin short of it.
    assert!((-1.15..-1.12).contains(&stopped.z), "{stopped}");
    // The floor is in group 1, so each walker's filter has it.
    for (own, other) in [
        (DEFAULT, (4, u32::MAX)),
        ((2, u32::MAX), (1, 2)),
        ((2, 1 | 4), (4, 2)),
    ] {
        assert_eq!(wall(own, other), stopped, "{own:?} {other:?}");
    }
    // One side asking isn't enough, either way round.
    for (own, other) in [
        ((2, 1), (4, u32::MAX)),
        ((2, u32::MAX), (1, 1)),
        ((2, 1), (4, 1)),
    ] {
        let z = wall(own, other).z;
        assert!((z + 4.0).abs() < 0.05, "{own:?} {other:?}: {z}");
    }
}

#[test]
fn a_walker_climbs_a_step_its_groups_meet_and_hitboxes_dont_hinder_it() {
    let (plain, step) = walked(DEFAULT, |w| across(w, 0.2, BodyType::Fixed, DEFAULT));
    assert!(plain.z < -3.5 && plain.y > 0.78, "{plain}");
    let (grouped_up, on) = walked((2, 1 | 4), |w| across(w, 0.2, BodyType::Fixed, (4, 2)));
    assert_eq!((grouped_up, on), (plain, step));
    // A hitbox over the tread, where the step-up's own sweeps go.
    let (through, on) = walked(DEFAULT, |w| {
        across(w, 0.2, BodyType::Fixed, DEFAULT);
        across(w, 1.5, BodyType::KinematicPositionBased, HITBOX);
    });
    assert_eq!((through, on), (plain, step));
}
