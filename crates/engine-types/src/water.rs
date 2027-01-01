//! Bodies of water (ADR-0111, ADR-0112): a [`FluidVolume`]'s waves, which
//! `engine-physics` floats things on and `engine-render`'s water.wgsl draws
//! by the same formula, and the ripples `engine-fluids` moves over them.

use std::f64::consts::TAU;
use std::sync::Arc;

use glam::{Vec2, Vec3};
use serde::{Deserialize, Serialize, Serializer};

use crate::Transform;

/// m/s².
pub const WATER_GRAVITY: f32 = 9.81;

/// How many waves a surface is the sum of.
pub const WAVE_COUNT: usize = 8;

/// Each wave's length over [`Waves::length`], its weight, and which way it
/// strays from [`Waves::direction`], as a share of the spread.
const WAVES: [(f32, f32, f32); WAVE_COUNT] = [
    (1.47, 0.9, 0.22),
    (1.0, 1.0, -0.15),
    (0.73, 0.8, 0.62),
    (0.53, 0.62, -0.71),
    (0.39, 0.48, 0.95),
    (0.29, 0.36, -0.42),
    (0.21, 0.27, -1.0),
    (0.16, 0.2, 0.5),
];

/// How many smaller waves are drawn between them, which nothing floats on.
pub const CHOP_COUNT: usize = 12;

/// Metres a pattern on the surface runs before it starts again.
const DRIFT_PERIOD: f64 = 65_536.0;

/// The steepest a surface's `height` may be over its `length`: past about
/// this a real one breaks.
const MAX_STEEPNESS: f32 = 0.1;

/// The waves on a [`FluidVolume`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Waves {
    /// Metres from trough to crest of the larger waves (the significant
    /// wave height: four standard deviations). 0 is flat.
    pub height: f32,
    /// Metres from crest to crest of the main one.
    pub length: f32,
    /// `[x, z]` they run toward.
    pub direction: [f32; 2],
    /// How far the smaller ones stray from it, 0 to 180.
    pub spread_degrees: f32,
    /// How rough the surface is between them, 0 to 1. Only drawn: nothing
    /// floats on it.
    pub chop: f32,
}

impl Default for Waves {
    fn default() -> Self {
        Self {
            height: 0.1,
            length: 5.0,
            direction: [1.0, 0.0],
            spread_degrees: 50.0,
            chop: 0.5,
        }
    }
}

/// The ripples things make moving through a [`FluidVolume`]: a square of
/// the surface that goes where they're looked at from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Ripples {
    /// How strong they are; 0 for none.
    pub strength: f32,
    /// Metres on a side.
    pub size: f32,
    /// Cells on a side.
    pub cells: u32,
    /// Metres a second they spread at.
    pub speed: f32,
    /// How fast they die down: to 1/e in `1 / damping` seconds.
    pub damping: f32,
    /// The entity the square is centred on; without one, a little ahead of
    /// the scene's camera.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub follow: Option<String>,
}

impl Default for Ripples {
    fn default() -> Self {
        Self {
            strength: 1.0,
            size: 16.0,
            cells: 128,
            speed: 2.2,
            damping: 0.5,
            follow: None,
        }
    }
}

