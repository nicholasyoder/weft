use serde::{Deserialize, Serialize};

fn default_true() -> bool {
    true
}

fn default_volume() -> f32 {
    1.0
}

/// Scene-authored, steady-state looping audio — typically background
/// music. Started by `audio_step` (tracked internally, keyed by entity)
/// and followed every tick (ADR-0080): `playing = false`, removing it or
/// despawning stops it, and setting `playing` back starts it from the
/// beginning; a new `clip` (or an `AudioSpatial` added or removed) starts
/// the new sound; `volume` and `looping` change the playing voice. One-shot SFX use
/// `engine.play_sound` instead (see ADR-0016) — this component is
/// deliberately not used for one-shots.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioSource {
    pub clip: String,
    #[serde(default = "default_true")]
    pub playing: bool,
    #[serde(default = "default_true")]
    pub looping: bool,
    #[serde(default = "default_volume")]
    pub volume: f32,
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
