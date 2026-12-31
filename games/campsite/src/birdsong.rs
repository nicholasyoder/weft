//! Birds calling from around the clearing: `Birdsong` picks one of its
//! calls at a random moment and a random distance, then waits a random gap
//! before the next, all drawn from the sim's seeded RNG, so a given seed
//! always gives the same chorus (`campsite mix` is reproducible).
//!
//! Each call is a one-shot pushed onto `SoundEventQueue`, the same queue
//! Lua's `engine.play_sound` feeds, so `audio` must run after `birdsong` in
//! the scene's system order to play it the same tick. With `distance` set,
//! each call is placed in the world (ADR-0062, P25): somewhere on a ring
//! around the entity's `Transform`, `height` up, attenuated and panned by
//! the entity's `AudioSpatial` for wherever the player stands.

use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::{SoundEvent, SoundEventQueue, Transform};
use glam::Vec3;
use rand::Rng;
use serde::{Deserialize, Serialize};

/// One recorded call: an audio clip in the store, and its volume when the
/// bird is as close as it gets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BirdCall {
    pub clip: String,
    #[serde(default = "one")]
    pub volume: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "BirdsongFields")]
pub struct Birdsong {
    /// Picked from evenly.
    pub calls: Vec<BirdCall>,
    /// Seconds between calls, drawn evenly from `min_gap..=max_gap`. The
    /// first call comes within `max_gap` of the start.
    pub min_gap: f32,
    pub max_gap: f32,
    /// The farthest bird's share of a call's volume: each call is scaled
    /// by a factor drawn evenly from `quietest..=1`.
    pub quietest: f32,
    /// Meters from the entity's `Transform`, `[nearest, farthest]`: when
    /// set, each call is placed at a random bearing and a distance drawn
    /// evenly from this range, and the entity's `AudioSpatial` attenuates
    /// and pans it. Unset, calls are unplaced, heard dead centre.
    pub distance: Option<[f32; 2]>,
    /// Meters above the entity's `Transform` a placed call comes from,
    /// `[lowest, highest]`, drawn evenly (the trees' branches).
    pub height: [f32; 2],
    /// The tick of the next call. Unset in a scene file: the first tick
    /// draws it.
    pub next_call: Option<u64>,
}

fn one() -> f32 {
    1.0
}

/// [`Birdsong`] as a scene file spells it, checked before it's accepted,
/// so a bad value fails the scene load (`SCENE_COMPONENT_ERROR`) instead
/// of a silent or panicking chorus.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BirdsongFields {
    calls: Vec<BirdCall>,
    min_gap: f32,
    max_gap: f32,
    #[serde(default = "one")]
    quietest: f32,
    #[serde(default)]
    distance: Option<[f32; 2]>,
    #[serde(default)]
    height: [f32; 2],
    #[serde(default)]
    next_call: Option<u64>,
}

/// Whether `[low, high]` is a finite, non-negative, non-empty range.
fn is_range(r: [f32; 2]) -> bool {
    r.iter().all(|v| v.is_finite() && *v >= 0.0) && r[0] <= r[1]
}

impl TryFrom<BirdsongFields> for Birdsong {
    type Error = String;

    fn try_from(f: BirdsongFields) -> Result<Self, String> {
        if f.calls.is_empty() {
            return Err("Birdsong needs at least one call".into());
        }
        if let Some(call) = f
            .calls
            .iter()
            .find(|c| !(c.volume.is_finite() && c.volume >= 0.0))
        {
            return Err(format!(
                "Birdsong call volume must be a finite, non-negative number (got {} for clip {})",
                call.volume, call.clip
            ));
        }
        if !(f.min_gap.is_finite()
            && f.min_gap > 0.0
            && f.max_gap.is_finite()
            && f.max_gap >= f.min_gap)
        {
            return Err(format!(
                "Birdsong gaps must be finite seconds with 0 < min_gap <= max_gap (got {}..{})",
                f.min_gap, f.max_gap
            ));
        }
        if !(0.0..=1.0).contains(&f.quietest) {
            return Err(format!(
                "Birdsong quietest must be within 0..1 (got {})",
                f.quietest
            ));
        }
        if let Some(distance) = f.distance.filter(|d| !is_range(*d)) {
            return Err(format!(
                "Birdsong distance must be finite meters with 0 <= nearest <= farthest (got {distance:?})"
            ));
        }
        if !is_range(f.height) {
            return Err(format!(
                "Birdsong height must be finite meters with 0 <= lowest <= highest (got {:?})",
                f.height
            ));
        }
        Ok(Self {
            calls: f.calls,
            min_gap: f.min_gap,
            max_gap: f.max_gap,
            quietest: f.quietest,
            distance: f.distance,
            height: f.height,
            next_call: f.next_call,
        })
    }
}

impl engine_cli::registry::Named for Birdsong {
    const NAME: &'static str = "Birdsong";
}

/// Schedules and sounds every `Birdsong`'s calls. Runs before "audio".
pub fn birdsong_system(args: &mut SystemArgs) -> Result<(), SystemError> {
    let ticks = |seconds: f32| (seconds / args.dt).round().max(1.0) as u64;
    let mut singers: Vec<(hecs::Entity, Birdsong)> = args
        .world
        .query::<&Birdsong>()
        .iter()
        .map(|(e, b)| (e, b.clone()))
        .collect();
    singers.sort_by_key(|(e, _)| e.to_bits());

    let mut events = Vec::new();
    for (entity, song) in &mut singers {
        let next = match song.next_call {
            Some(next) => next,
            None => args.tick + ticks(args.rng.gen_range(0.0..=song.max_gap)),
        };
        if args.tick < next {
            song.next_call = Some(next);
            continue;
        }
        let call = &song.calls[args.rng.gen_range(0..song.calls.len())];
        let quieter = args.rng.gen_range(song.quietest..=1.0);
        let position = match song.distance {
            Some([near, far]) => {
                let centre = args
                    .world
                    .get::<&Transform>(*entity)
                    .map(|t| t.position)
                    .map_err(|_| {
                        SystemError::new(
                            "BIRDSONG_WITHOUT_TRANSFORM",
                            "a Birdsong with a distance places its calls around its Transform, and has none",
                        )
                    })?;
                let bearing = args.rng.gen_range(0.0..std::f32::consts::TAU);
                let r = args.rng.gen_range(near..=far);
                let up = args.rng.gen_range(song.height[0]..=song.height[1]);
                Some(centre + Vec3::new(bearing.cos() * r, up, bearing.sin() * r))
            }
            None => None,
        };
        events.push(SoundEvent {
            entity: *entity,
            clip: call.clip.clone(),
            volume: call.volume * quieter,
            position,
            speed: 1.0,
        });
        song.next_call = Some(args.tick + ticks(args.rng.gen_range(song.min_gap..=song.max_gap)));
    }

    args.resources
        .get_or_insert_with(SoundEventQueue::default)
        .0
        .extend(events);
    for (entity, song) in singers {
        if let Ok(mut b) = args.world.get::<&mut Birdsong>(entity) {
            *b = song;
        }
    }
    Ok(())
}
