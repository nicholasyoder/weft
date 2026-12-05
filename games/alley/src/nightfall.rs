//! Dusk to night, M1's last step. The moon carries a [`Nightfall`], and
//! `nightfall_system` takes the alley from the dusk it starts in to night
//! over `duration` seconds of sim time, then holds there:
//!
//! - the sky crossfades from `[environment]`'s `map` (dusk) to its `map_b`
//!   (night) through `map_blend` (ADR-0040), so that its brightness falls
//!   evenly in stops from `map_intensity` to `map_b_intensity`;
//! - every `Camera`'s exposure goes from `exposure[0]` to `exposure[1]`,
//!   linearly in time (so evenly in stops too);
//! - the moon `Light` (the entity's own) goes from `moon_color[0]` and
//!   `moon_intensity[0]` to `[1]` in `moon_steps` discrete steps, not
//!   every tick: a `Light` that changes recaptures every light probe
//!   (ADR-0054, alley P32, ~0.2 s), so the moon changes `moon_steps` times
//!   in the whole fade. Its direction never changes.
//!
//! Lamps switch on partway: every entity with [`LightsOn`] has its
//! `Light` and its `Material`'s glow off, and its `AudioSource` stopped,
//! until `at` seconds into the fade, then on at the values the scene gave
//! them (the source playing). A lamp prefab carries one `LightsOn` on
//! every part, so its light, glass, bulb and buzz switch together, in one
//! tick (one recapture for every lamp that shares the time).
//!
//! Progress is a pure function of the tick: after `n` ticks it's
//! `(start + n * dt) / duration`, clamped to 1, so the fade is
//! deterministic, `render --ticks N` shows any point of it, and a scene or
//! test can start partway by authoring `start`.
//!
//! This is the campsite's `DayCycle` pattern, not its code: the campsite
//! moves its sun every tick and drives its fire's glow, where the alley
//! holds its light still for the probes and steps it, and switches lamps.
//! What the two share (progress from the tick, a crossfade and an
//! exposure ramp) is a few lines; see docs/history.md, Phase 50.

use engine_audio::AudioSource;
use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::EnvironmentSettings;
use engine_render::{Camera, Light, Material};
use serde::{Deserialize, Serialize};

/// The fall of night and how the scene changes with it. Sits on the moon.
/// `[dusk, night]` pairs are the values at the start and at full night.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "NightfallFields")]
pub struct Nightfall {
    /// Seconds of play from dusk to full night.
    pub duration: f32,
    /// Seconds into the fade at the scene's first tick: author it to start
    /// partway (`duration` starts at night).
    pub start: f32,
    /// The camera's exposure, stops.
    pub exposure: [f32; 2],
    /// The moon's color (linear RGB).
    pub moon_color: [[f32; 3]; 2],
    /// The moon's intensity.
    pub moon_intensity: [f32; 2],
    /// How many times the moon changes on the way, evenly spaced in time,
    /// the last at full night. Each is one probe recapture.
    pub moon_steps: u32,
    /// Seconds into the fade now (written every tick).
    pub elapsed: f32,
    /// `elapsed / duration`, clamped to 1: 0 is dusk, 1 full night
    /// (written every tick).
    pub progress: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NightfallFields {
    duration: f32,
    #[serde(default)]
    start: f32,
    exposure: [f32; 2],
    moon_color: [[f32; 3]; 2],
    moon_intensity: [f32; 2],
    moon_steps: u32,
    #[serde(default)]
    elapsed: f32,
    #[serde(default)]
    progress: f32,
}

impl TryFrom<NightfallFields> for Nightfall {
    type Error = String;

