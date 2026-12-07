use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::num::NonZeroUsize;

use engine_assets::{AssetError, AssetStore};
use engine_core::entity_label;
use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::{AssetsDir, AudioSettings, Camera, SoundEventQueue, Transform};
use glam::Vec3;
use kira::sound::static_sound::StaticSoundData;
use kira::{Frame, Tween};
use lru::LruCache;

/// Fixed capacity for `AudioCache::clips`, mirroring
/// `engine-render`'s `CACHE_CAPACITY` — bounds a long-running `engine
/// play`/`--watch` session against unbounded growth from hot-reloaded
/// clips (previously an unbounded `HashMap`).
const CLIP_CACHE_CAPACITY: NonZeroUsize = NonZeroUsize::new(256).unwrap();

use crate::backend::{AudioBackend, VoiceHandle};
use crate::components::{AudioSource, AudioSpatial, SoundsPlayed};
use crate::error::AudioError;
use crate::spatial::{hear, Listener};

/// Converts an `AssetError` (unresolvable clip hash) into the
/// `SystemError` `audio_step` returns — can't be a `From` impl
/// (`SystemError`/`AssetError` are both foreign to this crate, so the
/// orphan rules block it), so it's a plain function, mirroring
/// `engine-anim`'s identical helper.
fn asset_error_to_system_error(e: AssetError) -> SystemError {
    SystemError::new(e.code(), e.to_string())
}

/// Converts an `AudioError` (a corrupt/undecodable clip) into the
/// `SystemError` `audio_step` returns.
fn audio_error_to_system_error(e: AudioError) -> SystemError {
    SystemError::new(e.code(), e.to_string())
}

/// A started `AudioSource`: its voice, if a backend is playing it, and the
/// volume it started at (`AudioSource.volume` times its groups), which a
/// placed voice keeps while its gain changes (ADR-0062).
struct Started {
    voice: Option<VoiceHandle>,
    volume: f32,
}

/// A placed one-shot still sounding: it stays where it fired, and is
/// re-placed every tick as the listener moves (ADR-0062).
struct PlacedOneShot {
    voice: VoiceHandle,
    position: Vec3,
    spatial: AudioSpatial,
    volume: f32,
}

/// Lazily-decoded audio clips, held alongside per-entity "have I started
/// this `AudioSource` yet" tracking — the same "cache keyed by content
/// hash, decoded once, reused every tick" shape `engine-anim`'s
/// `AnimCache`/`engine-render`'s `*_cache` fields already use (see
/// ADR-0015/0016). Private: `engine-cli` only ever touches `AudioState`,
/// never this directly.
struct AudioCache {
    clips: LruCache<String, StaticSoundData>,
    /// The same clips mixed down to mono, for placed voices (ADR-0062):
    /// panning a stereo recording would drop one of its channels, so a
    /// placed sound is one point, heard through both ears.
    mono_clips: LruCache<String, StaticSoundData>,
    /// `voice` is `None` once started with no handle to stop later (batch
    /// commands with no backend at all); `Some` for either real backend,
    /// since both have a stoppable voice concept (see `VoiceHandle`).
    started: HashMap<hecs::Entity, Started>,
    one_shots: Vec<PlacedOneShot>,
}

impl Default for AudioCache {
    fn default() -> Self {
        Self {
            clips: LruCache::new(CLIP_CACHE_CAPACITY),
            mono_clips: LruCache::new(CLIP_CACHE_CAPACITY),
            started: HashMap::new(),
            one_shots: Vec::new(),
        }
    }
}

