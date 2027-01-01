use std::time::Duration;

use kira::backend::cpal::CpalBackend;
use kira::effect::filter::{FilterBuilder, FilterHandle, FilterMode};
use kira::sound::static_sound::{StaticSoundData, StaticSoundHandle};
use kira::sound::PlaybackState;
use kira::track::{MainTrackBuilder, TrackBuilder, TrackHandle};
use kira::{AudioManager, AudioManagerSettings, Decibels, Mix, Panning, PlaybackRate, Tween};

use crate::components::AudioHeard;
use crate::mixdown::Mixdown;

/// Converts a linear volume (`0.0` silent, `1.0` full) into kira's own
/// `Decibels` unit — kira's APIs (`StaticSoundData::volume`,
/// `TrackHandle::set_volume`) all take `Decibels`, not a linear scale, so
/// every volume this crate threads through from scene files/`AudioSettings`
/// needs this conversion at the point it actually reaches kira.
pub(crate) fn linear_to_decibels(volume: f32) -> Decibels {
    if volume <= 0.0001 {
        Decibels::SILENCE
    } else {
        Decibels(20.0 * volume.log10())
    }
}

/// Live device-output backend for `engine play` (see ADR-0016), opened
/// once alongside `WindowRenderer`. Two sub-tracks (`music`/`sfx`) exist to
/// keep one-shots and loops separately routable later (effects, ducking);
/// for now `audio_step` pre-multiplies `AudioSettings.master` and the
/// relevant group volume directly into each sound's own volume before it
/// ever reaches this backend, the same arithmetic the offline `Mixdown`
/// has to do (it has no track/sub-track concept at all) — one shared
/// volume formula for both backends rather than two.
pub struct LiveAudioBackend {
    // Must stay alive: dropping the `AudioManager` tears down its `cpal`
    // output stream, stopping playback entirely.
    manager: AudioManager<CpalBackend>,
    music_track: TrackHandle,
    sfx_track: TrackHandle,
    /// What everything goes through: dry, until something muffles it
    /// (ADR-0115).
    muffler: FilterHandle,
    muffled: Option<(f32, f32)>,
}

impl LiveAudioBackend {
    /// Opens the real audio device. Fails cleanly (no panic) if none is
    /// available — `kira::backend::cpal::Error::NoDefaultOutputDevice` is
    /// a real, expected outcome in a headless sandbox, not a programming
    /// error; callers (`live::play`) should log and continue with no
    /// backend at all rather than treat this as fatal.
    pub fn new() -> Result<Self, kira::backend::cpal::Error> {
        let mut main = MainTrackBuilder::new();
        let muffler = main.add_effect(
            FilterBuilder::new()
                .mode(FilterMode::LowPass)
                .cutoff(20_000.0)
                .mix(Mix::DRY),
        );
        let mut manager = AudioManager::<CpalBackend>::new(AudioManagerSettings {
            main_track_builder: main,
            ..Default::default()
        })?;
        let music_track = manager
            .add_sub_track(TrackBuilder::new())
            .expect("default sub-track capacity comfortably covers one music + one sfx track");
        let sfx_track = manager
            .add_sub_track(TrackBuilder::new())
            .expect("default sub-track capacity comfortably covers one music + one sfx track");
        Ok(Self {
            manager,
            music_track,
            sfx_track,
            muffler,
            muffled: None,
        })
    }
}

/// Which backend `audio_step` should render/trigger through, if any at
/// all — batch commands (`test`/`inspect`/`run`/`replay`) never insert
/// either variant, so `audio_step` always takes its tracking-only branch
/// (see ADR-0016).
pub enum AudioBackend {
    Live(Box<LiveAudioBackend>),
    Mix(Mixdown),
    /// A device that takes nothing, to test what a refusal does.
    #[cfg(test)]
    Full,
}