/// A body of fluid at rest under gravity (ADR-0111): a box, its
/// `Transform`'s position the middle of its surface. Drawn with waves,
/// reflections and the bed seen through it; bodies with a `Buoyancy` float
/// in it, and characters wade.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "FluidVolumeFields")]
pub struct FluidVolume {
    pub fluid: String,
    /// Metres along x, down from the surface, and along z.
    pub size: [f32; 3],
    /// `[x, z]` m/s all of it goes (ADR-0113), over what the `Stream`s
    /// that run into it make.
    #[serde(skip_serializing_if = "still")]
    pub current: [f32; 2],
    pub waves: Waves,
    pub ripples: Ripples,
    /// How much of the light a metre of it scatters, 0 clear: how cloudy
    /// it is. It's the fluid's `color` it scatters.
    pub turbidity: f32,
    /// Foam where it's shallower than this, metres; 0 for none.
    pub shore_foam: f32,
    /// Foam on the steepest crests, 0 to 1.
    pub crest_foam: f32,
    /// How much of what's on screen it reflects, over the sky and the
    /// probes, 0 to 1.
    pub reflections: f32,
    /// The moving light it casts on its bed, 0 to 1.
    pub caustics: f32,
    /// Metres over its surface that what stands in it is wet.
    pub wet_shore: f32,
    /// How much slower someone walks in it up to the chest, 0 to 1.
    pub wading: f32,
    /// Whether what falls or wades into it throws drops.
    pub splashes: bool,
    pub visible: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FluidVolumeFields {
    #[serde(default = "water")]
    fluid: String,
    size: [f32; 3],
    #[serde(default)]
    current: [f32; 2],
    #[serde(default)]
    waves: Waves,
    #[serde(default)]
    ripples: Ripples,
    #[serde(default = "default_turbidity")]
    turbidity: f32,
    #[serde(default = "default_shore_foam")]
    shore_foam: f32,
    #[serde(default = "default_crest_foam")]
    crest_foam: f32,
    #[serde(default = "one")]
    reflections: f32,
    #[serde(default = "default_caustics")]
    caustics: f32,
    #[serde(default = "default_wet_shore")]
    wet_shore: f32,
    #[serde(default = "default_wading")]
    wading: f32,
    #[serde(default = "yes")]
    splashes: bool,
    #[serde(default = "yes")]
    visible: bool,
}

fn still(current: &[f32; 2]) -> bool {
    *current == [0.0; 2]
}

fn water() -> String {
    "water".to_string()
}
fn default_turbidity() -> f32 {
    0.12
}
fn default_shore_foam() -> f32 {
    0.12
}
fn default_crest_foam() -> f32 {
    0.3
}
fn one() -> f32 {
    1.0
}
fn default_caustics() -> f32 {
    0.8
}
fn default_wet_shore() -> f32 {
    0.15
}
fn default_wading() -> f32 {
    0.55
}
fn yes() -> bool {
    true
}

impl TryFrom<FluidVolumeFields> for FluidVolume {
    type Error = String;

    fn try_from(f: FluidVolumeFields) -> Result<Self, String> {
        let volume = FluidVolume {
            fluid: f.fluid,
            size: f.size,
            current: f.current,
            waves: f.waves,
            ripples: f.ripples,
            turbidity: f.turbidity,
            shore_foam: f.shore_foam,
            crest_foam: f.crest_foam,
            reflections: f.reflections,
            caustics: f.caustics,
            wet_shore: f.wet_shore,
            wading: f.wading,
            splashes: f.splashes,
            visible: f.visible,
        };
        volume.validate()?;
        Ok(volume)
    }
}

impl FluidVolume {
    /// A volume of `fluid` with everything else at its default.
    pub fn new(fluid: impl Into<String>, size: [f32; 3]) -> Self {
        Self {
            fluid: fluid.into(),
            size,
            current: [0.0; 2],
            waves: Waves::default(),
            ripples: Ripples::default(),
            turbidity: default_turbidity(),
            shore_foam: default_shore_foam(),
            crest_foam: default_crest_foam(),
            reflections: 1.0,
            caustics: default_caustics(),
            wet_shore: default_wet_shore(),
            wading: default_wading(),
            splashes: true,
            visible: true,
        }
    }

