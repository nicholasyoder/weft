//! What meeting the water sounds like (ADR-0115): a [`WaterSounds`] beside
//! a `FluidVolume` or a `Stream` names the clips, and the `fluids` system
//! plays one where something falls in or wades.

use engine_core::{SoundEvent, SoundEventQueue};
use serde::{Deserialize, Serialize};

use crate::ripples::Heard;

/// One-shots for what falls and wades into the water it's beside. A kind
/// without clips is silent; the `audio` system plays them, each where it
/// happened.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "WaterSoundsFields")]
pub struct WaterSounds {
    /// Something larger than half a metre falling in: one of these.
    pub splash: Vec<String>,
    /// Something smaller, a stone.
    pub plop: Vec<String>,
    /// A wader's stride.
    pub wade: Vec<String>,
    /// How loud the loudest is, 0 to 4.
    pub volume: f32,
    /// How far each one's pitch strays, as a share, 0 to 0.5.
    pub vary: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WaterSoundsFields {
    #[serde(default)]
    splash: Vec<String>,
    #[serde(default)]
    plop: Vec<String>,
    #[serde(default)]
    wade: Vec<String>,
    #[serde(default = "one")]
    volume: f32,
    #[serde(default = "default_vary")]
    vary: f32,
}

fn one() -> f32 {
    1.0
}
fn default_vary() -> f32 {
    0.12
}

impl TryFrom<WaterSoundsFields> for WaterSounds {
    type Error = String;

    fn try_from(f: WaterSoundsFields) -> Result<Self, String> {
        let sounds = WaterSounds {
            splash: f.splash,
            plop: f.plop,
            wade: f.wade,
            volume: f.volume,
            vary: f.vary,
        };
        sounds.validate()?;
        Ok(sounds)
    }
}

impl WaterSounds {
    /// The error is a sentence naming the field.
    pub fn validate(&self) -> Result<(), String> {
        for (name, v, hi) in [("volume", self.volume, 4.0), ("vary", self.vary, 0.5)] {
            if !(v.is_finite() && (0.0..=hi).contains(&v)) {
                return Err(format!(
                    "WaterSounds {name} must be a number from 0 to {hi} (got {v})"
                ));
            }
        }
        let clips = [&self.splash, &self.plop, &self.wade];
        if clips.iter().all(|c| c.is_empty()) {
            return Err("WaterSounds needs a clip in splash, plop or wade".to_string());
        }
        if clips.into_iter().flatten().any(String::is_empty) {
            return Err("WaterSounds clips must be asset hashes, not empty".to_string());
        }
        Ok(())
    }
}

/// Which of them something made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WaterSound {
    Splash,
    Plop,
    Wade,
}

/// Queues what was `heard` for the `audio` system.
pub(crate) fn play(world: &hecs::World, heard: Vec<Heard>, queue: &mut SoundEventQueue) {
    for h in heard {
        let Ok(sounds) = world.get::<&WaterSounds>(h.water) else {
            continue;
        };
        let clips = match h.what {
            WaterSound::Splash => &sounds.splash,
            WaterSound::Plop => &sounds.plop,
            WaterSound::Wade => &sounds.wade,
        };
        if clips.is_empty() || h.loud <= 0.0 {
            continue;
        }
        // splitmix64's finish: two numbers from the one.
        let mut n = h.seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        n = (n ^ (n >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        n = (n ^ (n >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        n ^= n >> 31;
        let stray = (n >> 32) as f32 / u32::MAX as f32 * 2.0 - 1.0;
        // Larger things sound lower.
        let low = (0.6 / h.size.max(0.05)).powf(0.2).clamp(0.75, 1.3);
        queue.0.push(SoundEvent {
            entity: h.water,
            clip: clips[(n as u32) as usize % clips.len()].clone(),
            volume: h.loud * sounds.volume,
            position: Some(h.position),
            speed: low * (1.0 + stray * sounds.vary),
        });
    }
}
