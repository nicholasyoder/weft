use crate::audio_settings::AudioGroup;

/// One `engine.play_sound(clip, volume)` Lua call or Rust system one-shot
/// queued for this tick (see ADR-0016). Written into a `Resources`-held
/// `SoundEventQueue`, drained by `engine-audio`'s `audio_step`.
/// Lives in `engine_core`, not `engine-script`/`engine-audio`, for the same
/// "producer and consumer need a shared ancestor crate" reason
/// `JointPalette` does (ADR-0015).
#[derive(Debug, Clone, PartialEq)]
pub struct SoundEvent {
    pub entity: hecs::Entity,
    pub clip: String,
    pub volume: f32,
    /// Where in the world the sound plays, if it's placed (ADR-0062).
    /// `None` plays it at the emitting entity's `Transform` when that
    /// entity has an `AudioSpatial`, and unplaced (centred, unattenuated)
    /// otherwise. `Some` places it here, attenuated by the entity's
    /// `AudioSpatial` (or the default one). A one-shot stays where it
    /// started; only the listener moves relative to it.
    pub position: Option<glam::Vec3>,
    /// How fast it plays: 1 as recorded, 2 twice as fast and an octave up
    /// (ADR-0101).
    pub speed: f32,
    /// Optional per-voice low-pass filter cutoff in Hz (`20..=20_000`), for
    /// occluding a sound behind walls or softening distant events.
    pub low_pass: Option<f32>,
    /// Mixer bus (`AudioGroup::Sfx` by default).
    pub group: AudioGroup,
}

impl SoundEvent {
    /// A one-shot on `entity` at full volume, recorded speed, unfiltered, on
    /// the `Sfx` bus.
    pub fn new(entity: hecs::Entity, clip: impl Into<String>) -> Self {
        Self {
            entity,
            clip: clip.into(),
            volume: 1.0,
            position: None,
            speed: 1.0,
            low_pass: None,
            group: AudioGroup::Sfx,
        }
    }

    pub fn with_volume(mut self, volume: f32) -> Self {
        self.volume = volume;
        self
    }

    pub fn at(mut self, position: glam::Vec3) -> Self {
        self.position = Some(position);
        self
    }

    pub fn with_speed(mut self, speed: f32) -> Self {
        self.speed = speed;
        self
    }

    pub fn with_low_pass(mut self, cutoff_hz: f32) -> Self {
        self.low_pass = Some(cutoff_hz);
        self
    }

    pub fn with_group(mut self, group: AudioGroup) -> Self {
        self.group = group;
        self
    }
}

/// Per-tick queue of `SoundEvent`s, held in a `Sim`'s `Resources` bag.
/// `engine-script` only ever pushes; `engine-audio`'s `audio_step` is the
/// sole drainer, via `std::mem::take`.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct SoundEventQueue(pub Vec<SoundEvent>);
