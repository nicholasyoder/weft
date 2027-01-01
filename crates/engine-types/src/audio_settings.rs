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
/// muffles it (ADR-0115) only when it isn't at its default.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct AudioSettings {
    pub master: f32,
    pub music: f32,
    pub sfx: f32,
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
}

pub const DEFAULT_MUFFLED_CUTOFF: f32 = 480.0;
pub const DEFAULT_MUFFLED_VOLUME: f32 = 0.6;

/// The lowest and highest a cutoff may be, hertz.
pub const MUFFLED_CUTOFFS: [f32; 2] = [20.0, 20_000.0];

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}
fn is_default_cutoff(v: &f32) -> bool {
    *v == DEFAULT_MUFFLED_CUTOFF
}
fn is_default_muffled_volume(v: &f32) -> bool {
    *v == DEFAULT_MUFFLED_VOLUME
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            master: 1.0,
            music: 1.0,
            sfx: 1.0,
            muffled: 0.0,
            muffled_cutoff: DEFAULT_MUFFLED_CUTOFF,
            muffled_volume: DEFAULT_MUFFLED_VOLUME,
        }
    }
}

impl AudioSettings {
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