impl AudioCache {
    /// The clip at `hash`, decoded (and, for a placed voice, mixed down to
    /// mono) once and cached. An unresolvable hash is a structured
    /// `SystemError` built from the underlying `AssetError`; a
    /// resolvable-but-corrupt clip is a structured `SystemError` built from
    /// `AudioError::ClipDecodeFailed` — the same posture
    /// `AnimCache::ensure_clip`/`ensure_skeleton` establish, reused here
    /// instead of panicking. The returned data shares the cached frames.
    fn clip(
        &mut self,
        store: &AssetStore,
        hash: &str,
        mono: bool,
    ) -> Result<StaticSoundData, SystemError> {
        if mono {
            if let Some(clip) = self.mono_clips.get(hash) {
                return Ok(clip.clone());
            }
        } else if let Some(clip) = self.clips.get(hash) {
            return Ok(clip.clone());
        }
        let decoded = match self.clips.get(hash) {
            Some(clip) => clip.clone(),
            None => {
                let bytes = store.get(hash).map_err(asset_error_to_system_error)?;
                let decoded = StaticSoundData::from_cursor(Cursor::new(bytes)).map_err(|e| {
                    audio_error_to_system_error(AudioError::ClipDecodeFailed {
                        hash: hash.to_string(),
                        source: e,
                    })
                })?;
                self.clips.put(hash.to_string(), decoded.clone());
                decoded
            }
        };
        if !mono {
            return Ok(decoded);
        }
        let frames: Vec<Frame> = decoded.frames.iter().map(|f| f.as_mono()).collect();
        let mono_clip = StaticSoundData {
            frames: frames.into(),
            ..decoded
        };
        self.mono_clips.put(hash.to_string(), mono_clip.clone());
        Ok(mono_clip)
    }

    /// Mirrors `engine-physics`'s `evict_despawned`/ADR-0011: stops and
    /// forgets any tracked entity no longer present in `world`, in
    /// `Entity::to_bits()` order. Unlike the physics version, this also
    /// needs `backend` — a `VoiceHandle::Mix` id only means something
    /// through the live `Mixdown` it was issued from (the live backend's
    /// `StaticSoundHandle` is self-contained and needs no such lookup).
    /// Placed one-shots that have run out are forgotten too.
    fn evict_despawned(&mut self, world: &hecs::World, backend: Option<&mut AudioBackend>) {
        let mut stale: Vec<hecs::Entity> = self
            .started
            .keys()
            .copied()
            .filter(|e| !world.contains(*e))
            .collect();
        stale.sort_by_key(|e| e.to_bits());

        if let Some(backend) = backend.as_deref() {
            self.one_shots
                .retain(|shot| backend.is_playing(&shot.voice));
        }
        let mut mixdown = match backend {
            Some(AudioBackend::Mix(mixdown)) => Some(mixdown),
            _ => None,
        };
        for entity in stale {
            if let Some(Started {
                voice: Some(voice), ..
            }) = self.started.remove(&entity)
            {
                match voice {
                    VoiceHandle::Live(mut handle) => handle.stop(Tween::default()),
                    VoiceHandle::Mix(id) => {
                        if let Some(mixdown) = mixdown.as_deref_mut() {
                            mixdown.stop_voice(id);
                        }
                    }
                }
            }
        }
    }
}

/// The one `Resources` entry `audio_step` reads/writes. `backend` is
/// `None` for every batch command (`test`/`inspect`/`run`/`replay`) —
/// `cache` is private (mirrors `engine-physics::PhysicsState`'s
/// public-`world`-private-`bodies` shape).
#[derive(Default)]
pub struct AudioState {
    pub backend: Option<AudioBackend>,
    cache: AudioCache,
    dropped: u64,
    /// Sources the device refused, so each is counted once while it's
    /// tried again every tick.
    refused: HashSet<hecs::Entity>,
}

impl AudioState {
    pub fn with_backend(backend: AudioBackend) -> Self {
        Self {
            backend: Some(backend),
            ..Self::default()
        }
    }

    /// Sounds the live device refused (past its capacity, say), which
    /// `play` reports when it ends.
    pub fn dropped_sounds(&self) -> u64 {
        self.dropped
    }
}

/// Counts a sound the device refused, warning on the first.
fn drop_sound(dropped: &mut u64, why: &str) {
    if *dropped == 0 {
        eprintln!("warning: the audio device dropped a sound ({why})");
    }
    *dropped += 1;
}

/// The listener (ADR-0062): the scene's one `Camera`, found the first time
/// a placed sound needs it in a tick. Placing a sound in a scene with no
/// camera, or with several, fails loudly rather than guessing.
struct ListenerLookup(Option<Listener>);

impl ListenerLookup {
    fn get(&mut self, world: &hecs::World) -> Result<Listener, SystemError> {
        if let Some(listener) = self.0 {
            return Ok(listener);
        }
        let mut cameras: Vec<(hecs::Entity, Transform, Camera)> = world
            .query::<(&Transform, &Camera)>()
            .iter()
            .map(|(e, (t, c))| (e, *t, *c))
            .collect();
        cameras.sort_by_key(|(e, _, _)| e.to_bits());
        let listener = match cameras.as_slice() {
            [(_, transform, camera)] => Listener::from_camera(transform, camera),
            [] => return Err(audio_error_to_system_error(AudioError::NoListener)),
            more => {
                return Err(audio_error_to_system_error(AudioError::MultipleListeners(
                    more.len(),
                )))
            }
        };
        self.0 = Some(listener);
        Ok(listener)
    }
}

