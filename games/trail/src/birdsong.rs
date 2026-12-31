//! Birds calling from the firs around the walker (trail M3). The campsite's
//! `Birdsong` (`games/campsite/src/birdsong.rs`) rings one clearing's
//! centre; a 400 m hillside has no centre, so here each call is aimed at a
//! point around the listener (the scene's one `Camera`, which the
//! first-person rig carries) and comes from the `Perch` nearest that point:
//! a fir's crown, at a height drawn from the perch's range. Wherever the
//! player walks, the birds are in the trees around them.
//!
//! Every choice (when, which call, how loud, where) is drawn from the sim's
//! seeded RNG, so a seed always gives the same chorus for the same walk
//! (`trail mix` and `trail test` are reproducible). Each call is a placed
//! one-shot pushed onto `SoundEventQueue` (ADR-0062), attenuated and panned
//! by the `Birdsong` entity's `AudioSpatial`, so "audio" must run after
//! "birdsong" in the scene's system order to play it the same tick.
//!
//! A placed one-shot isn't dumped as `AudioHeard` (ADR-0062), so the last
//! call is kept on the component, with how it was heard when it started:
//! `inspect` shows where the latest bird is and how loud.

use engine_audio::{hear, AudioHeard, AudioSpatial, Listener};
use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::{entity_label, Camera, SoundEvent, SoundEventQueue, Transform};
use glam::Vec3;
use rand::Rng;
use serde::{Deserialize, Serialize};

/// One recorded call: an audio clip in the store, and its volume when the
/// bird is within its `AudioSpatial`'s `min_distance`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BirdCall {
    pub clip: String,
    #[serde(default = "one")]
    pub volume: f32,
}

/// Where a bird can sit: on a fir's trunk entity, `height` metres above
/// its `Transform` (scaled with it), drawn evenly from `[lowest,
/// highest]`. The generator (`assets-src/hillside.py`) puts one on every
/// fir, over the crown's height.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "PerchFields")]
pub struct Perch {
    pub height: [f32; 2],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PerchFields {
    height: [f32; 2],
}

impl TryFrom<PerchFields> for Perch {
    type Error = String;

    fn try_from(f: PerchFields) -> Result<Self, String> {
        if !is_range(f.height) {
            return Err(format!(
                "Perch height must be finite metres with 0 <= lowest <= highest (got {:?})",
                f.height
            ));
        }
        Ok(Self { height: f.height })
    }
}

impl engine_cli::registry::Named for Perch {
    const NAME: &'static str = "Perch";
}

/// The latest call: when, which clip, the perch it came from, where, and
/// how the listener heard it as it started (the `AudioHeard` the mixer
/// applied on its first tick).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LastCall {
    pub tick: u64,
    pub clip: String,
    pub perch: String,
    pub position: [f32; 3],
    pub heard: AudioHeard,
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
    /// The quietest singer's share of a call's volume: each call is
    /// scaled by a factor drawn evenly from `quietest..=1`, on top of its
    /// distance's attenuation.
    pub quietest: f32,
    /// Metres along the ground from the listener, `[nearest, farthest]`:
    /// each call is aimed at a random bearing and a distance drawn evenly
    /// from this range.
    pub distance: [f32; 2],
    /// Metres from the aimed-at point the nearest `Perch` may be. With
    /// none that close (the open top of the hill, the edge of the wood)
    /// that call is skipped.
    pub reach: f32,
    /// The tick of the next call. Unset in a scene file: the first tick
    /// draws it.
    pub next_call: Option<u64>,
    /// Computed: the latest call. Unset in a scene file.
    pub last_call: Option<LastCall>,
}

fn one() -> f32 {
    1.0
}

fn default_reach() -> f32 {
    8.0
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
    distance: [f32; 2],
    #[serde(default = "default_reach")]
    reach: f32,
    #[serde(default)]
    next_call: Option<u64>,
    #[serde(default)]
    last_call: Option<LastCall>,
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
        if !is_range(f.distance) {
            return Err(format!(
                "Birdsong distance must be finite metres with 0 <= nearest <= farthest (got {:?})",
                f.distance
            ));
        }
        if !(f.reach.is_finite() && f.reach > 0.0) {
            return Err(format!(
                "Birdsong reach must be a positive number of metres (got {})",
                f.reach
            ));
        }
        Ok(Self {
            calls: f.calls,
            min_gap: f.min_gap,
            max_gap: f.max_gap,
            quietest: f.quietest,
            distance: f.distance,
            reach: f.reach,
            next_call: f.next_call,
            last_call: f.last_call,
        })
    }
}

