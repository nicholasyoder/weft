//! Particle emitters (ADR-0039, ADR-0108): a scene-authorable component whose
//! particles are a pure function of its parameters, its `seed` and its
//! `age` — never entities, never simulated step by step. The renderer
//! evaluates every live particle on the CPU at extraction time
//! (`ParticleEmitter::particles`) and draws them as camera-facing
//! billboards, added to the frame or blended over it; the `particles` system
//! (`particles_step`) only advances `age`.

use engine_core::scheduler::SystemArgs;
use engine_core::SystemError;
use glam::Vec3;
use serde::{Deserialize, Serialize};

/// The most particles a scene's emitters may have alive at once, summed
/// over every emitter's capacity (`ParticleEmitter::capacity`). Exceeding
/// it is `RenderError::TooManyParticles`, never truncation. 65 536
/// billboards cost 2 MiB of instance data and are cheap to evaluate on the
/// CPU; a campfire needs a few hundred.
pub const MAX_PARTICLES: usize = 65_536;

/// Where an emitter spawns its particles, around its entity's
/// `Transform.position`. Lowercase in scene files (`shape = "disc"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EmitterShape {
    /// Every particle starts exactly at the origin (`radius` is unused).
    #[default]
    Point,
    /// Uniformly over a horizontal disc (the XZ plane) of `radius`, like
    /// the bed of a fire.
    Disc,
    /// Uniformly through a ball of `radius`.
    Sphere,
}

/// A particle emitter on an entity with a `Transform` (ADR-0039). Its
/// particles are camera-facing billboards, by default blended additively into
/// the HDR frame after the opaque meshes and the sky, depth-tested but not
/// writing depth — so they're hidden behind solid objects, never sorted, and
/// suit fire, sparks and glows. Not lit; `color_*` is radiance, so it may
/// exceed 1 and feed bloom.
///
/// `blend = "alpha"` draws them over what's behind, sorted back to front
/// with every other see-through thing, `soft_distance` fades them where
/// they meet a surface, and `lit` lights them: smoke, dust and mist
/// (ADR-0108).
///
/// Particle `i` of a run is born `i / rate` seconds after the run began, at
/// a spot in `shape` drawn from `(seed, i)`, with velocity `velocity` plus
/// a uniform random offset in `±velocity_spread` per axis. It then moves as
/// `p0 + v t + a t² / 2` under constant `acceleration` and dies after
/// `lifetime` seconds (shortened by up to `lifetime_jitter` of it, also
/// per particle). Over its life its color and size go linearly from
/// `*_start` to `*_end`. So the whole set at any moment is a function of
/// this component alone: `render` at a tick is reproducible, and `inspect`
/// shows one emitter, not its particles.
///
/// `age` is the run's clock, in seconds. The `particles` system advances
/// it by `dt` each tick (it doesn't move without that system); authoring a
/// non-zero `age` starts the scene with the emitter already running, like
/// `Animator.time`. `emitting` is the switch a game flips: while it's
/// false no particles are born and the live ones finish their lives
/// (`stopped_at` records when the run stopped). Turning it back on starts
/// a fresh run at age 0, so a fire lit at runtime begins from nothing
/// rather than appearing mid-burn. Only `Transform.position` is used;
/// rotation and scale don't affect the emitter.
///
/// Every number must be finite; `rate`, `radius`, `velocity_spread`,
/// `color_*`, `size_*`, `age` and `stopped_at` must be non-negative,
/// `lifetime` positive, `lifetime_jitter` in `[0, 1)`, `opacity_*` and
/// `fade_in` in `[0, 1]` and `soft_distance` non-negative; otherwise
/// rendering fails with `RenderError::InvalidParticleEmitter`. Unknown keys
/// are rejected (`deny_unknown_fields`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParticleEmitter {
    /// Particles born per second.
    pub rate: f32,
    /// How long each particle lives, in seconds.
    pub lifetime: f32,
    /// The fraction of `lifetime` each particle may randomly lose, `[0, 1)`.
    #[serde(default)]
    pub lifetime_jitter: f32,
    /// Picks the random stream; two emitters with the same parameters and
    /// seed draw identical patterns.
    #[serde(default)]
    pub seed: u32,
    #[serde(default)]
    pub shape: EmitterShape,
    /// The disc's or ball's radius in meters.
    #[serde(default)]
    pub radius: f32,
    /// Mean initial velocity, meters per second, world space.
    #[serde(default)]
    pub velocity: [f32; 3],
    /// Per-axis half-width of the uniform random offset added to `velocity`.
    #[serde(default)]
    pub velocity_spread: [f32; 3],
    /// Constant acceleration, m/s² (buoyancy up, or gravity
    /// `[0, -9.81, 0]`).
    #[serde(default)]
    pub acceleration: [f32; 3],
    /// Linear RGB radiance at birth.
    #[serde(default = "default_color_start")]
    pub color_start: [f32; 3],
    /// Linear RGB radiance at death. Black (the default) is invisible
    /// under additive blending, so particles fade out.
    #[serde(default)]
    pub color_end: [f32; 3],
    /// Billboard width at birth, meters.
    #[serde(default = "default_size")]
    pub size_start: f32,
    /// Billboard width at death, meters.
    #[serde(default = "default_size")]
    pub size_end: f32,
    /// Content hash of an sRGB sprite whose RGB times alpha multiplies the
    /// color. `None` draws a soft round falloff.
    #[serde(default)]
    pub texture: Option<String>,
    /// Whether new particles are being born.
    #[serde(default = "default_true")]
    pub emitting: bool,
    /// Seconds since this run began; advanced by the `particles` system.
    #[serde(default)]
    pub age: f32,
    /// The `age` at which `emitting` went false, set by the `particles`
    /// system; `None` while emitting.
    #[serde(default)]
    pub stopped_at: Option<f32>,
    /// Whether its particles add light or cover what's behind (ADR-0108).
    #[serde(default, skip_serializing_if = "is_default")]
    pub blend: ParticleBlend,
    /// How much of what's behind it a particle covers, at its center, at
    /// birth and at death; of an additive one, a factor on its light.
    #[serde(default = "default_opacity", skip_serializing_if = "is_one")]
    pub opacity_start: f32,
    #[serde(default = "default_opacity", skip_serializing_if = "is_one")]
    pub opacity_end: f32,
    /// The share of its life a particle takes to appear, 0 to 1: its
    /// opacity rises from 0 over it.
    #[serde(default, skip_serializing_if = "is_default")]
    pub fade_in: f32,
    /// Metres over which a particle fades as it nears the surface behind
    /// it, or the camera; 0 cuts it off where they meet.
    #[serde(default, skip_serializing_if = "is_default")]
    pub soft_distance: f32,
    /// Lit by the sun (shadowed), every other light and the environment:
    /// `color_*` is then what it reflects, not what it gives off.
    #[serde(default, skip_serializing_if = "is_default")]
    pub lit: bool,
}