impl AudioBackend {
    /// Fires a one-shot at `volume` — the caller (`audio_step`) has
    /// already pre-multiplied `AudioSettings.master * .sfx` into it, the
    /// same formula for both backends (see this module's doc comment).
    /// `heard` places it (ADR-0062); only a placed one-shot returns a
    /// handle, since only it is updated after it starts. `speed` is its
    /// playback rate, 1 as recorded. An `Err` says why
    /// the live device took no sound (`Mixdown` can't refuse one).
    pub(crate) fn play_one_shot(
        &mut self,
        clip: &StaticSoundData,
        volume: f32,
        speed: f32,
        heard: Option<AudioHeard>,
    ) -> Result<Option<VoiceHandle>, String> {
        match self {
            AudioBackend::Live(live) => {
                let sound = placed(clip.clone(), volume, heard)
                    .playback_rate(PlaybackRate(f64::from(speed)));
                let handle = live.sfx_track.play(sound).map_err(|e| e.to_string())?;
                Ok(heard.map(|_| VoiceHandle::Live(handle)))
            }
            AudioBackend::Mix(mixdown) => {
                let id = play_in_mixdown(mixdown, clip, volume, false, heard);
                mixdown.set_speed(id, speed);
                Ok(heard.map(|_| VoiceHandle::Mix(id)))
            }
            #[cfg(test)]
            AudioBackend::Full => Err("the test device is full".to_string()),
        }
    }

    /// Starts a (typically looping) `AudioSource`, placed when `heard` is
    /// `Some` (ADR-0062). Returns a handle for later stopping-on-despawn
    /// and placing — a live `StaticSoundHandle` for the live backend, or a
    /// `Mixdown` voice id for the offline one (see `VoiceHandle`); an `Err`
    /// only if the underlying start itself failed (live backend only —
    /// `Mixdown::play` cannot fail).
    pub(crate) fn play_source(
        &mut self,
        clip: &StaticSoundData,
        volume: f32,
        looping: bool,
        heard: Option<AudioHeard>,
    ) -> Result<VoiceHandle, String> {
        match self {
            AudioBackend::Live(live) => {
                let mut sound = placed(clip.clone(), volume, heard);
                if looping {
                    sound = sound.loop_region(..);
                }
                let handle = live.music_track.play(sound).map_err(|e| e.to_string())?;
                Ok(VoiceHandle::Live(handle))
            }
            AudioBackend::Mix(mixdown) => {
                let id = play_in_mixdown(mixdown, clip, volume, looping, heard);
                Ok(VoiceHandle::Mix(id))
            }
            #[cfg(test)]
            AudioBackend::Full => Err("the test device is full".to_string()),
        }
    }

    /// Moves a placed voice to where it's heard this tick (ADR-0062),
    /// ramping over the tick's `dt`: a linear tween of kira's volume (in
    /// decibels) and panning live, the same ramp `Mixdown::place` renders.
    pub(crate) fn place(
        &mut self,
        voice: &mut VoiceHandle,
        volume: f32,
        heard: AudioHeard,
        dt: f32,
    ) {
        match (self, voice) {
            (AudioBackend::Live(_), VoiceHandle::Live(handle)) => {
                let tween = Tween {
                    duration: Duration::from_secs_f32(dt.max(0.0)),
                    ..Tween::default()
                };
                handle.set_volume(linear_to_decibels(volume * heard.gain), tween);
                handle.set_panning(Panning(heard.pan), tween);
            }
            (AudioBackend::Mix(mixdown), VoiceHandle::Mix(id)) => {
                mixdown.place(*id, heard.gain, heard.pan);
            }
            _ => {}
        }
    }

    /// Muffles everything from now on (ADR-0115): a low-pass at a cutoff in
    /// hertz, and a volume, both reached over the tick's `dt`; `None` for
    /// neither. Live and offline it's the same filter.
    pub(crate) fn muffle(&mut self, by: Option<(f32, f32)>, dt: f32) {
        match self {
            AudioBackend::Live(live) => {
                if live.muffled == by {
                    return;
                }
                live.muffled = by;
                let tween = Tween {
                    duration: Duration::from_secs_f32(dt.max(0.0)),
                    ..Tween::default()
                };
                let (cutoff, volume) = by.unwrap_or((20_000.0, 1.0));
                live.muffler.set_cutoff(f64::from(cutoff), tween);
                let mix = if by.is_some() { Mix::WET } else { Mix::DRY };
                live.muffler.set_mix(mix, tween);
                let volume = linear_to_decibels(volume);
                live.manager.main_track().set_volume(volume, tween);
            }
            AudioBackend::Mix(mixdown) => mixdown.muffle(by),
            #[cfg(test)]
            AudioBackend::Full => {}
        }
    }

