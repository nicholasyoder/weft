//! Day to dusk, M3's last step. The sun carries a [`DayCycle`], and
//! `day_cycle_system` moves the whole scene from the day it starts in to
//! dusk over `duration` seconds of sim time, then holds there:
//!
//! - the sun `Light` (the entity's own) sinks from `elevation[0]` to
//!   `elevation[1]` along a fixed `azimuth`, warms from `color[0]` to
//!   `color[1]` and dims from `intensity[0]` to `intensity[1]`;
//! - the sky crossfades from `[environment]`'s `map` (day) to its `map_b`
//!   (dusk) through `map_blend` (ADR-0040);
//! - every `Camera`'s exposure goes from `exposure[0]` to `exposure[1]`, so
//!   the frame darkens believably but stays playable;
//! - the fire's embers (`Fire::glow`) dim from `glow[0]` to `glow[1]`, so
//!   they don't read as hot plastic against the darker scene (P35).
//!
//! Progress is a pure function of the tick: after `n` ticks it's
//! `(start + n * dt) / duration`, clamped to 1. So the cycle is
//! deterministic, `render --ticks N` shows any point of it, and a scene
//! (or test) can start partway through by authoring `start`.
//!
//! The elevation sinks linearly in time, as the sun does near the horizon.
//! The color, the sky, the exposure and the glow follow
//! [`DayCycle::dusk`], an ease-in of the progress (`progress^1.5`): about
//! a third of the way to dusk at the midpoint, so the middle reads as late
//! afternoon and the change gathers pace as the sun gets low. The sun's
//! intensity falls later still (`progress³` of the way, evenly in stops):
//! a low sun is still a strong one until its path through the air gets
//! long, so the middle keeps crisp, long shadows in warm light.

use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::EnvironmentSettings;
use engine_render::{Camera, Light, LightKind};
use glam::Vec3;
use serde::{Deserialize, Serialize};

use crate::fire::Fire;

/// The time of day and how the scene changes with it. Sits on the sun.
/// `[day, dusk]` pairs are the values at the start and at full dusk.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "DayCycleFields")]
pub struct DayCycle {
    /// Seconds of play from the start of the cycle to full dusk.
    pub duration: f32,
    /// Seconds into the cycle at the scene's first tick: author it to
    /// start partway (`duration` starts at dusk).
    pub start: f32,
    /// Degrees, `atan2(z, x)` of the direction toward the sun: the
    /// azimuth both HDRIs' suns are at, so the light stays in front of
    /// the sky's sun disc as it sinks.
    pub azimuth: f32,
    /// The sun's elevation above the horizon, degrees.
    pub elevation: [f32; 2],
    /// The sun's color (linear RGB).
    pub color: [[f32; 3]; 2],
    /// The sun's intensity.
    pub intensity: [f32; 2],
    /// The camera's exposure, stops.
    pub exposure: [f32; 2],
    /// The fire's ember glow, as a multiplier on `Fire.ember`.
    pub glow: [f32; 2],
    /// Seconds into the cycle now (written every tick).
    pub elapsed: f32,
    /// `elapsed / duration`, clamped to 1: 0 is the start, 1 full dusk
    /// (written every tick).
    pub progress: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DayCycleFields {
    duration: f32,
    #[serde(default)]
    start: f32,
    azimuth: f32,
    elevation: [f32; 2],
    color: [[f32; 3]; 2],
    intensity: [f32; 2],
    exposure: [f32; 2],
    glow: [f32; 2],
    #[serde(default)]
    elapsed: f32,
    #[serde(default)]
    progress: f32,
}

impl TryFrom<DayCycleFields> for DayCycle {
    type Error = String;

    fn try_from(f: DayCycleFields) -> Result<Self, String> {
        let finite_non_negative = |v: f32| v.is_finite() && v >= 0.0;
        if !(f.duration.is_finite() && f.duration > 0.0) {
            return Err(format!(
                "DayCycle duration must be positive seconds (got {})",
                f.duration
            ));
        }
        if !finite_non_negative(f.start) {
            return Err(format!(
                "DayCycle start must be finite, non-negative seconds (got {})",
                f.start
            ));
        }
        if !f.azimuth.is_finite() {
            return Err(format!(
                "DayCycle azimuth must be finite degrees (got {})",
                f.azimuth
            ));
        }
        if !f.elevation.iter().all(|e| (-90.0..=90.0).contains(e)) {
            return Err(format!(
                "DayCycle elevation must be degrees within -90..90 (got {:?})",
                f.elevation
            ));
        }
        if !f.color.iter().flatten().copied().all(finite_non_negative) {
            return Err(format!(
                "DayCycle color must be finite and non-negative (got {:?})",
                f.color
            ));
        }
        // Positive, since intensity is interpolated in stops.
        if !f.intensity.iter().all(|i| i.is_finite() && *i > 0.0) {
            return Err(format!(
                "DayCycle intensity must be positive (got {:?})",
                f.intensity
            ));
        }
        if !f.exposure.iter().all(|e| e.is_finite()) {
            return Err(format!(
                "DayCycle exposure must be finite stops (got {:?})",
                f.exposure
            ));
        }
        if !f.glow.iter().copied().all(finite_non_negative) {
            return Err(format!(
                "DayCycle glow must be finite and non-negative (got {:?})",
                f.glow
            ));
        }
        Ok(Self {
            duration: f.duration,
            start: f.start,
            azimuth: f.azimuth,
            elevation: f.elevation,
            color: f.color,
            intensity: f.intensity,
            exposure: f.exposure,
            glow: f.glow,
            elapsed: f.elapsed,
            progress: f.progress,
        })
    }
}

impl engine_cli::registry::Named for DayCycle {
    const NAME: &'static str = "DayCycle";
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

impl DayCycle {
    /// Seconds into the cycle once `ticks` ticks have run.
    pub fn elapsed_after(&self, ticks: u64, dt: f32) -> f32 {
        (f64::from(self.start) + ticks as f64 * f64::from(dt)) as f32
    }