/// How an emitter's particles are blended (ADR-0108). Lowercase in scene
/// files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ParticleBlend {
    /// Added to what's behind: fire, sparks, glows.
    #[default]
    Additive,
    /// Over what's behind, by their opacity, drawn back to front with
    /// every see-through surface: smoke, dust, mist.
    Alpha,
}

fn default_opacity() -> f32 {
    1.0
}

// The fields of ADR-0108 are left out of a dump at their defaults, so an
// emitter without them dumps as it did before they existed.
fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

fn is_one(value: &f32) -> bool {
    *value == 1.0
}

fn default_color_start() -> [f32; 3] {
    [1.0, 1.0, 1.0]
}

fn default_size() -> f32 {
    0.1
}

fn default_true() -> bool {
    true
}

impl ParticleEmitter {
    /// A point emitter with every optional field at its default.
    pub fn new(rate: f32, lifetime: f32) -> Self {
        Self {
            rate,
            lifetime,
            lifetime_jitter: 0.0,
            seed: 0,
            shape: EmitterShape::Point,
            radius: 0.0,
            velocity: [0.0; 3],
            velocity_spread: [0.0; 3],
            acceleration: [0.0; 3],
            color_start: default_color_start(),
            color_end: [0.0; 3],
            size_start: default_size(),
            size_end: default_size(),
            texture: None,
            emitting: true,
            age: 0.0,
            stopped_at: None,
            blend: ParticleBlend::Additive,
            opacity_start: default_opacity(),
            opacity_end: default_opacity(),
            fade_in: 0.0,
            soft_distance: 0.0,
            lit: false,
        }
    }