impl engine_cli::registry::Named for Birdsong {
    const NAME: &'static str = "Birdsong";
}

/// The scene's one camera, as the audio system hears from it.
fn listener(world: &hecs::World) -> Result<Listener, SystemError> {
    let mut cameras = world.query::<(&Camera, &Transform)>();
    let mut it = cameras.iter();
    match (it.next(), it.next()) {
        (Some((_, (camera, transform))), None) => Ok(Listener::from_camera(transform, camera)),
        (None, _) => Err(SystemError::new(
            "BIRDSONG_NO_LISTENER",
            "Birdsong places its calls around the scene's camera, and there is none",
        )),
        (Some(_), Some(_)) => Err(SystemError::new(
            "BIRDSONG_MULTIPLE_LISTENERS",
            "Birdsong places its calls around the scene's one camera, and there are several",
        )),
    }
}

/// The `Perch` whose foot is nearest `point` along the ground, within
/// `reach`: its entity, `Transform` and height range.
fn nearest_perch(
    world: &hecs::World,
    point: Vec3,
    reach: f32,
) -> Option<(hecs::Entity, Transform, [f32; 2])> {
    let mut best: Option<(f32, hecs::Entity, Transform, [f32; 2])> = None;
    for (entity, (perch, transform)) in world.query::<(&Perch, &Transform)>().iter() {
        let dx = transform.position.x - point.x;
        let dz = transform.position.z - point.z;
        let d2 = dx * dx + dz * dz;
        if d2 > reach * reach {
            continue;
        }
        // Ties go to the lower entity id, so the pick doesn't depend on
        // the query's order.
        let closer = match &best {
            None => true,
            Some((b, e, _, _)) => d2 < *b || (d2 == *b && entity.to_bits() < e.to_bits()),
        };
        if closer {
            best = Some((d2, entity, *transform, perch.height));
        }
    }
    best.map(|(_, e, t, h)| (e, t, h))
}

/// Schedules and sounds every `Birdsong`'s calls. Runs before "audio".
pub fn birdsong_system(args: &mut SystemArgs) -> Result<(), SystemError> {
    let ticks = |seconds: f32| (seconds / args.dt).round().max(1.0) as u64;
    let mut singers: Vec<(hecs::Entity, Birdsong, AudioSpatial)> = args
        .world
        .query::<(&Birdsong, &AudioSpatial)>()
        .iter()
        .map(|(e, (b, s))| (e, b.clone(), *s))
        .collect();
    singers.sort_by_key(|(e, _, _)| e.to_bits());

    let mut events = Vec::new();
    for (entity, song, spatial) in &mut singers {
        let next = match song.next_call {
            Some(next) => next,
            None => args.tick + ticks(args.rng.gen_range(0.0..=song.max_gap)),
        };
        song.next_call = Some(next);
        if args.tick < next {
            continue;
        }
        song.next_call = Some(args.tick + ticks(args.rng.gen_range(song.min_gap..=song.max_gap)));
        // Every draw is made whether or not a perch is found, so a skipped
        // call doesn't shift the rest of the chorus.
        let call = song.calls[args.rng.gen_range(0..song.calls.len())].clone();
        let quieter = args.rng.gen_range(song.quietest..=1.0);
        let bearing = args.rng.gen_range(0.0..std::f32::consts::TAU);
        let r = args.rng.gen_range(song.distance[0]..=song.distance[1]);
        let up: f32 = args.rng.gen_range(0.0..=1.0);

        let listener = listener(args.world)?;
        let aim = listener.position + Vec3::new(bearing.cos() * r, 0.0, bearing.sin() * r);
        let Some((perch, transform, height)) = nearest_perch(args.world, aim, song.reach) else {
            continue;
        };
        let lift = (height[0] + (height[1] - height[0]) * up) * transform.scale.y;
        let position = transform.position + Vec3::Y * lift;
        song.last_call = Some(LastCall {
            tick: args.tick,
            clip: call.clip.clone(),
            perch: entity_label(args.world, perch),
            position: position.to_array(),
            heard: hear(&listener, position, spatial),
        });
        events.push(SoundEvent {
            entity: *entity,
            clip: call.clip,
            volume: call.volume * quieter,
            position: Some(position),
            speed: 1.0,
        });
    }

    args.resources
        .get_or_insert_with(SoundEventQueue::default)
        .0
        .extend(events);
    for (entity, song, _) in singers {
        if let Ok(mut b) = args.world.get::<&mut Birdsong>(entity) {
            if *b != song {
                *b = song;
            }
        }
    }
    Ok(())
}
