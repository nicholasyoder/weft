//! What's only heard with one's head under.

use engine_audio::AudioSource;
use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::AudioSettings;
use serde::{Deserialize, Serialize};

/// Beside an `AudioSource`: as loud as `volume` with the camera under water,
/// silent over it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeardUnder {
    pub volume: f32,
}

/// Follows how muffled "fluids" has the world. Before "audio".
pub fn underwater_system(args: &mut SystemArgs) -> Result<(), SystemError> {
    let muffled = args
        .resources
        .get::<AudioSettings>()
        .map_or(0.0, |a| a.muffled);
    for (_, (source, under)) in args.world.query_mut::<(&mut AudioSource, &HeardUnder)>() {
        source.volume = under.volume * muffled;
    }
    Ok(())
}

impl engine_cli::registry::Named for HeardUnder {
    const NAME: &str = "HeardUnder";
}