    /// One tick of the run's clock — what `particles_step` does to each
    /// emitter. Emitting: a run that had stopped restarts at age 0, then
    /// `age` grows by `dt`. Not emitting: `stopped_at` is pinned to the
    /// current age the first time, and `age` keeps growing only until the
    /// last particle has died (`stopped_at + lifetime`), so an idle emitter
    /// (including one that never started) stays still.
    pub fn advance(&mut self, dt: f32) {
        if self.emitting {
            if self.stopped_at.take().is_some() {
                self.age = 0.0;
            }
            self.age += dt;
        } else {
            let stop = *self.stopped_at.get_or_insert(self.age);
            let end = stop + self.lifetime;
            // A run stopped at age 0 never had a birth: nothing to drain.
            if stop > 0.0 && self.age < end {
                self.age = (self.age + dt).min(end);
            }
        }
    }

    /// The run's clock as the renderer sees it: the effective age, and the
    /// age births stop at. Births happen at ages in `[0, end)`. A switched-
    /// on emitter whose `stopped_at` is still set is a restart the system
    /// hasn't applied yet, so it shows nothing rather than a pre-warmed run.
    fn timeline(&self) -> (f64, f64) {
        let age = f64::from(self.age);
        match (self.emitting, self.stopped_at) {
            (true, None) => (age, age),
            (true, Some(_)) => (0.0, 0.0),
            (false, stop) => (age, f64::from(stop.unwrap_or(self.age)).min(age)),
        }
    }

    /// The most particles this emitter can have alive at once:
    /// `floor(rate * lifetime) + 1`, whatever its age. What
    /// `MAX_PARTICLES` is checked against, so a scene that's over the cap
    /// fails on its first frame, not when its fire gets going.
    pub fn capacity(&self) -> usize {
        if self.rate <= 0.0 {
            return 0;
        }
        (f64::from(self.rate) * f64::from(self.lifetime)).floor() as usize + 1
    }

    /// Checks every field (see the type's doc comment); the reason names
    /// the first bad one.
    pub(crate) fn validate(&self) -> Result<(), String> {
        let finite = |name: &str, values: &[f32]| {
            if values.iter().all(|v| v.is_finite()) {
                Ok(())
            } else {
                Err(format!("{name} must be finite (got {values:?})"))
            }
        };
        let non_negative = |name: &str, values: &[f32]| {
            if values.iter().all(|v| v.is_finite() && *v >= 0.0) {
                Ok(())
            } else {
                Err(format!(
                    "{name} must be finite and non-negative (got {values:?})"
                ))
            }
        };
        non_negative("rate", &[self.rate])?;
        if !(self.lifetime.is_finite() && self.lifetime > 0.0) {
            return Err(format!(
                "lifetime must be a finite, positive number of seconds (got {})",
                self.lifetime
            ));
        }
        if !(self.lifetime_jitter.is_finite() && (0.0..1.0).contains(&self.lifetime_jitter)) {
            return Err(format!(
                "lifetime_jitter must be in [0, 1) (got {})",
                self.lifetime_jitter
            ));
        }
        non_negative("radius", &[self.radius])?;
        finite("velocity", &self.velocity)?;
        non_negative("velocity_spread", &self.velocity_spread)?;
        finite("acceleration", &self.acceleration)?;
        non_negative("color_start", &self.color_start)?;
        non_negative("color_end", &self.color_end)?;
        non_negative("size_start", &[self.size_start])?;
        non_negative("size_end", &[self.size_end])?;
        non_negative("age", &[self.age])?;
        if let Some(stop) = self.stopped_at {
            non_negative("stopped_at", &[stop])?;
        }
        for (name, value) in [
            ("opacity_start", self.opacity_start),
            ("opacity_end", self.opacity_end),
            ("fade_in", self.fade_in),
        ] {
            if !(value.is_finite() && (0.0..=1.0).contains(&value)) {
                return Err(format!(
                    "{name} must be a finite number from 0 to 1 (got {value})"
                ));
            }
        }
        non_negative("soft_distance", &[self.soft_distance])?;
        Ok(())
    }

