use engine_core::{AudioGroup, MUFFLED_CUTOFFS};
use serde::{Deserialize, Serialize};

pub const MIN_SPEED: f32 = 0.05;
pub const MAX_SPEED: f32 = 8.0;

fn default_true() -> bool {
    true
}

fn default_one() -> f32 {
    1.0
}

fn is_one(v: &f32) -> bool {
    *v == 1.0
}

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}

/// Scene-authored, steady-state looping audio — background music, ambient
/// beds, or looping machinery/drones. Started by `audio_step` (tracked
/// internally, keyed by entity) and followed every tick (ADR-0080):
/// `playing = false`, removing it or despawning stops it, and setting
/// `playing` back starts it from `start_position`; a new `clip` (or adding/
/// removing `AudioSpatial`, or changing `group`) restarts the voice;
/// `volume`, `speed`, `low_pass`, and `looping` update the playing voice
/// smoothly in place. One-shot SFX use `SoundEventQueue` / `engine.play_sound`
/// instead (see ADR-0016).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "AudioSourceFields")]
pub struct AudioSource {
    pub clip: String,
    #[serde(default = "default_true")]
    pub playing: bool,
    #[serde(default = "default_true")]
    pub looping: bool,
    #[serde(default = "default_one")]
    pub volume: f32,
    /// Playback speed / pitch multiplier: `1.0` as recorded, `2.0` an octave
    /// up. Live-editable every tick with smooth ramping.
    #[serde(default = "default_one", skip_serializing_if = "is_one")]
    pub speed: f32,
    /// Optional per-source low-pass cutoff in Hz (`20..=20_000`), `None` for
    /// unfiltered playback. Live-editable every tick (e.g. occlusion behind
    /// walls or outdoor wind muffled indoors).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low_pass: Option<f32>,
    /// Start offset in seconds when playback begins (wraps modulo clip length
    /// for looping clips), preventing identical loops started together from
    /// phase-locking.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub start_position: f32,
    /// Mixer bus (`music` by default; `ambience` or `sfx` for ambient beds
    /// and looping sound effects).
    #[serde(default, skip_serializing_if = "AudioGroup::is_music")]
    pub group: AudioGroup,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AudioSourceFields {
    clip: String,
    #[serde(default = "default_true")]
    playing: bool,
    #[serde(default = "default_true")]
    looping: bool,
    #[serde(default = "default_one")]
    volume: f32,
    #[serde(default = "default_one")]
    speed: f32,
    #[serde(default)]
    low_pass: Option<f32>,
    #[serde(default)]
    start_position: f32,
    #[serde(default)]
    group: AudioGroup,
}

impl TryFrom<AudioSourceFields> for AudioSource {
    type Error = String;

    fn try_from(f: AudioSourceFields) -> Result<Self, String> {
        let source = Self {
            clip: f.clip,
            playing: f.playing,
            looping: f.looping,
            volume: f.volume,
            speed: f.speed,
            low_pass: f.low_pass,
            start_position: f.start_position,
            group: f.group,
        };
        source.validate()?;
        Ok(source)
    }
}

impl AudioSource {
    /// A looping, playing `AudioSource` at full volume and recorded speed.
    pub fn new(clip: impl Into<String>) -> Self {
        Self {
            clip: clip.into(),
            playing: true,
            looping: true,
            volume: 1.0,
            speed: 1.0,
            low_pass: None,
            start_position: 0.0,
            group: AudioGroup::Music,
        }
    }

    /// Validates numeric fields for scene deserialization.
    pub fn validate(&self) -> Result<(), String> {
        if !(self.volume.is_finite() && self.volume >= 0.0) {
            return Err(format!(
                "AudioSource volume must be finite and non-negative (got {})",
                self.volume
            ));
        }
        if !(self.speed.is_finite() && (MIN_SPEED..=MAX_SPEED).contains(&self.speed)) {
            return Err(format!(
                "AudioSource speed must be from {MIN_SPEED} to {MAX_SPEED} (got {})",
                self.speed
            ));
        }
        if let Some(hz) = self.low_pass {
            let [lo, hi] = MUFFLED_CUTOFFS;
            if !(hz.is_finite() && (lo..=hi).contains(&hz)) {
                return Err(format!(
                    "AudioSource low_pass must be from {lo} to {hi} Hz (got {hz})"
                ));
            }
        }
        if !(self.start_position.is_finite() && self.start_position >= 0.0) {
            return Err(format!(
                "AudioSource start_position must be finite and non-negative seconds (got {})",
                self.start_position
            ));
        }
        Ok(())
    }
}

/// Which clips fired via `engine.play_sound` on this entity *this tick*
/// (see ADR-0016) — written and cleared every tick by `audio_step`, purely
/// so batch commands (`test`/`inspect`/`run`/`replay`, which never open a
/// real audio device) have something observable about one-shot triggers.
/// Never scene-authored in practice, but registered with a real loader
/// anyway — same "harmless initial value, overwritten next tick" posture
/// `JointPalette` established (ADR-0015).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SoundsPlayed {
    pub clips: Vec<String>,
}

