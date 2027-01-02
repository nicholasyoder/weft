/// Which mixer bus a sound routes through (`[audio]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AudioGroup {
    #[default]
    Music,
    Sfx,
    Ambience,
}

impl AudioGroup {
    pub fn is_music(&self) -> bool {
        *self == Self::Music
    }
}

/// Mixer group volumes for a `Sim`, carried as a `Resources` entry (see
/// `Resources`, ADR-0008's precedent). Populated from a scene file's
/// `[audio]` table by `engine_scene::load` (defaulting to `1.0`/`1.0`/`1.0`
/// for scenes/scenarios that don't author one) — lives here rather than in
/// `engine-scene` or `engine-audio` because it's produced by scene-loading
/// and consumed by `engine-audio`'s `audio_step`, the same
/// producer/consumer relationship `Transform`/`JointPalette` already have
/// with `engine-physics`/`engine-anim` (see ADR-0015, ADR-0016).
///
/// `engine inspect` dumps it as the world's `audio` key (ADR-0041), what
/// muffles it (ADR-0115), `ambience`, and room `reverb` only when they aren't
/// at their defaults.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct AudioSettings {
    pub master: f32,
    pub music: f32,
    pub sfx: f32,
    /// Ambience bus volume (default `1.0`).
    #[serde(skip_serializing_if = "is_one")]
    pub ambience: f32,
    /// How muffled everything is, 0 to 1: as through water, or a wall. The
    /// `fluids` system writes it in a scene with water, 1 while the camera
    /// is under it; anywhere else it's whoever's.
    #[serde(skip_serializing_if = "is_zero")]
    pub muffled: f32,
    /// Hertz above which sound is taken away when wholly muffled.
    #[serde(skip_serializing_if = "is_default_cutoff")]
    pub muffled_cutoff: f32,
    /// What everything's volume is multiplied by when wholly muffled.
    #[serde(skip_serializing_if = "is_default_muffled_volume")]
    pub muffled_volume: f32,
    /// Wet share of global room reverb, 0 (off/dry) to 1.
    #[serde(skip_serializing_if = "is_zero")]
    pub reverb: f32,
    /// Reverb decay / room size feedback, 0 to 0.98 (default 0.65).
    #[serde(skip_serializing_if = "is_default_reverb_room")]
    pub reverb_room: f32,
    /// High-frequency damping inside the room, 0 (bright) to 1 (soft), default 0.5.
    #[serde(skip_serializing_if = "is_default_reverb_damping")]
    pub reverb_damping: f32,
}

pub const DEFAULT_MUFFLED_CUTOFF: f32 = 480.0;
pub const DEFAULT_MUFFLED_VOLUME: f32 = 0.6;
pub const DEFAULT_REVERB_ROOM: f32 = 0.65;
pub const DEFAULT_REVERB_DAMPING: f32 = 0.5;

/// The lowest and highest a cutoff may be, hertz.
pub const MUFFLED_CUTOFFS: [f32; 2] = [20.0, 20_000.0];
/// The lowest and highest room-size feedback for reverb.
pub const REVERB_ROOMS: [f32; 2] = [0.0, 0.98];

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}
fn is_one(v: &f32) -> bool {
    *v == 1.0
}
fn is_default_cutoff(v: &f32) -> bool {
    *v == DEFAULT_MUFFLED_CUTOFF
}
fn is_default_muffled_volume(v: &f32) -> bool {
    *v == DEFAULT_MUFFLED_VOLUME
}
fn is_default_reverb_room(v: &f32) -> bool {
    *v == DEFAULT_REVERB_ROOM
}
fn is_default_reverb_damping(v: &f32) -> bool {
    *v == DEFAULT_REVERB_DAMPING
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            master: 1.0,
            music: 1.0,
            sfx: 1.0,
            ambience: 1.0,
            muffled: 0.0,
            muffled_cutoff: DEFAULT_MUFFLED_CUTOFF,
            muffled_volume: DEFAULT_MUFFLED_VOLUME,
            reverb: 0.0,
            reverb_room: DEFAULT_REVERB_ROOM,
            reverb_damping: DEFAULT_REVERB_DAMPING,
        }
    }
}

impl AudioSettings {
    /// Volume multiplier for `group` (before `master`).
    pub fn group_volume(&self, group: AudioGroup) -> f32 {
        match group {
            AudioGroup::Music => self.music,
            AudioGroup::Sfx => self.sfx,
            AudioGroup::Ambience => self.ambience,
        }
    }

    /// The low-pass now, hertz, and what the volume is multiplied by;
    /// `None` when nothing is muffled. The cutoff comes down by octaves, as
    /// it's heard.
    pub fn muffling(&self) -> Option<(f32, f32)> {
        let m = if self.muffled.is_finite() {
            self.muffled.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if m <= 0.0 {
            return None;
        }
        let [low, high] = MUFFLED_CUTOFFS;
        let cutoff = self.muffled_cutoff.clamp(low, high);
        Some((
            high * (cutoff / high).powf(m),
            1.0 + (self.muffled_volume - 1.0) * m,
        ))
    }

    /// Current room reverb `(mix, room, damping)`; `None` when dry (`reverb <= 0`).
    pub fn reverb_settings(&self) -> Option<(f32, f32, f32)> {
        let mix = if self.reverb.is_finite() {
            self.reverb.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if mix <= 0.0 {
            return None;
        }
        let [lo, hi] = REVERB_ROOMS;
        let room = if self.reverb_room.is_finite() {
            self.reverb_room.clamp(lo, hi)
        } else {
            DEFAULT_REVERB_ROOM
        };
        let damping = if self.reverb_damping.is_finite() {
            self.reverb_damping.clamp(0.0, 1.0)
        } else {
            DEFAULT_REVERB_DAMPING
        };
        Some((mix, room, damping))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_full_volume_and_dumps_as_it_did() {
        let dump = serde_json::to_value(AudioSettings::default()).unwrap();
        assert_eq!(
            dump,
            serde_json::json!({ "master": 1.0, "music": 1.0, "sfx": 1.0 })
        );
        assert_eq!(AudioSettings::default().muffling(), None);
    }

    #[test]
    fn muffled_halfway_is_halfway_in_octaves() {
        let mut settings = AudioSettings {
            muffled: 1.0,
            ..AudioSettings::default()
        };
        let (cutoff, volume) = settings.muffling().unwrap();
        assert!((cutoff - 480.0).abs() < 0.1 && (volume - 0.6).abs() < 1e-6);
        settings.muffled = 0.5;
        let (half, _) = settings.muffling().unwrap();
        assert!((half - (480.0_f32 * 20_000.0).sqrt()).abs() < 1.0, "{half}");
    }
}