    /// Every live particle, oldest first, for an emitter at `origin`. Pure:
    /// the same component and origin always give the same particles.
    pub(crate) fn particles(&self, origin: Vec3) -> Vec<Particle> {
        let mut out = Vec::new();
        let (age, end) = self.timeline();
        if self.rate <= 0.0 || end <= 0.0 {
            return out;
        }
        let rate = f64::from(self.rate);
        let lifetime = f64::from(self.lifetime);
        // Births at `i / rate` in `(age - lifetime, end)`; widened by one
        // index each way and filtered exactly below.
        let first = ((age - lifetime) * rate).floor().max(0.0) as u64;
        let last = (end * rate).ceil() as u64;
        let seed = u64::from(self.seed);
        for i in first..=last {
            let born = i as f64 / rate;
            if born >= end {
                break;
            }
            let t = age - born;
            let random = |stream: u64| unit_random(seed, i, stream);
            let life = lifetime * (1.0 - f64::from(self.lifetime_jitter) * random(0));
            if !(t > 0.0 && t < life) {
                continue;
            }
            let t = t as f32;
            let progress = t / life as f32;
            let spawn = match self.shape {
                EmitterShape::Point => Vec3::ZERO,
                EmitterShape::Disc => {
                    let r = self.radius * (random(1) as f32).sqrt();
                    let angle = std::f32::consts::TAU * random(2) as f32;
                    Vec3::new(r * angle.cos(), 0.0, r * angle.sin())
                }
                EmitterShape::Sphere => {
                    let r = self.radius * (random(1) as f32).cbrt();
                    let angle = std::f32::consts::TAU * random(2) as f32;
                    let z = 2.0 * random(3) as f32 - 1.0;
                    let ring = (1.0 - z * z).max(0.0).sqrt();
                    r * Vec3::new(ring * angle.cos(), z, ring * angle.sin())
                }
            };
            let spread = Vec3::from(self.velocity_spread);
            let jitter = Vec3::new(
                2.0 * random(4) as f32 - 1.0,
                2.0 * random(5) as f32 - 1.0,
                2.0 * random(6) as f32 - 1.0,
            );
            let velocity = Vec3::from(self.velocity) + spread * jitter;
            let acceleration = Vec3::from(self.acceleration);
            let position = origin + spawn + velocity * t + 0.5 * acceleration * t * t;
            let lerp = |a: f32, b: f32| a + (b - a) * progress;
            let appeared = match self.fade_in > 0.0 {
                true => (progress / self.fade_in).min(1.0),
                false => 1.0,
            };
            out.push(Particle {
                position,
                size: lerp(self.size_start, self.size_end),
                color: [
                    lerp(self.color_start[0], self.color_end[0]),
                    lerp(self.color_start[1], self.color_end[1]),
                    lerp(self.color_start[2], self.color_end[2]),
                ],
                opacity: lerp(self.opacity_start, self.opacity_end) * appeared,
            });
        }
        out
    }
}

/// One live particle, as the renderer draws it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Particle {
    pub position: Vec3,
    /// Billboard width, meters.
    pub size: f32,
    /// Linear RGB radiance, or what it reflects when lit.
    pub color: [f32; 3],
    /// 0 to 1, its fade-in included.
    pub opacity: f32,
}

/// A uniform number in `[0, 1)` for particle `index`'s `stream`th random
/// draw: SplitMix64's finalizer over the three inputs, top 53 bits.
/// Integer-only, so it's the same on every platform.
fn unit_random(seed: u64, index: u64, stream: u64) -> f64 {
    let mut z = seed
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(index.wrapping_mul(0xD1B5_4A32_D192_ED03))
        .wrapping_add(stream.wrapping_mul(0x8CB9_2BA7_2F3D_8DD7))
        .wrapping_add(0x6A09_E667_F3BC_C909);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    (z >> 11) as f64 / (1u64 << 53) as f64
}

