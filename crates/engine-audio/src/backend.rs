use std::time::Duration;

use engine_core::{AudioGroup, DEFAULT_REVERB_DAMPING, DEFAULT_REVERB_ROOM};
use kira::backend::cpal::CpalBackend;
use kira::effect::filter::{FilterBuilder, FilterHandle, FilterMode};
use kira::effect::reverb::{ReverbBuilder, ReverbHandle};
use kira::sound::static_sound::{StaticSoundData, StaticSoundHandle};
use kira::sound::{PlaybackPosition, PlaybackState};
use kira::track::{MainTrackBuilder, TrackBuilder, TrackHandle};
use kira::{AudioManager, AudioManagerSettings, Decibels, Mix, Panning, PlaybackRate, Tween};

use crate::components::AudioHeard;
use crate::mixdown::Mixdown;

/// Per-bus capacity for simultaneous sounds and filtered child tracks.
const BUS_CAPACITY: usize = 256;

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
/// once alongside `WindowRenderer`. Three sub-tracks (`music`, `sfx`,
/// `ambience`) carry group routing and filtered child tracks; `audio_step`
/// pre-multiplies `AudioSettings.master` and the relevant group volume
/// directly into each sound's own volume before it reaches this backend,
/// matching the offline `Mixdown`'s exact volume arithmetic.
pub struct LiveAudioBackend {
    // Must stay alive: dropping the `AudioManager` tears down its `cpal`
    // output stream, stopping playback entirely.
    manager: AudioManager<CpalBackend>,
    music_track: TrackHandle,
    sfx_track: TrackHandle,
    ambience_track: TrackHandle,
    /// Global room reverb on the main track: dry until `AudioSettings.reverb > 0`.
    reverb: ReverbHandle,
    reverb_state: Option<(f32, f32, f32)>,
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
        let reverb = main.add_effect(
            ReverbBuilder::new()
                .feedback(f64::from(DEFAULT_REVERB_ROOM))
                .damping(f64::from(DEFAULT_REVERB_DAMPING))
                .mix(Mix::DRY),
        );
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
        let bus = || {
            TrackBuilder::new()
                .sound_capacity(BUS_CAPACITY)
                .sub_track_capacity(BUS_CAPACITY)
        };
        let music_track = manager
            .add_sub_track(bus())
            .expect("default sub-track capacity covers music/sfx/ambience tracks");
        let sfx_track = manager
            .add_sub_track(bus())
            .expect("default sub-track capacity covers music/sfx/ambience tracks");
        let ambience_track = manager
            .add_sub_track(bus())
            .expect("default sub-track capacity covers music/sfx/ambience tracks");
        Ok(Self {
            manager,
            music_track,
            sfx_track,
            ambience_track,
            reverb,
            reverb_state: None,
            muffler,
            muffled: None,
        })
    }

    fn group_track_mut(&mut self, group: AudioGroup) -> &mut TrackHandle {
        match group {
            AudioGroup::Music => &mut self.music_track,
            AudioGroup::Sfx => &mut self.sfx_track,
            AudioGroup::Ambience => &mut self.ambience_track,
        }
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
    /// already pre-multiplied `AudioSettings.master` and its group volume
    /// into it. `heard` places it (ADR-0062); only a placed one-shot returns
    /// a handle, since only it is updated after it starts. `speed` is its
    /// playback rate, 1 as recorded; `low_pass` is an optional per-voice
    /// low-pass cutoff in Hz. An `Err` says why the live device took no
    /// sound (`Mixdown` can't refuse one).
    pub(crate) fn play_one_shot(
        &mut self,
        clip: &StaticSoundData,
        volume: f32,
        speed: f32,
        low_pass: Option<f32>,
        group: AudioGroup,
        heard: Option<AudioHeard>,
    ) -> Result<Option<VoiceHandle>, String> {
        match self {
            AudioBackend::Live(live) => {
                let sound = placed(clip.clone(), volume, heard)
                    .playback_rate(PlaybackRate(f64::from(speed)));
                let bus = live.group_track_mut(group);
                match low_pass {
                    None => {
                        let handle = bus.play(sound).map_err(|e| e.to_string())?;
                        Ok(heard.map(|_| {
                            VoiceHandle::Live(Box::new(LiveVoice {
                                sound: handle,
                                _track: None,
                                filter: None,
                                low_pass: None,
                            }))
                        }))
                    }
                    Some(hz) => {
                        let mut builder = TrackBuilder::new().persist_until_sounds_finish(true);
                        let filter = builder.add_effect(
                            FilterBuilder::new()
                                .mode(FilterMode::LowPass)
                                .cutoff(f64::from(hz))
                                .mix(Mix::WET),
                        );
                        let mut track = bus.add_sub_track(builder).map_err(|e| e.to_string())?;
                        let handle = track.play(sound).map_err(|e| e.to_string())?;
                        Ok(heard.map(|_| {
                            VoiceHandle::Live(Box::new(LiveVoice {
                                sound: handle,
                                _track: Some(track),
                                filter: Some(filter),
                                low_pass: Some(hz),
                            }))
                        }))
                    }
                }
            }
            AudioBackend::Mix(mixdown) => {
                let id = play_in_mixdown(mixdown, clip, volume, false, heard);
                mixdown.init_speed(id, speed);
                if let Some(hz) = low_pass {
                    mixdown.init_low_pass(id, hz);
                }
                Ok(heard.map(|_| VoiceHandle::Mix(id)))
            }
            #[cfg(test)]
            AudioBackend::Full => Err("the test device is full".to_string()),
        }
    }

    /// Starts a (typically looping) `AudioSource`, placed when `heard` is
    /// `Some` (ADR-0062). Returns a handle for later stopping-on-despawn,
    /// placing, pitch, and per-source low-pass filtering.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn play_source(
        &mut self,
        clip: &StaticSoundData,
        volume: f32,
        speed: f32,
        low_pass: Option<f32>,
        start_position: f32,
        group: AudioGroup,
        looping: bool,
        heard: Option<AudioHeard>,
    ) -> Result<VoiceHandle, String> {
        match self {
            AudioBackend::Live(live) => {
                let mut sound = placed(clip.clone(), volume, heard)
                    .playback_rate(PlaybackRate(f64::from(speed)));
                if looping {
                    sound = sound.loop_region(..);
                }
                if start_position > 0.0 {
                    let duration = clip.duration().as_secs_f64();
                    let pos = if looping && duration > 0.0 {
                        f64::from(start_position).rem_euclid(duration)
                    } else {
                        f64::from(start_position)
                    };
                    sound = sound.start_position(PlaybackPosition::Seconds(pos));
                }
                let mut builder = TrackBuilder::new();
                let (cutoff, mix) = match low_pass {
                    Some(hz) => (f64::from(hz), Mix::WET),
                    None => (20_000.0, Mix::DRY),
                };
                let filter = builder.add_effect(
                    FilterBuilder::new()
                        .mode(FilterMode::LowPass)
                        .cutoff(cutoff)
                        .mix(mix),
                );
                let mut track = live
                    .group_track_mut(group)
                    .add_sub_track(builder)
                    .map_err(|e| e.to_string())?;
                let handle = track.play(sound).map_err(|e| e.to_string())?;
                Ok(VoiceHandle::Live(Box::new(LiveVoice {
                    sound: handle,
                    _track: Some(track),
                    filter: Some(filter),
                    low_pass,
                })))
            }
            AudioBackend::Mix(mixdown) => {
                let id = play_in_mixdown(mixdown, clip, volume, looping, heard);
                mixdown.init_speed(id, speed);
                if start_position > 0.0 {
                    mixdown.set_start_position(id, start_position);
                }
                if let Some(hz) = low_pass {
                    mixdown.init_low_pass(id, hz);
                }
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
            (AudioBackend::Live(_), VoiceHandle::Live(live)) => {
                let tween = Tween {
                    duration: Duration::from_secs_f32(dt.max(0.0)),
                    ..Tween::default()
                };
                live.sound
                    .set_volume(linear_to_decibels(volume * heard.gain), tween);
                live.sound.set_panning(Panning(heard.pan), tween);
            }
            (AudioBackend::Mix(mixdown), VoiceHandle::Mix(id)) => {
                mixdown.place(*id, heard.gain, heard.pan);
            }
            _ => {}
        }
    }

    /// Sets global room reverb `(mix, room, damping)` over the tick's `dt`;
    /// `None` for dry. Live and offline use the same Freeverb algorithm.
    pub(crate) fn set_reverb(&mut self, settings: Option<(f32, f32, f32)>, dt: f32) {
        match self {
            AudioBackend::Live(live) => {
                if live.reverb_state == settings {
                    return;
                }
                live.reverb_state = settings;
                let tween = Tween {
                    duration: Duration::from_secs_f32(dt.max(0.0)),
                    ..Tween::default()
                };
                match settings {
                    Some((mix, room, damping)) => {
                        live.reverb.set_feedback(f64::from(room), tween);
                        live.reverb.set_damping(f64::from(damping), tween);
                        live.reverb.set_mix(Mix(mix), tween);
                    }
                    None => {
                        live.reverb.set_mix(Mix::DRY, tween);
                    }
                }
            }
            AudioBackend::Mix(mixdown) => mixdown.set_reverb(settings),
            #[cfg(test)]
            AudioBackend::Full => {}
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
            (_, VoiceHandle::Live(mut live)) => live.sound.stop(Tween::default()),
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
            (AudioBackend::Live(_), VoiceHandle::Live(live)) if !placed => {
                let tween = Tween {
                    duration: Duration::from_secs_f32(dt.max(0.0)),
                    ..Tween::default()
                };
                live.sound.set_volume(linear_to_decibels(volume), tween);
            }
            (AudioBackend::Mix(mixdown), VoiceHandle::Mix(id)) => mixdown.set_volume(*id, volume),
            _ => {}
        }
    }

    /// Changes a playing voice's playback speed / pitch, ramped over `dt`.
    pub(crate) fn set_speed(&mut self, voice: &mut VoiceHandle, speed: f32, dt: f32) {
        match (self, voice) {
            (AudioBackend::Live(_), VoiceHandle::Live(live)) => {
                let tween = Tween {
                    duration: Duration::from_secs_f32(dt.max(0.0)),
                    ..Tween::default()
                };
                live.sound
                    .set_playback_rate(PlaybackRate(f64::from(speed)), tween);
            }
            (AudioBackend::Mix(mixdown), VoiceHandle::Mix(id)) => mixdown.set_speed(*id, speed),
            _ => {}
        }
    }

    /// Changes a playing source's per-voice low-pass cutoff, ramped over `dt`.
    pub(crate) fn set_low_pass(&mut self, voice: &mut VoiceHandle, cutoff: Option<f32>, dt: f32) {
        match (self, voice) {
            (AudioBackend::Live(_), VoiceHandle::Live(live)) => {
                let Some(filter) = &mut live.filter else {
                    return;
                };
                if live.low_pass == cutoff {
                    return;
                }
                live.low_pass = cutoff;
                let tween = Tween {
                    duration: Duration::from_secs_f32(dt.max(0.0)),
                    ..Tween::default()
                };
                let (hz, mix) = match cutoff {
                    Some(hz) => (f64::from(hz), Mix::WET),
                    None => (20_000.0, Mix::DRY),
                };
                filter.set_cutoff(hz, tween);
                filter.set_mix(mix, tween);
            }
            (AudioBackend::Mix(mixdown), VoiceHandle::Mix(id)) => mixdown.set_low_pass(*id, cutoff),
            _ => {}
        }
    }

    /// Turns a playing voice's loop on or off (ADR-0080): off, the pass
    /// it's in plays to its end.
    pub(crate) fn set_looping(&mut self, voice: &mut VoiceHandle, looping: bool) {
        match (self, voice) {
            (AudioBackend::Live(_), VoiceHandle::Live(live)) => {
                if looping {
                    live.sound.set_loop_region(..);
                } else {
                    live.sound.set_loop_region(None::<kira::sound::Region>);
                }
            }
            (AudioBackend::Mix(mixdown), VoiceHandle::Mix(id)) => mixdown.set_looping(*id, looping),
            _ => {}
        }
    }

    /// Whether a started voice is still sounding (a one-shot runs out).
    pub(crate) fn is_playing(&self, voice: &VoiceHandle) -> bool {
        match (self, voice) {
            (_, VoiceHandle::Live(live)) => live.sound.state() != PlaybackState::Stopped,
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

pub(crate) struct LiveVoice {
    sound: StaticSoundHandle,
    /// Per-voice sub-track holding `filter`, dropped with the voice.
    _track: Option<TrackHandle>,
    filter: Option<FilterHandle>,
    low_pass: Option<f32>,
}

/// A handle to a started `AudioSource` voice, for later stopping on
/// despawn — `AudioCache::evict_despawned` matches on this to stop the
/// right backend's voice without needing to know which backend is active.
pub(crate) enum VoiceHandle {
    Live(Box<LiveVoice>),
    Mix(u64),
}