    /// Whether it can be drawn and floated on. The error is a sentence
    /// naming the field.
    pub fn validate(&self) -> Result<(), String> {
        let within =
            |name: &str, v: f32, lo: f32, hi: f32| match v.is_finite() && (lo..=hi).contains(&v) {
                true => Ok(()),
                false => Err(format!(
                    "FluidVolume {name} must be a number from {lo} to {hi} (got {v})"
                )),
            };
        if !self.size.iter().all(|s| s.is_finite() && *s > 0.0) {
            return Err(format!(
                "FluidVolume size must be three finite, positive numbers (got {:?})",
                self.size
            ));
        }
        for (name, v, hi) in [
            ("turbidity", self.turbidity, 100.0),
            ("shore_foam", self.shore_foam, 10.0),
            ("crest_foam", self.crest_foam, 1.0),
            ("reflections", self.reflections, 1.0),
            ("caustics", self.caustics, 1.0),
            ("wet_shore", self.wet_shore, 10.0),
            ("wading", self.wading, 1.0),
            ("waves.spread_degrees", self.waves.spread_degrees, 180.0),
            ("waves.chop", self.waves.chop, 1.0),
            ("ripples.strength", self.ripples.strength, 10.0),
            ("ripples.damping", self.ripples.damping, 100.0),
        ] {
            within(name, v, 0.0, hi)?;
        }
        for v in self.current {
            within("current", v, -10.0, 10.0)?;
        }
        let waves = &self.waves;
        within("waves.length", waves.length, 0.1, 1000.0)?;
        within(
            "waves.height",
            waves.height,
            0.0,
            waves.length * MAX_STEEPNESS,
        )?;
        let direction = Vec2::from(waves.direction);
        if !(direction.is_finite() && direction.length_squared() > 1e-12) {
            return Err(format!(
                "FluidVolume waves.direction must be a finite [x, z] that isn't zero (got {:?})",
                waves.direction
            ));
        }
        let ripples = &self.ripples;
        within("ripples.size", ripples.size, 1.0, 200.0)?;
        if !(16..=512).contains(&ripples.cells) {
            return Err(format!(
                "FluidVolume ripples.cells must be from 16 to 512 (got {})",
                ripples.cells
            ));
        }
        within("ripples.speed", ripples.speed, 0.01, 10.0)?;
        if ripples.follow.as_ref().is_some_and(String::is_empty) {
            return Err("FluidVolume ripples.follow must name an entity".to_string());
        }
        Ok(())
    }

    /// Whether a volume can be where `transform` puts it: level and
    /// unscaled.
    pub fn validate_transform(transform: &Transform) -> Result<(), String> {
        let level = transform.rotation.is_finite()
            && transform.rotation.abs_diff_eq(glam::Quat::IDENTITY, 1e-4);
        match transform.position.is_finite() && level && transform.scale == Vec3::ONE {
            true => Ok(()),
            false => Err(format!(
                "a FluidVolume's Transform can only place it: no rotation, and a scale of 1 \
                 (got {transform:?})"
            )),
        }
    }

    /// Its surface at `time` seconds, `center` its `Transform`'s position.
    pub fn surface(&self, center: Vec3, time: f64) -> WaterSurface {
        WaterSurface {
            center,
            half: Vec2::new(self.size[0], self.size[2]) * 0.5,
            bottom: center.y - self.size[1],
            waves: self.waves.at(self.size[1], time),
        }
    }
}

/// One wave at one moment. Its height at `p`, on the ground plane, is
/// `a · (cos θ + ½ k a cos 2θ)`, `θ = k · p + phase`: Stokes' second
/// order, whose crests are sharper than its troughs. water_waves.wgsl
/// repeats it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Wave {
    /// Radians a metre, along x and z.
    pub k: Vec2,
    pub amplitude: f32,
    /// Radians a second.
    pub omega: f32,
    /// Radians, 0 to 2π.
    pub phase: f32,
}