/// Where a placed `AudioSource` entity is: its `Transform`, which an
/// `AudioSpatial` needs.
fn source_position(world: &hecs::World, entity: hecs::Entity) -> Result<Vec3, SystemError> {
    world
        .get::<&Transform>(entity)
        .map(|t| t.position)
        .map_err(|_| {
            let label = entity_label(world, entity);
            audio_error_to_system_error(AudioError::SpatialWithoutTransform {
                entity: label.clone(),
            })
            .with_entity(label)
        })
}

/// Drains `engine.play_sound` one-shots, starts any not-yet-started
/// `AudioSource` loop, places every placed voice for the listener
/// (ADR-0062), evicts despawned entities' tracked voices, and (for the
/// offline `Mix` backend) advances the mixdown by `args.dt`. Registered
/// into `SystemRegistry` as `"audio"`.
///
/// Three things happen with or without a backend: draining the event
/// queue (so it never grows unbounded), writing a dumpable `SoundsPlayed`
/// snapshot per entity, and writing `AudioHeard` on every playing placed
/// source — this is what lets batch commands observe "which sounds fired"
/// and "how they're heard" without ever opening a real device (see
/// ADR-0016, ADR-0062).
pub fn audio_step(args: &mut SystemArgs) -> Result<(), SystemError> {
    let events = std::mem::take(
        &mut args
            .resources
            .get_or_insert_with(SoundEventQueue::default)
            .0,
    );
    apply_sounds_played(args.world, &events);

    let assets_dir = args.resources.get::<AssetsDir>().map(|a| a.0.clone());
    let settings = args
        .resources
        .get::<AudioSettings>()
        .copied()
        .unwrap_or_default();
    let state = args.resources.get_or_insert_with(AudioState::default);
    let mut listener = ListenerLookup(None);

    state
        .cache
        .evict_despawned(args.world, state.backend.as_mut());

    // With no backend (every batch command), audio is tracking-only, as
    // ADR-0016 describes: nothing plays, so no clip is read or decoded. A
    // scene's clips are only required where they're heard (`mix`, `play`),
    // the same way meshes and textures are only required by `render`. This
    // keeps `run`/`inspect`/`test` working without a game's fetched asset
    // store, which CI doesn't have.
    let mut playing = match (&mut state.backend, assets_dir) {
        (Some(backend), Some(dir)) => Some((backend, AssetStore::new(dir))),
        _ => None,
    };

    if let Some((backend, store)) = &mut playing {
        for event in &events {
            let spatial = args
                .world
                .get::<&AudioSpatial>(event.entity)
                .ok()
                .map(|s| *s);
            let position = match (event.position, spatial) {
                (Some(position), _) => Some(position),
                (None, Some(_)) => args
                    .world
                    .get::<&Transform>(event.entity)
                    .ok()
                    .map(|t| t.position),
                (None, None) => None,
            };
            let spatial = spatial.unwrap_or_default();
            let heard = match position {
                Some(position) => Some(hear(&listener.get(args.world)?, position, &spatial)),
                None => None,
            };
            let clip = state
                .cache
                .clip(store, &event.clip, heard.is_some())
                .map_err(|e| e.with_entity(entity_label(args.world, event.entity)))?;
            let volume = event.volume * settings.sfx * settings.master;
            let voice = backend
                .play_one_shot(&clip, volume, heard)
                .unwrap_or_else(|why| {
                    drop_sound(&mut state.dropped, &why);
                    None
                });
            if let (Some(voice), Some(position)) = (voice, position) {
                state.cache.one_shots.push(PlacedOneShot {
                    voice,
                    position,
                    spatial,
                    volume,
                });
            }
        }
    }

    let mut sources: Vec<(hecs::Entity, AudioSource, Option<AudioSpatial>)> = args
        .world
        .query::<(&AudioSource, Option<&AudioSpatial>)>()
        .iter()
        .map(|(e, (s, spatial))| (e, s.clone(), spatial.copied()))
        .collect();
    sources.sort_by_key(|(e, _, _)| e.to_bits());
    for (entity, source, spatial) in sources {
        let started = state.cache.started.contains_key(&entity);
        if !started && !source.playing {
            continue;
        }
        let heard = match spatial {
            Some(spatial) => {
                let position = source_position(args.world, entity)?;
                let heard = hear(&listener.get(args.world)?, position, &spatial);
                let _ = args.world.insert_one(entity, heard);
                Some(heard)
            }
            None => None,
        };
        if started {
            if let (Some(heard), Some((backend, _))) = (heard, &mut playing) {
                let entry = state.cache.started.get_mut(&entity).expect("checked above");
                if let Some(voice) = &mut entry.voice {
                    backend.place(voice, entry.volume, heard, args.dt);
                }
            }
            continue;
        }
        let volume = source.volume * settings.music * settings.master;
        let voice = match &mut playing {
            Some((backend, store)) => {
                let clip = state
                    .cache
                    .clip(store, &source.clip, heard.is_some())
                    .map_err(|e| e.with_entity(entity_label(args.world, entity)))?;
                match backend.play_source(&clip, volume, source.looping, heard) {
                    Ok(voice) => Some(voice),
                    // Not recorded as started, so it's tried again.
                    Err(why) => {
                        if state.refused.insert(entity) {
                            drop_sound(&mut state.dropped, &why);
                        }
                        continue;
                    }
                }
            }
            None => None,
        };
        state
            .cache
            .started
            .insert(entity, Started { voice, volume });
    }

    if let Some((backend, _)) = &mut playing {
        for shot in &mut state.cache.one_shots {
            let heard = hear(&listener.get(args.world)?, shot.position, &shot.spatial);
            backend.place(&mut shot.voice, shot.volume, heard, args.dt);
        }
    }

    if let Some(AudioBackend::Mix(mixdown)) = &mut state.backend {
        mixdown.render(args.dt);
    }
    Ok(())
}