    fn try_from(f: NightfallFields) -> Result<Self, String> {
        let finite_non_negative = |v: f32| v.is_finite() && v >= 0.0;
        if !(f.duration.is_finite() && f.duration > 0.0) {
            return Err(format!(
                "Nightfall duration must be positive seconds (got {})",
                f.duration
            ));
        }
        if !finite_non_negative(f.start) {
            return Err(format!(
                "Nightfall start must be finite, non-negative seconds (got {})",
                f.start
            ));
        }
        if !f.exposure.iter().all(|e| e.is_finite()) {
            return Err(format!(
                "Nightfall exposure must be finite stops (got {:?})",
                f.exposure
            ));
        }
        if !f
            .moon_color
            .iter()
            .flatten()
            .copied()
            .all(finite_non_negative)
        {
            return Err(format!(
                "Nightfall moon_color must be finite and non-negative (got {:?})",
                f.moon_color
            ));
        }
        // Positive, since intensity is interpolated in stops.
        if !f.moon_intensity.iter().all(|i| i.is_finite() && *i > 0.0) {
            return Err(format!(
                "Nightfall moon_intensity must be positive (got {:?})",
                f.moon_intensity
            ));
        }
        if f.moon_steps == 0 {
            return Err("Nightfall moon_steps must be at least 1 (got 0)".to_string());
        }
        Ok(Self {
            duration: f.duration,
            start: f.start,
            exposure: f.exposure,
            moon_color: f.moon_color,
            moon_intensity: f.moon_intensity,
            moon_steps: f.moon_steps,
            elapsed: f.elapsed,
            progress: f.progress,
        })
    }
}

impl engine_cli::registry::Named for Nightfall {
    const NAME: &'static str = "Nightfall";
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

impl Nightfall {
    /// Seconds into the fade once `ticks` ticks have run.
    pub fn elapsed_after(&self, ticks: u64, dt: f32) -> f32 {
        (f64::from(self.start) + ticks as f64 * f64::from(dt)) as f32
    }

    /// How far from dusk to full night `elapsed` seconds is, `0..=1`.
    pub fn progress_at(&self, elapsed: f32) -> f32 {
        (elapsed / self.duration).clamp(0.0, 1.0)
    }

    /// The crossfade at `progress` that makes the sky's brightness fall
    /// evenly in stops, from 1 to `ratio` (the night map's intensity over
    /// the dusk map's): the sky is `(1 - b) + b * ratio` of the dusk sky,
    /// so `b = (1 - ratio^p) / (1 - ratio)`. Linear when the two are
    /// equally bright.
    pub fn map_blend(progress: f32, ratio: f32) -> f32 {
        if !(ratio.is_finite() && ratio > 0.0) || (ratio - 1.0).abs() < 1e-4 {
            return progress;
        }
        ((1.0 - ratio.powf(progress)) / (1.0 - ratio)).clamp(0.0, 1.0)
    }

    /// The camera's exposure at `progress`, stops: linear in time.
    pub fn exposure_at(&self, progress: f32) -> f32 {
        lerp(self.exposure[0], self.exposure[1], progress)
    }

    /// How far the moon has gone at `progress`, `0..=1`: the last of its
    /// `moon_steps` equal steps that `progress` has reached.
    pub fn moon_stage(&self, progress: f32) -> f32 {
        let steps = self.moon_steps as f32;
        ((progress * steps + 1e-4).floor() / steps).clamp(0.0, 1.0)
    }

    /// The moon's color at `progress`.
    pub fn moon_color_at(&self, progress: f32) -> [f32; 3] {
        let s = self.moon_stage(progress);
        std::array::from_fn(|i| lerp(self.moon_color[0][i], self.moon_color[1][i], s))
    }

