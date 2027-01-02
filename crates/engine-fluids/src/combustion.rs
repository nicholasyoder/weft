//! The `combustion` system (ADR-0130): keeps each [`Combustion`]'s clock,
//! fires it when it's asked to, remembers where it was while it burns, looks
//! up what's solid round it, and takes the burnt-out ones away. The gas
//! itself is the renderer's.

use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::{entity_label, Combustion, CombustionTrack, Transform};
use engine_physics::PhysicsState;

/// The `combustion` system. After "physics" and after what moves, aims and
/// fires them, so that each burns where it's drawn in the tick it's fired.
pub fn combustion_step(args: &mut SystemArgs) -> Result<(), SystemError> {
    let physics = args.resources.get::<PhysicsState>();
    let mut found: Vec<hecs::Entity> = args
        .world
        .query::<(&Combustion, &Transform)>()
        .iter()
        .map(|(e, _)| e)
        .collect();
    found.sort_by_key(|e| e.to_bits());
    for entity in found {
        let mut track = match args.world.get::<&mut CombustionTrack>(entity) {
            Ok(mut track) => std::mem::take(&mut *track),
            Err(_) => CombustionTrack::default(),
        };
        let transform = *args.world.get::<&Transform>(entity).expect("found with it");
        let checked = {
            let mut it = args
                .world
                .get::<&mut Combustion>(entity)
                .expect("found with it");
            let placed = transform.position.is_finite()
                && transform.rotation.is_finite()
                && transform.rotation.length() > 1e-6;
            let checked = it.validate().and_then(|()| match placed {
                true => Ok(()),
                false => Err(format!("its Transform must be finite (got {transform:?})")),
            });
            if checked.is_ok() {
                step(&mut it, &mut track, &transform, physics, args.tick);
            }
            checked.map(|()| it.despawn && track.is_finished(&it))
        };
        match checked {
            Err(reason) => {
                let label = entity_label(args.world, entity);
                let message = format!("entity '{label}': {reason}");
                return Err(SystemError::new("COMBUSTION_INVALID", message).with_entity(label));
            }
            Ok(true) => {
                let _ = args.world.despawn(entity);
            }
            Ok(false) => {
                let _ = args.world.insert_one(entity, track);
            }
        }
    }
    Ok(())
}

fn step(
    it: &mut Combustion,
    track: &mut CombustionTrack,
    transform: &Transform,
    physics: Option<&PhysicsState>,
    tick: u64,
) {
    let at = transform.position;
    let turn = (transform.rotation * it.aim).normalize();
    track.advance(it, tick, at, turn);
    let Some(physics) = physics.filter(|_| it.solids && track.woke().is_some()) else {
        return;
    };
    let revision = physics.fixed_revision();
    if let Some(region) = track.wants_solids(it.low(at, turn), it.extent(), revision) {
        let solids = physics.fixed_solids(region[0], region[1]);
        track.set_solids(region, revision, solids);
    }
}