/// How a sound fades with distance (ADR-0062). Lowercase in scene files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Rolloff {
    /// Close to the physical `1/distance`: full volume out to
    /// `min_distance`, half at twice it, a quarter at four times, then
    /// lowered just enough to reach silence at `max_distance` instead of
    /// stopping short there.
    #[default]
    Inverse,
    /// A straight fade from full volume at `min_distance` to silence at
    /// `max_distance`. Easier to tune by ear for a sound that should end at
    /// a clear edge (a hum audible only near its unit).
    Linear,
}

/// Places an entity's sounds in the world (ADR-0062): its looping
/// `AudioSource` follows the entity's `Transform`, and its one-shots play
/// where the entity is when they fire. Each tick, `audio_step` attenuates
/// and pans them for the listener, the scene's `Camera`. Without this
/// component, sounds are unplaced: centred and unattenuated, as before.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "AudioSpatialFields")]
pub struct AudioSpatial {
    /// Meters within which the sound is at full volume. Also how close the
    /// listener gets before the pan eases back to the centre, so a source
    /// you walk through doesn't flip from one ear to the other.
    pub min_distance: f32,
    /// Meters at and beyond which the sound is silent.
    pub max_distance: f32,
    pub rolloff: Rolloff,
}

pub const DEFAULT_MIN_DISTANCE: f32 = 1.0;
pub const DEFAULT_MAX_DISTANCE: f32 = 50.0;

impl Default for AudioSpatial {
    fn default() -> Self {
        Self {
            min_distance: DEFAULT_MIN_DISTANCE,
            max_distance: DEFAULT_MAX_DISTANCE,
            rolloff: Rolloff::default(),
        }
    }
}

fn default_min_distance() -> f32 {
    DEFAULT_MIN_DISTANCE
}

fn default_max_distance() -> f32 {
    DEFAULT_MAX_DISTANCE
}

/// [`AudioSpatial`] as a scene file spells it, checked before it's
/// accepted, so a bad range fails the load (`SCENE_COMPONENT_ERROR`).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AudioSpatialFields {
    #[serde(default = "default_min_distance")]
    min_distance: f32,
    #[serde(default = "default_max_distance")]
    max_distance: f32,
    #[serde(default)]
    rolloff: Rolloff,
}

impl TryFrom<AudioSpatialFields> for AudioSpatial {
    type Error = String;

    fn try_from(f: AudioSpatialFields) -> Result<Self, String> {
        if !(f.min_distance.is_finite()
            && f.min_distance > 0.0
            && f.max_distance.is_finite()
            && f.max_distance > f.min_distance)
        {
            return Err(format!(
                "AudioSpatial needs finite meters with 0 < min_distance < max_distance (got {}..{})",
                f.min_distance, f.max_distance
            ));
        }
        Ok(Self {
            min_distance: f.min_distance,
            max_distance: f.max_distance,
            rolloff: f.rolloff,
        })
    }
}

/// How the listener hears a placed `AudioSource` this tick (ADR-0062):
/// written by `audio_step` on every playing source with an `AudioSpatial`,
/// in batch commands too, so `inspect` shows it and `test` diffs it.
/// `gain` multiplies the source's volume (`1` close up, `0` at
/// `max_distance`), `pan` runs from `-1` (left) to `1` (right), and
/// `distance` is in meters. Computed, never hand-authored; like
/// `SoundsPlayed`, a scene-authored value is overwritten the next tick.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AudioHeard {
    pub gain: f32,
    pub pan: f32,
    pub distance: f32,
}