impl Waves {
    /// Its waves at `time` seconds over a bed `depth` metres down. They
    /// run at the speed water's do there.
    pub fn at(&self, depth: f32, time: f64) -> [Wave; WAVE_COUNT] {
        let variance: f32 = WAVES.iter().map(|(_, w, _)| w * w * 0.5).sum();
        let scale = self.height / (4.0 * variance.sqrt());
        let main = Vec2::from(self.direction).normalize_or(Vec2::X);
        let spread = self.spread_degrees.to_radians();
        let mut waves = [Wave {
            k: Vec2::ZERO,
            amplitude: 0.0,
            omega: 0.0,
            phase: 0.0,
        }; WAVE_COUNT];
        for (i, (wave, (length, weight, stray))) in waves.iter_mut().zip(WAVES).enumerate() {
            let k = std::f32::consts::TAU / (self.length * length);
            let omega = (WATER_GRAVITY * k * (k * depth).tanh()).sqrt();
            // Apart from each other by the golden ratio, so no moment has
            // them all in step.
            let start = (i as f64 * 0.618_033_988_75).fract() * TAU;
            let phase = (start - f64::from(omega) * time).rem_euclid(TAU) as f32;
            *wave = Wave {
                k: Vec2::from_angle(stray * spread).rotate(main) * k,
                amplitude: scale * weight,
                omega,
                phase,
            };
        }
        waves
    }

    /// The chop between them at `time` seconds: only drawn.
    pub fn chops(&self, time: f64) -> [Wave; CHOP_COUNT] {
        let main = Vec2::from(self.direction).normalize_or(Vec2::X);
        std::array::from_fn(|i| {
            let along = i as f32 / (CHOP_COUNT - 1) as f32;
            // From a little under the shortest wave down to a hand's width.
            let longest = (self.length * 0.13).clamp(0.3, 1.1);
            let length = longest * (0.11 / longest).powf(along);
            let k = std::f32::consts::TAU / length;
            // Water's own surface tension carries the shortest.
            let omega = (WATER_GRAVITY * k + 7.2e-5 * k * k * k).sqrt();
            // Every way but back.
            let turn = (i as f64 * 0.618_033_988_75).fract() as f32 * 2.0 - 1.0;
            let start = (i as f64 * 0.381_966_011_25).fract() * TAU;
            Wave {
                k: Vec2::from_angle(turn * 1.9).rotate(main) * k,
                amplitude: self.chop * 0.055 / k,
                omega,
                phase: (start - f64::from(omega) * time).rem_euclid(TAU) as f32,
            }
        })
    }

    /// How far the patterns on the surface (gusts, foam) have drifted,
    /// metres.
    pub fn drift(&self, time: f64) -> Vec2 {
        let main = Vec2::from(self.direction).normalize_or(Vec2::X);
        -main * (time * 0.35).rem_euclid(DRIFT_PERIOD) as f32
    }

    /// The most the surface is ever over or under its rest.
    pub fn bound(&self) -> f32 {
        let variance: f32 = WAVES.iter().map(|(_, w, _)| w * w * 0.5).sum();
        let scale = self.height / (4.0 * variance.sqrt());
        WAVES
            .iter()
            .map(|(length, weight, _)| {
                let (a, k) = (
                    scale * weight,
                    std::f32::consts::TAU / (self.length * length),
                );
                a * (1.0 + 0.5 * k * a)
            })
            .sum()
    }
}

/// A point of a surface.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WaterPoint {
    /// World metres.
    pub height: f32,
    /// Upward, unit length.
    pub normal: Vec3,
    /// How fast it rises, m/s.
    pub rise: f32,
}

/// A [`FluidVolume`]'s surface at one moment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WaterSurface {
    pub center: Vec3,
    /// Half its size along x and z.
    pub half: Vec2,
    /// The height of its bed.
    pub bottom: f32,
    pub waves: [Wave; WAVE_COUNT],
}

impl WaterSurface {
    /// Whether it lies over or under `(x, z)`.
    pub fn covers(&self, x: f32, z: f32) -> bool {
        (x - self.center.x).abs() <= self.half.x && (z - self.center.z).abs() <= self.half.y
    }

