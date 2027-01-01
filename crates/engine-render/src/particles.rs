//! Particle emitters (ADR-0039, ADR-0108): a scene-authorable component whose
//! particles are a pure function of its parameters, its `seed` and its
//! `age` — never entities, never simulated step by step. The renderer
//! evaluates every live particle on the CPU at extraction time
//! (`ParticleEmitter::particles`) and draws them as camera-facing
//! billboards, added to the frame or blended over it; the `particles` system
//! (`particles_step`) only advances `age`, and for an emitter whose
//! particles stay where they're born (`space = "world"`, ADR-0126) keeps
//! where it has been.

use std::collections::VecDeque;

use engine_core::scheduler::SystemArgs;
use engine_core::{SystemError, Transform};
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
/// `burst` particles are born at once as the run begins, besides `rate`'s: a
/// muzzle flash or a hit is a `burst` and no `rate`, over when its last
/// particle dies (`is_finished`), and `restart` fires it again (ADR-0126).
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
    /// Particles born all at once as the run begins (ADR-0126).
    #[serde(default, skip_serializing_if = "is_default")]
    pub burst: u32,
    /// What its particles move with once born (ADR-0126).
    #[serde(default, skip_serializing_if = "is_default")]
    pub space: SimulationSpace,
    /// The `particles` system despawns the entity once the run is over.
    #[serde(default, skip_serializing_if = "is_default")]
    pub despawn: bool,
}