    /// Stops a started voice now (ADR-0080): its source despawned, lost
    /// its `AudioSource`, was set `playing = false`, or changed its clip.
    pub(crate) fn stop(&mut self, voice: VoiceHandle) {
        match (self, voice) {
            (_, VoiceHandle::Live(mut handle)) => handle.stop(Tween::default()),
            (AudioBackend::Mix(mixdown), VoiceHandle::Mix(id)) => mixdown.stop_voice(id),
            _ => {}
        }
    }

    /// Changes a playing voice's volume (its `AudioSource.volume` times
    /// its groups, ADR-0080), ramped over the tick's `dt`. A placed live
    /// voice takes it at its next [`Self::place`], which sets volume and
    /// gain together.
    pub(crate) fn set_volume(
        &mut self,
        voice: &mut VoiceHandle,
        volume: f32,
        placed: bool,
        dt: f32,
    ) {
        match (self, voice) {
            (AudioBackend::Live(_), VoiceHandle::Live(handle)) if !placed => {
                let tween = Tween {
                    duration: Duration::from_secs_f32(dt.max(0.0)),
                    ..Tween::default()
                };
                handle.set_volume(linear_to_decibels(volume), tween);
            }
            (AudioBackend::Mix(mixdown), VoiceHandle::Mix(id)) => mixdown.set_volume(*id, volume),
            _ => {}
        }
    }

    /// Turns a playing voice's loop on or off (ADR-0080): off, the pass
    /// it's in plays to its end.
    pub(crate) fn set_looping(&mut self, voice: &mut VoiceHandle, looping: bool) {
        match (self, voice) {
            (AudioBackend::Live(_), VoiceHandle::Live(handle)) => {
                if looping {
                    handle.set_loop_region(..);
                } else {
                    handle.set_loop_region(None::<kira::sound::Region>);
                }
            }
            (AudioBackend::Mix(mixdown), VoiceHandle::Mix(id)) => mixdown.set_looping(*id, looping),
            _ => {}
        }
    }

    /// Whether a started voice is still sounding (a one-shot runs out).
    pub(crate) fn is_playing(&self, voice: &VoiceHandle) -> bool {
        match (self, voice) {
            (_, VoiceHandle::Live(handle)) => handle.state() != PlaybackState::Stopped,
            (AudioBackend::Mix(mixdown), VoiceHandle::Mix(id)) => mixdown.is_playing(*id),
            (AudioBackend::Live(_), VoiceHandle::Mix(_)) => false,
            #[cfg(test)]
            (AudioBackend::Full, VoiceHandle::Mix(_)) => false,
        }
    }
}

/// A live sound at `volume`, and where it's heard from its first sample if
/// it's placed.
fn placed(clip: StaticSoundData, volume: f32, heard: Option<AudioHeard>) -> StaticSoundData {
    match heard {
        Some(heard) => clip
            .volume(linear_to_decibels(volume * heard.gain))
            .panning(Panning(heard.pan)),
        None => clip.volume(linear_to_decibels(volume)),
    }
}

fn play_in_mixdown(
    mixdown: &mut Mixdown,
    clip: &StaticSoundData,
    volume: f32,
    looping: bool,
    heard: Option<AudioHeard>,
) -> u64 {
    let frames = clip.frames.clone();
    match heard {
        Some(heard) => mixdown.play_placed(
            frames,
            clip.sample_rate,
            volume,
            looping,
            heard.gain,
            heard.pan,
        ),
        None => mixdown.play(frames, clip.sample_rate, volume, looping),
    }
}

/// A handle to a started `AudioSource` voice, for later stopping on
/// despawn — `AudioCache::evict_despawned` matches on this to stop the
/// right backend's voice without needing to know which backend is active.
pub(crate) enum VoiceHandle {
    Live(StaticSoundHandle),
    Mix(u64),
}