    /// The surface over `(x, z)`, its waves but not its ripples.
    pub fn at(&self, x: f32, z: f32) -> WaterPoint {
        let p = Vec2::new(x, z);
        let (mut height, mut slope, mut rise) = (0.0, Vec2::ZERO, 0.0);
        for w in &self.waves {
            let steep = w.k.length() * w.amplitude;
            let (s, c) = (w.k.dot(p) + w.phase).sin_cos();
            // cos 2θ and sin 2θ.
            let (s2, c2) = (2.0 * s * c, c * c - s * s);
            height += w.amplitude * (c + 0.5 * steep * c2);
            let turn = w.amplitude * (s + steep * s2);
            slope -= w.k * turn;
            rise += w.omega * turn;
        }
        WaterPoint {
            height: self.center.y + height,
            normal: Vec3::new(-slope.x, 1.0, -slope.y).normalize(),
            rise,
        }
    }
}

/// The ripples on a [`FluidVolume`] now, written by the `fluids` system: a
/// square grid of heights over its waves, in metres. The dump shows a
/// summary.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(from = "RipplesSummary")]
pub struct WaterRipples {
    /// Its first cell's place on the world's grid of such cells, along x
    /// and z: cell `i` is centred on `i * cell` metres.
    pub origin: [i32; 2],
    /// Cells on a side.
    pub cells: u32,
    /// Metres across one.
    pub cell: f32,
    /// By row (z), then column (x).
    pub heights: Arc<[f32]>,
    /// Metres a second.
    pub speeds: Arc<[f32]>,
    /// What's in the water, by entity.
    pub disturbers: Arc<[Disturber]>,
}

/// Something in a [`FluidVolume`], as it was on the last tick.
#[derive(Debug, Clone, PartialEq)]
pub struct Disturber {
    pub entity: u64,
    pub center: Vec3,
    /// What it takes the place of: discs, `[x, z, radius, depth]`.
    pub discs: Vec<[f32; 4]>,
    /// Metres it has waded since it last splashed.
    pub waded: f32,
    /// Ticks since it last fell in.
    pub since: u32,
}

/// What's in a `Stream`, as it was on the last tick: the `fluids` system's.
/// The dump shows how many.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(from = "usize")]
pub struct StreamBodies(pub Arc<[Disturber]>);

impl Serialize for StreamBodies {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.len().serialize(serializer)
    }
}

/// How many can't be read back into which: none are known yet.
impl From<usize> for StreamBodies {
    fn from(_: usize) -> Self {
        Self::default()
    }
}

/// What a world dump shows of a [`WaterRipples`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RipplesSummary {
    /// The middle of the square, `[x, z]`.
    pub center: [f32; 2],
    /// The farthest any cell is from the waves, metres.
    pub highest: f32,
    /// How many things are in the water.
    pub disturbers: usize,
    /// A 64-bit FNV-1a, 16 hex digits, of every cell's height and speed.
    pub digest: String,
}

impl WaterRipples {
    /// A still square.
    pub fn still(origin: [i32; 2], cells: u32, cell: f32) -> Self {
        let n = (cells * cells) as usize;
        Self {
            origin,
            cells,
            cell,
            heights: vec![0.0; n].into(),
            speeds: vec![0.0; n].into(),
            disturbers: Arc::from([]),
        }
    }

    pub fn summary(&self) -> RipplesSummary {
        let middle = (self.cells as f32 - 1.0) * 0.5;
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        for v in self.heights.iter().chain(self.speeds.iter()) {
            for byte in v.to_bits().to_le_bytes() {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
            }
        }
        RipplesSummary {
            center: self.origin.map(|o| (o as f32 + middle) * self.cell),
            highest: self.heights.iter().fold(0.0, |m, h| m.max(h.abs())),
            disturbers: self.disturbers.len(),
            digest: format!("{hash:016x}"),
        }
    }
}

impl Serialize for WaterRipples {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.summary().serialize(serializer)
    }
}