fn apply_sounds_played(world: &mut hecs::World, events: &[engine_core::SoundEvent]) {
    let mut played_by_entity: HashMap<hecs::Entity, Vec<String>> = HashMap::new();
    for event in events {
        played_by_entity
            .entry(event.entity)
            .or_default()
            .push(event.clip.clone());
    }

    let stale: Vec<hecs::Entity> = world
        .query::<&SoundsPlayed>()
        .iter()
        .map(|(e, _)| e)
        .filter(|e| !played_by_entity.contains_key(e))
        .collect();
    for entity in stale {
        let _ = world.remove_one::<SoundsPlayed>(entity);
    }
    // By entity id: inserting moves entities between archetypes, so a
    // HashMap's order would leak into the world's layout.
    let mut played: Vec<(hecs::Entity, Vec<String>)> = played_by_entity.into_iter().collect();
    played.sort_by_key(|(entity, _)| entity.to_bits());
    for (entity, clips) in played {
        let _ = world.insert_one(entity, SoundsPlayed { clips });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The CLI's `mix` fixture clip.
    const CLIP: &str = "8177c945026317eac5e844ce58204a1e81037b48f8d709a5f3c4ab94cd01b917";

    #[test]
    fn a_sound_the_device_refuses_is_counted_and_a_source_is_tried_again() {
        let mut world = hecs::World::new();
        let source = world.spawn((AudioSource {
            clip: CLIP.to_string(),
            looping: true,
            volume: 1.0,
            playing: true,
        },));
        let mut resources = engine_core::Resources::new();
        resources.insert(AssetsDir("../engine-cli/tests/fixtures/assets".into()));
        resources.insert(AudioState::with_backend(AudioBackend::Full));
        let mut rng = engine_core::rng::seeded(1);
        for tick in 0..3 {
            resources
                .get_or_insert_with(SoundEventQueue::default)
                .0
                .push(engine_core::SoundEvent {
                    entity: source,
                    clip: CLIP.to_string(),
                    volume: 1.0,
                    position: None,
                });
            audio_step(&mut SystemArgs {
                world: &mut world,
                rng: &mut rng,
                resources: &mut resources,
                tick,
                dt: 1.0 / 60.0,
            })
            .unwrap();
        }
        let state = resources.get::<AudioState>().unwrap();
        // Three one-shots, and the source once.
        assert_eq!(state.dropped_sounds(), 4);
        assert!(!state.cache.started.contains_key(&source));
    }
}
