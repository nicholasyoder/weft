//! The `fluids` system (ADR-0110): throws [`DropletBurst`]s, following each
//! drop's arc through the physics world once, to what it will hit; ages
//! [`Decal`]s as they dry; and spawns what scripts asked for. In a
//! [`FluidVolume`] it floats what has a `Buoyancy` and moves the ripples
//! (ADR-0112).

mod burst;
mod combustion;
mod ribbons;
mod ripples;
mod sounds;

pub use combustion::combustion_step;
pub use ribbons::ribbons_step;
pub use sounds::WaterSounds;

use std::sync::Arc;

use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::{
    entity_label, AudioSettings, Camera, Decal, DropletBurst, FluidEvent, FluidEventQueue,
    FluidVolume, Fluids, SoundEventQueue, Stream, Thrown, Transform,
};
use engine_physics::{float_bodies, water_time, PhysicsState, Waters};
use rand::Rng;

/// At most this many marks and drops of entities that despawn when they're
/// done (everything a script spawns): past it, the oldest make way. Below
/// what the renderer draws, so a scene's own always fit beside them.
pub const MAX_PASSING_MARKS: usize = 3072;

/// The `fluids` system. Each tick it ages every mark by `dt`, spawns what
/// scripts queued on the last one, and throws each burst that's due. Runs
/// beside "physics" in any order: bodies are registered before every
/// system.
pub fn fluids_step(args: &mut SystemArgs) -> Result<(), SystemError> {
    let fluids = args.resources.required::<Fluids>().clone();
    let queue = args.resources.get_or_insert_with(FluidEventQueue::default);
    let events = std::mem::take(&mut queue.0);

    check(args.world, &fluids)?;
    for (_, decal) in args.world.query_mut::<&mut Decal>() {
        decal.age += args.dt;
    }
    for (_, burst) in args.world.query_mut::<&mut DropletBurst>() {
        if let Some(thrown) = &mut burst.thrown {
            thrown.ticks += 1;
            thrown.age = thrown.ticks as f32 * args.dt;
        }
    }

    // What a burst's drops leave without hitting.
    let mut leaving = Vec::new();
    for event in events {
        match event {
            FluidEvent::Decal { transform, decal } => {
                args.world.spawn((transform, decal));
            }
            FluidEvent::Burst {
                position,
                burst,
                from,
            } => {
                let transform = Transform {
                    position,
                    ..Transform::default()
                };
                leaving.push((args.world.spawn((transform, burst)), from));
            }
        }
    }
    check(args.world, &fluids)?;

    let waters = Waters::of(args.world, water_time(args.tick, args.dt));
    if let Some(physics) = args.resources.get_mut::<PhysicsState>() {
        float_bodies(args.world, physics, &waters, &fluids, args.dt)?;
    }
    let physics = args.resources.get::<PhysicsState>();
    let met = ripples::step(args.world, physics, &waters, &fluids, args.tick, args.dt)?;
    if !met.heard.is_empty() {
        let queue = args.resources.get_or_insert_with(SoundEventQueue::default);
        sounds::play(args.world, met.heard, queue);
    }
    muffle(args, &waters);
    for splash in met.splashes {
        let transform = Transform {
            position: splash.position,
            ..Transform::default()
        };
        let burst = args.world.spawn((transform, splash.burst));
        leaving.push((burst, Some(splash.from)));
    }

    let mut due = Vec::new();
    for (entity, (burst, _)) in args.world.query_mut::<(&mut DropletBurst, &Transform)>() {
        if burst.thrown.is_some() {
            continue;
        }
        if burst.delay > args.dt * 0.5 {
            burst.delay = (burst.delay - args.dt).max(0.0);
            continue;
        }
        due.push(entity);
    }
    due.sort_by_key(|e| e.to_bits());
    for entity in due {
        let from = leaving
            .iter()
            .find(|(burst, _)| *burst == entity)
            .map_or(Some(entity), |(_, from)| *from);
        throw(args, &fluids, &waters, entity, from)?;
    }

    let done = despawnable(args.world, &fluids);
    for entity in done {
        // Every one was found in the world just now.
        let _ = args.world.despawn(entity);
    }
    Ok(())
}

/// Seconds sound takes to close over as the listener goes under.
const GOING_UNDER: f32 = 0.12;

/// Muffles what's heard while the camera is under water (ADR-0115). A scene
/// without any leaves `AudioSettings::muffled` to whoever sets it.
fn muffle(args: &mut SystemArgs, waters: &Waters) {
    if waters.is_empty() {
        return;
    }
    let eye = args
        .world
        .query::<(&Camera, &Transform)>()
        .iter()
        .min_by_key(|(e, _)| e.to_bits())
        .map(|(_, (_, t))| t.position);
    let under = eye.is_some_and(|p| p.is_finite() && waters.over(p).is_some());
    let settings = args.resources.get_or_insert_with(AudioSettings::default);
    let step = args.dt / GOING_UNDER;
    settings.muffled = match under {
        true => (settings.muffled + step).min(1.0),
        false => (settings.muffled - step).max(0.0),
    };
}