/// A summary can't be read back into what it sums up: the water starts
/// still.
impl From<RipplesSummary> for WaterRipples {
    fn from(_: RipplesSummary) -> Self {
        Self::still([0, 0], 16, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn surface(time: f64) -> WaterSurface {
        let mut volume = FluidVolume::new("water", [40.0, 3.0, 30.0]);
        volume.waves.height = 0.3;
        volume.surface(Vec3::new(5.0, 2.0, -4.0), time)
    }

    #[test]
    fn its_normal_and_rise_are_its_heights() {
        let (now, soon) = (surface(12.3), surface(12.3 + 1e-3));
        for i in 0..50 {
            let (x, z) = (i as f32 * 0.37 - 9.0, i as f32 * 0.21 - 3.0);
            let here = now.at(x, z);
            let d = 0.01;
            let slope = |dx: f32, dz: f32| {
                (now.at(x + dx, z + dz).height - now.at(x - dx, z - dz).height) / (2.0 * d)
            };
            let n = Vec3::new(-slope(d, 0.0), 1.0, -slope(0.0, d)).normalize();
            assert!((n - here.normal).length() < 2e-3, "{n} {}", here.normal);
            let rise = (soon.at(x, z).height - here.height) / 1e-3;
            assert!((rise - here.rise).abs() < 5e-3, "{rise} {}", here.rise);
        }
    }

    #[test]
    fn its_height_is_what_was_asked_for() {
        let waves = Waves {
            height: 0.3,
            ..Waves::default()
        };
        let (mut sum, mut squares, mut most) = (0.0_f64, 0.0_f64, 0.0_f32);
        let n = 40_000;
        for i in 0..n {
            let s = surface(f64::from(i) * 0.37);
            let h = s.at(i as f32 * 0.113, i as f32 * 0.071).height - 2.0;
            sum += f64::from(h);
            squares += f64::from(h * h);
            most = most.max(h.abs());
        }
        let mean = sum / f64::from(n);
        let significant = 4.0 * (squares / f64::from(n)).sqrt();
        assert!(mean.abs() < 0.005, "{mean}");
        assert!((significant - 0.3).abs() < 0.02, "{significant}");
        assert!(most <= waves.bound(), "{most} {}", waves.bound());
    }

    #[test]
    fn a_still_one_is_flat_and_a_long_run_keeps_its_phases() {
        let mut volume = FluidVolume::new("water", [10.0, 1.0, 10.0]);
        volume.waves.height = 0.0;
        let p = volume.surface(Vec3::ZERO, 3.0).at(1.0, 2.0);
        assert_eq!((p.height, p.normal, p.rise), (0.0, Vec3::Y, 0.0));
        // A day on, every phase is still within a turn.
        for w in volume.waves.at(1.0, 86_400.0) {
            assert!((0.0..=std::f32::consts::TAU).contains(&w.phase));
        }
    }

    #[test]
    fn what_cant_be_drawn_is_named() {
        let read = |text: serde_json::Value| {
            serde_json::from_value::<FluidVolume>(text).map_err(|e| e.to_string())
        };
        assert!(read(serde_json::json!({ "size": [4.0, 1.0, 4.0] })).is_ok());
        for (fields, named) in [
            (serde_json::json!({ "size": [4.0, 0.0, 4.0] }), "size"),
            (
                serde_json::json!({ "size": [4.0, 1.0, 4.0], "waves": { "height": 2.0 } }),
                "waves.height",
            ),
            (
                serde_json::json!({ "size": [4.0, 1.0, 4.0], "waves": { "direction": [0, 0] } }),
                "waves.direction",
            ),
            (
                serde_json::json!({ "size": [4.0, 1.0, 4.0], "ripples": { "cells": 4 } }),
                "ripples.cells",
            ),
            (
                serde_json::json!({ "size": [4.0, 1.0, 4.0], "turbidity": -1.0 }),
                "turbidity",
            ),
            (
                serde_json::json!({ "size": [4.0, 1.0, 4.0], "wet": 1 }),
                "wet",
            ),
        ] {
            let error = read(fields).unwrap_err();
            assert!(error.contains(named), "{named}: {error}");
        }
    }
}