/// The `particles` system: advances every `ParticleEmitter`'s run clock by
/// `dt` (`ParticleEmitter::advance`). Never fails, and touches no RNG —
/// particles draw their randomness from each emitter's own `seed`.
pub fn particles_step(args: &mut SystemArgs) -> Result<(), SystemError> {
    for (_, emitter) in args.world.query_mut::<&mut ParticleEmitter>() {
        emitter.advance(args.dt);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fire() -> ParticleEmitter {
        ParticleEmitter {
            shape: EmitterShape::Disc,
            radius: 0.3,
            velocity: [0.0, 1.0, 0.0],
            velocity_spread: [0.2, 0.3, 0.2],
            acceleration: [0.0, 0.5, 0.0],
            lifetime_jitter: 0.4,
            color_start: [4.0, 1.5, 0.3],
            size_start: 0.2,
            size_end: 0.05,
            age: 3.0,
            ..ParticleEmitter::new(60.0, 1.2)
        }
    }

    #[test]
    fn particles_are_a_pure_function_of_the_component() {
        let emitter = fire();
        let a = emitter.particles(Vec3::new(1.0, 0.0, 2.0));
        let b = emitter.clone().particles(Vec3::new(1.0, 0.0, 2.0));
        assert!(!a.is_empty());
        assert_eq!(a, b);
        let other_seed = ParticleEmitter {
            seed: 7,
            ..emitter.clone()
        };
        assert_ne!(a, other_seed.particles(Vec3::new(1.0, 0.0, 2.0)));
    }

    #[test]
    fn a_steady_emitter_has_about_rate_times_lifetime_alive_and_never_more_than_capacity() {
        let emitter = ParticleEmitter {
            lifetime_jitter: 0.0,
            ..fire()
        };
        let count = emitter.particles(Vec3::ZERO).len();
        assert!((71..=73).contains(&count), "{count}");
        assert!(count <= emitter.capacity());
        for step in 0..500 {
            let at = ParticleEmitter {
                age: step as f32 * 0.0137,
                ..emitter.clone()
            };
            assert!(at.particles(Vec3::ZERO).len() <= at.capacity());
        }
    }

    #[test]
    fn a_fresh_run_starts_empty_and_fills_from_birth() {
        let mut emitter = ParticleEmitter { age: 0.0, ..fire() };
        assert!(emitter.particles(Vec3::ZERO).is_empty());
        emitter.advance(0.125);
        let young = emitter.particles(Vec3::ZERO);
        // Births at 0, 1/60, ..., 7/60, all younger than 0.125 s.
        assert_eq!(young.len(), 8);
        for p in &young {
            assert!(p.position.y < 0.2, "{p:?}");
        }
    }

    #[test]
    fn an_idle_emitter_shows_nothing_and_its_clock_stays_still() {
        let mut emitter = ParticleEmitter {
            emitting: false,
            age: 0.0,
            ..fire()
        };
        for _ in 0..10 {
            emitter.advance(1.0 / 60.0);
            assert!(emitter.particles(Vec3::ZERO).is_empty());
        }
        assert_eq!(emitter.stopped_at, Some(0.0));
        assert_eq!(emitter.age, 0.0);
    }

    #[test]
    fn switching_on_starts_a_new_run_at_age_zero() {
        let mut emitter = ParticleEmitter {
            emitting: false,
            ..fire()
        };
        emitter.advance(1.0 / 60.0);
        emitter.emitting = true;
        // Not yet applied by the system: nothing pre-warmed shows.
        assert!(emitter.particles(Vec3::ZERO).is_empty());
        emitter.advance(0.125);
        assert_eq!(emitter.stopped_at, None);
        assert_eq!(emitter.age, 0.125);
        assert_eq!(emitter.particles(Vec3::ZERO).len(), 8);
    }

    #[test]
    fn switching_off_lets_live_particles_finish() {
        let mut emitter = fire();
        let dt = 1.0 / 60.0;
        let before = emitter.particles(Vec3::ZERO).len();
        emitter.emitting = false;
        emitter.advance(dt);
        assert_eq!(emitter.stopped_at, Some(3.0));
        let after = emitter.particles(Vec3::ZERO);
        assert!(!after.is_empty() && after.len() <= before);
        for _ in 0..200 {
            emitter.advance(dt);
        }
        assert!(emitter.particles(Vec3::ZERO).is_empty());
        assert_eq!(emitter.age, 3.0 + 1.2, "the clock stops once all are dead");
    }

    #[test]
    fn color_and_size_go_from_start_to_end_over_life() {
        let emitter = ParticleEmitter {
            color_start: [4.0, 2.0, 1.0],
            color_end: [0.0, 0.0, 1.0],
            size_start: 1.0,
            size_end: 0.0,
            age: 0.75,
            ..ParticleEmitter::new(1.0, 1.0)
        };
        // Born at 0, so 75% through its life.
        let particles = emitter.particles(Vec3::ZERO);
        assert_eq!(particles.len(), 1);
        let p = particles[0];
        assert!((p.size - 0.25).abs() < 1e-6, "{p:?}");
        assert!((p.color[0] - 1.0).abs() < 1e-6 && (p.color[2] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn motion_follows_velocity_and_acceleration() {
        let emitter = ParticleEmitter {
            velocity: [1.0, 2.0, 0.0],
            acceleration: [0.0, -10.0, 0.0],
            age: 0.5,
            ..ParticleEmitter::new(1.0, 2.0)
        };
        let p = emitter.particles(Vec3::new(0.0, 1.0, 0.0))[0];
        let expected = Vec3::new(0.5, 1.0 + 1.0 - 1.25, 0.0);
        assert!((p.position - expected).length() < 1e-5, "{p:?}");
    }

    #[test]
    fn shapes_stay_inside_their_radius() {
        for shape in [EmitterShape::Disc, EmitterShape::Sphere] {
            let emitter = ParticleEmitter {
                shape,
                radius: 0.5,
                age: 0.999,
                ..ParticleEmitter::new(500.0, 1.0)
            };
            let particles = emitter.particles(Vec3::ZERO);
            assert!(particles.len() > 400);
            for p in particles {
                assert!(p.position.length() <= 0.5 + 1e-5, "{shape:?} {p:?}");
                if shape == EmitterShape::Disc {
                    assert_eq!(p.position.y, 0.0);
                }
            }
        }
    }

    #[test]
    fn capacity_bounds_rate_times_lifetime() {
        assert_eq!(ParticleEmitter::new(0.0, 5.0).capacity(), 0);
        assert_eq!(ParticleEmitter::new(10.0, 2.0).capacity(), 21);
        assert_eq!(ParticleEmitter::new(10.0, 2.05).capacity(), 21);
    }

    #[test]
    fn validation_names_the_bad_field() {
        let cases: Vec<(&str, ParticleEmitter)> = vec![
            ("rate", ParticleEmitter::new(-1.0, 1.0)),
            ("lifetime", ParticleEmitter::new(1.0, 0.0)),
            ("lifetime", ParticleEmitter::new(1.0, f32::INFINITY)),
            (
                "lifetime_jitter",
                ParticleEmitter {
                    lifetime_jitter: 1.0,
                    ..ParticleEmitter::new(1.0, 1.0)
                },
            ),
            (
                "radius",
                ParticleEmitter {
                    radius: -0.1,
                    ..ParticleEmitter::new(1.0, 1.0)
                },
            ),
            (
                "velocity",
                ParticleEmitter {
                    velocity: [0.0, f32::NAN, 0.0],
                    ..ParticleEmitter::new(1.0, 1.0)
                },
            ),
            (
                "color_start",
                ParticleEmitter {
                    color_start: [-1.0, 0.0, 0.0],
                    ..ParticleEmitter::new(1.0, 1.0)
                },
            ),
            (
                "size_end",
                ParticleEmitter {
                    size_end: -0.5,
                    ..ParticleEmitter::new(1.0, 1.0)
                },
            ),
            (
                "age",
                ParticleEmitter {
                    age: -1.0,
                    ..ParticleEmitter::new(1.0, 1.0)
                },
            ),
        ];
        for (field, emitter) in cases {
            let reason = emitter.validate().unwrap_err();
            assert!(reason.starts_with(field), "{field}: {reason}");
        }
        assert_eq!(fire().validate(), Ok(()));
    }

    #[test]
    fn emitter_round_trips_through_json_with_defaults() {
        let json = serde_json::json!({ "rate": 20.0, "lifetime": 1.5 });
        let emitter: ParticleEmitter = serde_json::from_value(json).unwrap();
        assert_eq!(emitter, ParticleEmitter::new(20.0, 1.5));
        let full = fire();
        let back: ParticleEmitter =
            serde_json::from_value(serde_json::to_value(&full).unwrap()).unwrap();
        assert_eq!(back, full);
        let misspelled =
            serde_json::json!({ "rate": 1.0, "lifetime": 1.0, "colour_start": [1, 1, 1] });
        assert!(serde_json::from_value::<ParticleEmitter>(misspelled).is_err());
    }
}