    /// The moon's intensity at `progress`, its steps evenly in stops.
    pub fn moon_intensity_at(&self, progress: f32) -> f32 {
        let s = self.moon_stage(progress);
        self.moon_intensity[0] * (self.moon_intensity[1] / self.moon_intensity[0]).powf(s)
    }
}

/// A light that comes on partway through the [`Nightfall`]: the entity's
/// `Light` and its `Material`'s emissive are off before `at` seconds into
/// the fade and as authored from then on. Without a `Nightfall` it's on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LightsOn {
    /// Seconds into the fade when it comes on.
    pub at: f32,
    /// The authored `Light` intensity, kept the first tick (none: no
    /// `Light`).
    #[serde(default)]
    pub intensity: Option<f32>,
    /// The authored `Material` emissive, kept the first tick (none: no
    /// `Material`).
    #[serde(default)]
    pub emissive: Option<[f32; 3]>,
    /// Whether it's on now (written every tick).
    #[serde(default)]
    pub on: bool,
}

impl engine_cli::registry::Named for LightsOn {
    const NAME: &'static str = "LightsOn";
}

/// Advances the [`Nightfall`] to this tick and writes the sky's crossfade,
/// the cameras' exposure, the moon and the lamps' switches from it. Writes
/// `map_blend` only when the environment has a `map_b` to fade to, and
/// the moon's `Light` only when its stepped value changes.
pub fn nightfall_system(args: &mut SystemArgs) -> Result<(), SystemError> {
    let mut fades: Vec<(hecs::Entity, Nightfall)> = args
        .world
        .query::<&Nightfall>()
        .iter()
        .map(|(e, c)| (e, c.clone()))
        .collect();
    fades.sort_by_key(|(e, _)| e.to_bits());
    let fade = fades.into_iter().next().map(|(moon, mut fade)| {
        // This tick is the (tick + 1)th: after it, `tick + 1` ticks have run.
        fade.elapsed = fade.elapsed_after(args.tick + 1, args.dt);
        fade.progress = fade.progress_at(fade.elapsed);
        (moon, fade)
    });

    if let Some((moon, fade)) = &fade {
        let p = fade.progress;
        if let Ok(mut light) = args.world.get::<&mut Light>(*moon) {
            // Stepped, so between steps the values are the same bits and
            // the probes' capture key doesn't change.
            light.color = fade.moon_color_at(p);
            light.intensity = fade.moon_intensity_at(p);
        }
        for (_, camera) in args.world.query::<&mut Camera>().iter() {
            camera.exposure = fade.exposure_at(p);
        }
        if let Some(env) = args.resources.get_mut::<EnvironmentSettings>() {
            if env.map_b.is_some() {
                let ratio = if env.map_intensity > 0.0 {
                    env.map_b_intensity / env.map_intensity
                } else {
                    1.0
                };
                env.map_blend = Nightfall::map_blend(p, ratio);
            }
        }
        if let Ok(mut c) = args.world.get::<&mut Nightfall>(*moon) {
            *c = fade.clone();
        }
    }

    let elapsed = fade.as_ref().map(|(_, f)| f.elapsed);
    for (_, (switch, light, material, source)) in args
        .world
        .query::<(
            &mut LightsOn,
            Option<&mut Light>,
            Option<&mut Material>,
            Option<&mut AudioSource>,
        )>()
        .iter()
    {
        if let Some(light) = &light {
            switch.intensity.get_or_insert(light.intensity);
        }
        if let Some(material) = &material {
            switch.emissive.get_or_insert(material.emissive);
        }
        switch.on = elapsed.is_none_or(|e| e >= switch.at);
        if let (Some(light), Some(on)) = (light, switch.intensity) {
            light.intensity = if switch.on { on } else { 0.0 };
        }
        if let (Some(material), Some(on)) = (material, switch.emissive) {
            material.emissive = if switch.on { on } else { [0.0; 3] };
        }
        if let Some(source) = source {
            if source.playing != switch.on {
                source.playing = switch.on;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sky_falls_evenly_in_stops() {
        let ratio = 1.0 / 16.0;
        for (p, stops) in [(0.0, 0.0), (0.25, 1.0), (0.5, 2.0), (1.0, 4.0)] {
            let b = Nightfall::map_blend(p, ratio);
            let brightness = (1.0 - b) + b * ratio;
            assert!((-brightness.log2() - stops).abs() < 1e-4, "{p}: {b}");
        }
        assert_eq!(Nightfall::map_blend(0.3, 1.0), 0.3);
    }
}
