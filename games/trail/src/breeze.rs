//! The wind in the trees, heard as loud as it blows (trail M3): a
//! `Breeze` sets its entity's looping `AudioSource.volume` from the
//! scene's `[environment.wind]` strength (ADR-0082) every tick, a straight
//! line from `still` at strength 0 to `strong` at 1. It's loose on
//! purpose: the recording swells and dies away on its own, and the
//! gusts the firs show aren't followed, only how windy the day is, so a
//! system or script that changes the wind changes the bed with it.
//!
//! Runs before "audio", which takes a playing voice's new volume the same
//! tick (ADR-0080).

use engine_audio::AudioSource;
use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::EnvironmentSettings;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "BreezeFields")]
pub struct Breeze {
    /// The `AudioSource`'s volume in still air.
    pub still: f32,
    /// Its volume at wind strength 1, the strongest the sways are tuned
    /// for.
    pub strong: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BreezeFields {
    still: f32,
    strong: f32,
}

impl TryFrom<BreezeFields> for Breeze {
    type Error = String;

    fn try_from(f: BreezeFields) -> Result<Self, String> {
        if ![f.still, f.strong]
            .iter()
            .all(|v| v.is_finite() && *v >= 0.0)
        {
            return Err(format!(
                "Breeze volumes must be finite and non-negative (got still {}, strong {})",
                f.still, f.strong
            ));
        }
        Ok(Self {
            still: f.still,
            strong: f.strong,
        })
    }
}

impl engine_cli::registry::Named for Breeze {
    const NAME: &'static str = "Breeze";
}

impl Breeze {
    /// The volume for a wind of `strength` (0 to 1).
    pub fn volume(&self, strength: f32) -> f32 {
        let s = strength.clamp(0.0, 1.0);
        self.still + (self.strong - self.still) * s
    }
}

/// Sets every `Breeze`'s `AudioSource.volume` from the wind's strength,
/// writing only when it changes.
pub fn breeze_system(args: &mut SystemArgs) -> Result<(), SystemError> {
    let strength = args
        .resources
        .get::<EnvironmentSettings>()
        .map_or(0.0, |env| env.wind.strength);
    let changed: Vec<(hecs::Entity, f32)> = args
        .world
        .query::<(&Breeze, &AudioSource)>()
        .iter()
        .filter_map(|(e, (breeze, source))| {
            let volume = breeze.volume(strength);
            (volume != source.volume).then_some((e, volume))
        })
        .collect();
    for (entity, volume) in changed {
        if let Ok(mut source) = args.world.get::<&mut AudioSource>(entity) {
            source.volume = volume;
        }
    }
    Ok(())
}