    /// How far from the start to full dusk `elapsed` seconds is, `0..=1`.
    pub fn progress_at(&self, elapsed: f32) -> f32 {
        (elapsed / self.duration).clamp(0.0, 1.0)
    }

    /// How dusky the light's color, the sky, the exposure and the glow are
    /// at `progress`, `0..=1`: an ease-in (`progress^1.5`), so the midpoint
    /// is about a third of the way to dusk and the change gathers pace as
    /// the sun nears the horizon.
    pub fn dusk(progress: f32) -> f32 {
        progress * progress.sqrt()
    }

    /// The sun's elevation at `progress`, degrees: linear in time.
    pub fn sun_elevation(&self, progress: f32) -> f32 {
        lerp(self.elevation[0], self.elevation[1], progress)
    }

    /// The sun `Light`'s direction at `progress`: away from the sun.
    pub fn sun_direction(&self, progress: f32) -> Vec3 {
        let (e, a) = (
            self.sun_elevation(progress).to_radians(),
            self.azimuth.to_radians(),
        );
        -Vec3::new(e.cos() * a.cos(), e.sin(), e.cos() * a.sin())
    }

    /// The sun's color at `progress`.
    pub fn sun_color(&self, progress: f32) -> [f32; 3] {
        let d = Self::dusk(progress);
        std::array::from_fn(|i| lerp(self.color[0][i], self.color[1][i], d))
    }

    /// The sun's intensity at `progress`: `progress³` of the way, evenly
    /// in stops, so it holds up through the afternoon and falls fast at
    /// the end.
    pub fn sun_intensity(&self, progress: f32) -> f32 {
        let d = progress.powi(3);
        self.intensity[0] * (self.intensity[1] / self.intensity[0]).powf(d)
    }

    /// How far the sky has faded from the day map to the dusk map.
    pub fn map_blend(&self, progress: f32) -> f32 {
        Self::dusk(progress)
    }

    /// The camera's exposure at `progress`, stops.
    pub fn exposure_at(&self, progress: f32) -> f32 {
        lerp(self.exposure[0], self.exposure[1], Self::dusk(progress))
    }

    /// The embers' glow multiplier at `progress`.
    pub fn glow_at(&self, progress: f32) -> f32 {
        lerp(self.glow[0], self.glow[1], Self::dusk(progress))
    }
}

/// Advances the [`DayCycle`] to this tick and writes the sun, the sky, the
/// camera's exposure and the embers' glow from it. Must run before "fire",
/// which reads the glow the same tick. Writes `map_blend` only when the
/// environment has a `map_b` to fade to.
pub fn day_cycle_system(args: &mut SystemArgs) -> Result<(), SystemError> {
    let mut cycles: Vec<(hecs::Entity, DayCycle)> = args
        .world
        .query::<&DayCycle>()
        .iter()
        .map(|(e, c)| (e, c.clone()))
        .collect();
    cycles.sort_by_key(|(e, _)| e.to_bits());
    let Some((sun, mut cycle)) = cycles.into_iter().next() else {
        return Ok(());
    };

    // This tick is the (tick + 1)th: after it, `tick + 1` ticks have run.
    cycle.elapsed = cycle.elapsed_after(args.tick + 1, args.dt);
    cycle.progress = cycle.progress_at(cycle.elapsed);
    let p = cycle.progress;

    if let Ok(mut light) = args.world.get::<&mut Light>(sun) {
        if let LightKind::Directional { direction } = &mut light.kind {
            *direction = cycle.sun_direction(p);
        }
        light.color = cycle.sun_color(p);
        light.intensity = cycle.sun_intensity(p);
    }
    for (_, camera) in args.world.query::<&mut Camera>().iter() {
        camera.exposure = cycle.exposure_at(p);
    }
    for (_, fire) in args.world.query::<&mut Fire>().iter() {
        fire.glow = cycle.glow_at(p);
    }
    if let Some(env) = args.resources.get_mut::<EnvironmentSettings>() {
        if env.map_b.is_some() {
            env.map_blend = cycle.map_blend(p);
        }
    }

    if let Ok(mut c) = args.world.get::<&mut DayCycle>(sun) {
        *c = cycle;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dusk_eases_in_from_zero_to_one() {
        assert_eq!(DayCycle::dusk(0.0), 0.0);
        assert!((DayCycle::dusk(0.5) - 0.353_553_4).abs() < 1e-6);
        assert_eq!(DayCycle::dusk(1.0), 1.0);
    }
}