/// What an emitter's particles move with (ADR-0126). Lowercase in scene
/// files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SimulationSpace {
    /// The emitter: all of them go where it goes. A torch's flame.
    #[default]
    Local,
    /// Nothing: each stays on its own way from where the emitter was when
    /// it was born. Smoke behind a rocket, dust behind feet.
    World,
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
            burst: 0,
            space: SimulationSpace::Local,
            despawn: false,
        }
    }

    /// `count` particles at once and no more, its entity despawned with the
    /// last of them: sparks, a muzzle flash, debris.
    pub fn one_shot(count: u32, lifetime: f32) -> Self {
        Self {
            burst: count,
            despawn: true,
            ..Self::new(0.0, lifetime)
        }
    }

    /// Begins a new run at age 0, its `burst` again. What was alive of the
    /// last one is gone.
    pub fn restart(&mut self) {
        self.emitting = true;
        self.age = 0.0;
        self.stopped_at = None;
    }

    /// Whether the run has been and its last particle is dead: one switched
    /// off, or a `burst` without a `rate`. One that never began isn't.
    pub fn is_finished(&self) -> bool {
        let end = match (self.emitting, self.stopped_at) {
            (true, None) if self.is_one_shot() => 0.0,
            (false, Some(stop)) if stop > 0.0 && self.is_one_shot() => 0.0,
            (false, Some(stop)) if stop > 0.0 => stop,
            _ => return false,
        };
        self.age >= end + self.lifetime
    }

    fn is_one_shot(&self) -> bool {
        self.burst > 0 && self.rate <= 0.0
    }

    /// One tick of the run's clock — what `particles_step` does to each
    /// emitter. Emitting: a run that had stopped restarts at age 0, then
    /// `age` grows by `dt`. Not emitting: `stopped_at` is pinned to the
    /// current age the first time, and `age` keeps growing only until the
    /// last particle has died (`stopped_at + lifetime`), so an idle emitter
    /// (including one that never started) stays still. So does a `burst`
    /// without a `rate` once it's over.
    pub fn advance(&mut self, dt: f32) {
        if self.emitting {
            if self.stopped_at.take().is_some() {
                self.age = 0.0;
            }
            self.age += dt;
            if self.is_one_shot() {
                self.age = self.age.min(self.lifetime);
            }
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
    /// `burst + floor(rate * lifetime) + 1`, whatever its age. What
    /// `MAX_PARTICLES` is checked against, so a scene that's over the cap
    /// fails on its first frame, not when its fire gets going.
    pub fn capacity(&self) -> usize {
        let steady = match self.rate > 0.0 {
            true => (f64::from(self.rate) * f64::from(self.lifetime)).floor() as usize + 1,
            false => 0,
        };
        steady.saturating_add(self.burst as usize)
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
        self.particles_from(|_| origin)
    }

    /// Every live particle, each from where `origin` says the emitter was at
    /// the age it was born at.
    pub(crate) fn particles_from(&self, origin: impl Fn(f64) -> Vec3) -> Vec<Particle> {
        let mut out = Vec::new();
        let (age, end) = self.timeline();
        if end <= 0.0 {
            return out;
        }
        for i in 0..u64::from(self.burst) {
            out.extend(self.particle(BURST + i, age, origin(0.0)));
        }
        if self.rate <= 0.0 {
            return out;
        }
        let rate = f64::from(self.rate);
        let lifetime = f64::from(self.lifetime);
        // Births at `i / rate` in `(age - lifetime, end)`; widened by one
        // index each way and filtered exactly below.
        let first = ((age - lifetime) * rate).floor().max(0.0) as u64;
        let last = (end * rate).ceil() as u64;
        for i in first..=last {
            let born = i as f64 / rate;
            if born >= end {
                break;
            }
            out.extend(self.particle(i, age - born, origin(born)));
        }
        out
    }

    /// Particle `i`, `t` seconds after it was born of an emitter at
    /// `origin`, if it's alive.
    fn particle(&self, i: u64, t: f64, origin: Vec3) -> Option<Particle> {
        let random = |stream: u64| unit_random(u64::from(self.seed), i, stream);
        let life = f64::from(self.lifetime) * (1.0 - f64::from(self.lifetime_jitter) * random(0));
        if !(t > 0.0 && t < life) {
            return None;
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
        Some(Particle {
            position,
            size: lerp(self.size_start, self.size_end),
            color: [
                lerp(self.color_start[0], self.color_end[0]),
                lerp(self.color_start[1], self.color_end[1]),
                lerp(self.color_start[2], self.color_end[2]),
            ],
            opacity: lerp(self.opacity_start, self.opacity_end) * appeared,
        })
    }
}

/// The first of a burst's particles' numbers, past any a `rate` reaches: a
/// burst leaves the steady ones as they'd be without it.
const BURST: u64 = 1 << 40;

/// Faster than this, metres a second, an emitter was put somewhere, not
/// moved there: nothing is born on the way.
const PUT: f32 = 500.0;

/// Where an emitter with `space = "world"` has been while its living
/// particles were born: the `particles` system's (ADR-0126). The dump shows
/// a summary.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(from = "EmitterTrackSummary")]
pub struct EmitterTrack {
    /// Oldest first.
    points: VecDeque<TrackPoint>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct TrackPoint {
    /// The emitter's `age` there.
    age: f32,
    position: Vec3,
    /// It was put here, not moved here from the point before.
    put: bool,
}

/// What a world dump shows of an [`EmitterTrack`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EmitterTrackSummary {
    pub points: usize,
    /// A 64-bit FNV-1a, 16 hex digits, of every point.
    pub digest: String,
}

impl EmitterTrack {
    /// It's at `position` at `age`, `dt` after the last. Forgets what
    /// nothing alive was born at.
    fn push(&mut self, age: f32, position: Vec3, dt: f32, lifetime: f32) {
        let last = self.points.back().copied();
        if last.is_some_and(|l| l.age >= age) {
            return;
        }
        let point = TrackPoint {
            age,
            position,
            put: last.is_some_and(|l| l.position.distance(position) > PUT * dt),
        };
        // One that stays is where it came to rest and where it is now.
        let n = self.points.len();
        let resting = n >= 2
            && self.points.range(n - 2..).all(|p| p.position == position)
            && !self.points[n - 1].put;
        match resting {
            true => self.points[n - 1].age = age,
            false => self.points.push_back(point),
        }
        while self.points.len() > 1 && self.points[1].age <= age - lifetime {
            self.points.pop_front();
        }
    }

    /// Where it was at `age`; `None` if it has been nowhere.
    pub(crate) fn at(&self, age: f64) -> Option<Vec3> {
        let next = self.points.partition_point(|p| f64::from(p.age) < age);
        let after = self.points.get(next).or(self.points.back())?;
        let before = match next.checked_sub(1).and_then(|i| self.points.get(i)) {
            Some(before) if !after.put && after.age > before.age => before,
            _ => return Some(after.position),
        };
        let (from, to) = (f64::from(before.age), f64::from(after.age));
        let share = ((age - from) / (to - from)).clamp(0.0, 1.0) as f32;
        Some(before.position.lerp(after.position, share))
    }

    pub fn summary(&self) -> EmitterTrackSummary {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        for p in &self.points {
            let [x, y, z] = p.position.to_array();
            let values = [p.age, x, y, z, f32::from(u8::from(p.put))];
            for byte in values.iter().flat_map(|v| v.to_bits().to_le_bytes()) {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
            }
        }
        EmitterTrackSummary {
            points: self.points.len(),
            digest: format!("{hash:016x}"),
        }
    }
}

impl Serialize for EmitterTrack {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.summary().serialize(serializer)
    }
}

/// A summary can't be read back into its points: it starts again.
impl From<EmitterTrackSummary> for EmitterTrack {
    fn from(_: EmitterTrackSummary) -> Self {
        Self::default()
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
/// `dt` (`ParticleEmitter::advance`), notes where those with
/// `space = "world"` are, and despawns those with `despawn` that are over.
/// Never fails, and touches no RNG — particles draw their randomness from
/// each emitter's own `seed`. After what moves the emitters.
pub fn particles_step(args: &mut SystemArgs) -> Result<(), SystemError> {
    let mut untracked = Vec::new();
    let mut over = Vec::new();
    for (entity, (emitter, transform, track)) in args.world.query_mut::<(
        &mut ParticleEmitter,
        Option<&Transform>,
        Option<&mut EmitterTrack>,
    )>() {
        let begins = emitter.age == 0.0 || (emitter.emitting && emitter.stopped_at.is_some());
        emitter.advance(args.dt);
        if emitter.despawn && emitter.is_finished() {
            over.push(entity);
            continue;
        }
        let (SimulationSpace::World, Some(transform)) = (emitter.space, transform) else {
            continue;
        };
        let mut new = EmitterTrack::default();
        let tracked = track.is_some();
        let track = track.unwrap_or(&mut new);
        if begins {
            track.points.clear();
        }
        track.push(emitter.age, transform.position, args.dt, emitter.lifetime);
        if !tracked {
            untracked.push((entity, new));
        }
    }
    for (entity, track) in untracked {
        let _ = args.world.insert_one(entity, track);
    }
    for entity in over {
        let _ = args.world.despawn(entity);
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
    fn a_burst_is_all_there_at_once_over_when_its_last_dies_and_fires_again() {
        let mut flash = ParticleEmitter {
            velocity_spread: [1.0; 3],
            lifetime_jitter: 0.5,
            ..ParticleEmitter::one_shot(40, 0.25)
        };
        assert_eq!(flash.capacity(), 40);
        assert!(flash.particles(Vec3::ZERO).is_empty());
        let dt = 1.0 / 60.0;
        flash.advance(dt);
        let born = flash.particles(Vec3::ZERO);
        assert_eq!(born.len(), 40);
        assert!(born.iter().all(|p| p.position.length() < 2.0 * dt));
        assert!(!flash.is_finished());
        for _ in 0..30 {
            flash.advance(dt);
        }
        assert!(flash.particles(Vec3::ZERO).is_empty() && flash.is_finished());
        assert_eq!(flash.age, 0.25, "its clock rests");
        flash.restart();
        flash.advance(dt);
        assert_eq!(flash.particles(Vec3::ZERO), born);
    }

    #[test]
    fn a_burst_leaves_the_steady_ones_as_they_were() {
        let with = ParticleEmitter {
            burst: 25,
            age: 0.1,
            ..fire()
        };
        let without = ParticleEmitter {
            burst: 0,
            ..with.clone()
        };
        let (with, without) = (with.particles(Vec3::ZERO), without.particles(Vec3::ZERO));
        assert_eq!(with[25..], without[..]);
    }

    #[test]
    fn one_switched_off_finishes_and_one_never_begun_hasnt() {
        let mut idle = ParticleEmitter {
            emitting: false,
            burst: 5,
            ..ParticleEmitter::new(0.0, 0.5)
        };
        idle.advance(0.1);
        assert!(!idle.is_finished());
        let mut steady = ParticleEmitter::new(10.0, 0.5);
        for _ in 0..20 {
            steady.advance(0.1);
        }
        assert!(!steady.is_finished(), "it goes on");
        steady.emitting = false;
        steady.advance(0.1);
        assert!(!steady.is_finished());
        for _ in 0..6 {
            steady.advance(0.1);
        }
        assert!(steady.is_finished());
    }

    fn moving(emitter: ParticleEmitter) -> (engine_core::sim::Sim, hecs::Entity) {
        let mut sim = engine_core::sim::Sim::new(1, 1.0 / 60.0);
        sim.scheduler_mut().add_system("particles", particles_step);
        let e = sim.world.spawn((Transform::default(), emitter));
        (sim, e)
    }

    fn drawn(sim: &engine_core::sim::Sim, e: hecs::Entity) -> Vec<Particle> {
        let emitter = sim.world.get::<&ParticleEmitter>(e).unwrap();
        let track = sim.world.get::<&EmitterTrack>(e).unwrap();
        emitter.particles_from(|age| track.at(age).unwrap())
    }

    #[test]
    fn in_world_space_each_stays_where_it_was_born() {
        let (mut sim, e) = moving(ParticleEmitter {
            space: SimulationSpace::World,
            ..ParticleEmitter::new(240.0, 0.5)
        });
        for _ in 0..60 {
            sim.world.get::<&mut Transform>(e).unwrap().position.x += 0.1;
            sim.step().unwrap();
        }
        // Born evenly over the last half second of its way, at 6 m/s, and
        // not in clumps at each tick's end.
        let particles = drawn(&sim, e);
        assert!((119..=121).contains(&particles.len()));
        assert!((particles[0].position.x - 3.0).abs() < 0.05);
        assert!((particles.last().unwrap().position.x - 6.0).abs() < 0.05);
        for p in particles.windows(2) {
            let apart = p[1].position.x - p[0].position.x;
            assert!((apart - 0.025).abs() < 1e-3, "{apart}");
        }
        // Only what the living need is kept.
        assert!(sim.world.get::<&EmitterTrack>(e).unwrap().points.len() <= 32);
        // At rest they gather, and it keeps two points.
        for _ in 0..60 {
            sim.step().unwrap();
        }
        assert!(drawn(&sim, e)
            .iter()
            .all(|p| (p.position.x - 6.0).abs() < 1e-4));
        assert_eq!(sim.world.get::<&EmitterTrack>(e).unwrap().points.len(), 2);
    }

    #[test]
    fn one_put_elsewhere_or_started_again_leaves_none_on_the_way() {
        let (mut sim, e) = moving(ParticleEmitter {
            space: SimulationSpace::World,
            burst: 3,
            ..ParticleEmitter::new(600.0, 1.0)
        });
        for _ in 0..10 {
            sim.step().unwrap();
        }
        sim.world.get::<&mut Transform>(e).unwrap().position.x = 50.0;
        sim.step().unwrap();
        let particles = drawn(&sim, e);
        assert!(particles.iter().any(|p| p.position.x == 50.0));
        assert!(particles
            .iter()
            .all(|p| [0.0, 50.0].contains(&p.position.x)));
        sim.world.get::<&mut ParticleEmitter>(e).unwrap().restart();
        sim.world.get::<&mut Transform>(e).unwrap().position.x = 52.0;
        sim.step().unwrap();
        assert!(drawn(&sim, e).iter().all(|p| p.position.x == 52.0));
    }

    #[test]
    fn a_one_shots_entity_goes_with_its_last_particle() {
        let (mut sim, e) = moving(ParticleEmitter::one_shot(8, 0.1));
        for _ in 0..5 {
            sim.step().unwrap();
            assert!(sim.world.contains(e));
        }
        for _ in 0..3 {
            sim.step().unwrap();
        }
        assert!(!sim.world.contains(e));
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