/// Every decal and burst is of a fluid there is, and can be drawn: a
/// scene's were checked at load, but a system can write one.
fn check(world: &hecs::World, fluids: &Fluids) -> Result<(), SystemError> {
    let mut bad: Option<(hecs::Entity, &'static str, String)> = None;
    let mut see = |entity: hecs::Entity, code, fluid: &str, valid: Result<(), String>| {
        let problem = match fluids.get(fluid) {
            None => ("FLUID_UNKNOWN_PROFILE", fluids.unknown(fluid)),
            Some(_) => match valid {
                Ok(()) => return,
                Err(reason) => (code, reason),
            },
        };
        // The first by entity, whatever order the world keeps them in.
        if bad
            .as_ref()
            .is_none_or(|(first, ..)| entity.to_bits() < first.to_bits())
        {
            bad = Some((entity, problem.0, problem.1));
        }
    };
    for (entity, decal) in world.query::<&Decal>().iter() {
        see(
            entity,
            "FLUID_INVALID_DECAL",
            &decal.fluid,
            decal.validate(),
        );
    }
    for (entity, burst) in world.query::<&DropletBurst>().iter() {
        see(
            entity,
            "FLUID_INVALID_BURST",
            &burst.fluid,
            burst.validate(),
        );
    }
    for (entity, (volume, transform)) in world.query::<(&FluidVolume, Option<&Transform>)>().iter()
    {
        let valid = volume
            .validate()
            .and_then(|()| transform.map_or(Ok(()), FluidVolume::validate_transform));
        see(entity, "FLUID_INVALID_VOLUME", &volume.fluid, valid);
    }
    for (entity, (stream, transform)) in world.query::<(&Stream, Option<&Transform>)>().iter() {
        let valid = stream
            .validate()
            .and_then(|()| transform.map_or(Ok(()), FluidVolume::validate_transform));
        see(entity, "FLUID_INVALID_STREAM", &stream.fluid, valid);
    }
    for (entity, sounds) in world.query::<&WaterSounds>().iter() {
        see(entity, "FLUID_INVALID_SOUNDS", "water", sounds.validate());
    }
    match bad {
        None => Ok(()),
        Some((entity, code, reason)) => {
            let label = entity_label(world, entity);
            Err(SystemError::new(code, format!("entity '{label}': {reason}")).with_entity(label))
        }
    }
}

/// Throws `entity`'s burst: every drop's arc followed to its end now.
fn throw(
    args: &mut SystemArgs,
    fluids: &Fluids,
    waters: &Waters,
    entity: hecs::Entity,
    from: Option<hecs::Entity>,
) -> Result<(), SystemError> {
    let failed = |world: &hecs::World, code, message: String| {
        let label = entity_label(world, entity);
        SystemError::new(code, format!("entity '{label}': {message}")).with_entity(label)
    };
    let (burst, transform) = {
        let mut query = args
            .world
            .query_one::<(&DropletBurst, &Transform)>(entity)
            .expect("the burst is in the world");
        let (burst, transform) = query.get().expect("it has both");
        (burst.clone(), *transform)
    };
    if !(transform.position.is_finite() && transform.rotation.is_finite()) {
        return Err(failed(
            args.world,
            "FLUID_INVALID_BURST",
            format!("its Transform must be finite (got {transform:?})"),
        ));
    }
    let Some(physics) = args.resources.get::<PhysicsState>() else {
        return Err(failed(
            args.world,
            "FLUID_NO_PHYSICS",
            "a DropletBurst's drops land on what the scene's physics holds: add the \"physics\" \
             system"
                .to_string(),
        ));
    };
    let fluid = fluids.get(&burst.fluid).expect("checked");
    let seed = burst.seed.unwrap_or_else(|| args.rng.gen());
    let drops = burst::trace(
        &burst,
        &transform,
        fluid,
        seed,
        args.dt,
        &burst::Scene {
            world: args.world,
            physics,
            from: from.filter(|&e| physics.has_body(e)),
            waters,
        },
    )
    .map_err(|e| failed(args.world, e.code(), e.to_string()))?;
    let thrown = Thrown {
        tick: args.tick,
        ticks: 0,
        age: 0.0,
        drops: Arc::from(drops),
    };
    args.world
        .get::<&mut DropletBurst>(entity)
        .expect("the burst is in the world")
        .thrown = Some(thrown);
    Ok(())
}

/// Entities that asked to be despawned when they're done and are, and,
/// past `MAX_PASSING_MARKS`, the oldest that asked.
fn despawnable(world: &hecs::World, fluids: &Fluids) -> Vec<hecs::Entity> {
    let mut done = Vec::new();
    // `(age, entity, marks)` of the rest.
    let mut passing: Vec<(f32, hecs::Entity, usize)> = Vec::new();
    for (entity, decal) in world.query::<&Decal>().iter() {
        if !decal.despawn {
            continue;
        }
        let fluid = fluids.get(&decal.fluid).expect("checked");
        match fluid.gone(fluid.dryness(decal.age, decal.dry_rate)) {
            true => done.push(entity),
            false => passing.push((decal.age, entity, 1)),
        }
    }
    for (entity, burst) in world.query::<&DropletBurst>().iter() {
        let Some(thrown) = burst.thrown.as_ref().filter(|_| burst.despawn) else {
            continue;
        };
        let fluid = fluids.get(&burst.fluid).expect("checked");
        match burst::shown(thrown, fluid, burst.dry_rate) {
            0 => done.push(entity),
            n => passing.push((thrown.age, entity, n)),
        }
    }
    let mut total: usize = passing.iter().map(|(.., n)| n).sum();
    if total > MAX_PASSING_MARKS {
        passing.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.to_bits().cmp(&b.1.to_bits())));
        for (_, entity, n) in passing {
            if total <= MAX_PASSING_MARKS {
                break;
            }
            total -= n;
            done.push(entity);
        }
    }
    done.sort_by_key(|e| e.to_bits());
    done
}

#[cfg(test)]
mod tests;
