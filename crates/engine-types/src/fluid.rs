//! Fluid profiles, the wet marks fluids leave and the bursts of drops that
//! leave them (ADR-0110): what `engine-fluids` moves, `engine-script`
//! starts and `engine-render` draws.

use std::collections::BTreeMap;
use std::sync::Arc;

use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::Transform;

/// The profiles every scene has, by name.
pub const BUILT_IN_FLUIDS: [&str; 4] = ["blood", "mud", "oil", "water"];

/// The profile another starts from when it names none.
const DEFAULT_FLUID: &str = "water";

/// At most this many drops in one [`DropletBurst`].
pub const MAX_BURST_DROPS: u32 = 1024;

/// What a fluid looks like and how it moves (ADR-0110): one description
/// for its airborne drops, the marks they leave and, later, bodies of it.
/// Scenes name one (`fluid = "blood"`); `[fluid.<name>]` defines or
/// changes one. Colors are linear.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FluidProfile {
    /// Index of refraction, 1 to 3: how much a wet surface reflects.
    pub ior: f32,
    /// What's left of white light after `absorption_distance` metres of
    /// it, 0 to 1 a channel, as a `Material`'s.
    pub absorption_color: [f32; 3],
    /// Metres.
    pub absorption_distance: f32,
    /// The color it scatters itself: a cloudy fluid's body.
    pub color: [f32; 3],
    /// How much a film of it hides what it's on, 0 (clear) to 1.
    pub opacity: f32,
    /// How much an airborne drop hides what's behind it, 0 to 1.
    pub drop_opacity: f32,
    /// How white with air it is when it's thrown about, 0 to 1.
    pub foam: f32,
    /// A wet surface's roughness, 0 to 1.
    pub wet_roughness: f32,
    /// How much darker a surface soaked with it is, 0 to 1.
    pub wet_darken: f32,
    /// How much a film of it levels a surface's bumps, 0 to 1.
    pub wet_smoothing: f32,
    /// How far a film's edge rounds over, 0 (flat) to 1.
    pub bead: f32,
    /// What's left when it's dry, `dry_alpha` of it, 0 (dries clear) to 1.
    pub dry_color: [f32; 3],
    pub dry_alpha: f32,
    pub dry_roughness: f32,
    /// Seconds a mark takes to dry; 0 never dries.
    pub dry_time: f32,
    /// Pascal seconds: water is 0.001.
    pub viscosity: f32,
    /// Kilograms a cubic metre.
    pub density: f32,
    /// Newtons a metre.
    pub surface_tension: f32,
    /// How fast the air slows a drop, per second: its speed falls by e
    /// every `1 / drag` seconds.
    pub drag: f32,
    /// How large its marks are against what its viscosity and a drop's
    /// speed give.
    pub decal_scale: f32,
}

impl FluidProfile {
    /// A built-in profile.
    pub fn built_in(name: &str) -> Option<Self> {
        let water = Self {
            ior: 1.33,
            absorption_color: [0.25, 0.7, 0.8],
            absorption_distance: 0.8,
            color: [0.55, 0.62, 0.66],
            opacity: 0.0,
            drop_opacity: 0.5,
            foam: 0.8,
            wet_roughness: 0.06,
            wet_darken: 0.5,
            wet_smoothing: 0.7,
            bead: 0.5,
            dry_color: [0.0; 3],
            dry_alpha: 0.0,
            dry_roughness: 1.0,
            dry_time: 40.0,
            viscosity: 0.001,
            density: 1000.0,
            surface_tension: 0.072,
            drag: 0.3,
            decal_scale: 1.0,
        };
        Some(match name {
            "water" => water,
            "blood" => Self {
                ior: 1.35,
                absorption_color: [0.35, 0.012, 0.01],
                absorption_distance: 0.0004,
                color: [0.16, 0.003, 0.003],
                opacity: 0.75,
                drop_opacity: 0.95,
                foam: 0.0,
                wet_roughness: 0.1,
                wet_darken: 0.25,
                wet_smoothing: 0.8,
                bead: 0.6,
                dry_color: [0.03, 0.006, 0.004],
                dry_alpha: 0.94,
                dry_roughness: 0.8,
                dry_time: 60.0,
                viscosity: 0.004,
                density: 1060.0,
                surface_tension: 0.058,
                ..water
            },
            "oil" => Self {
                ior: 1.47,
                absorption_color: [0.25, 0.14, 0.04],
                absorption_distance: 0.002,
                color: [0.02, 0.014, 0.006],
                opacity: 0.55,
                drop_opacity: 0.9,
                foam: 0.0,
                wet_roughness: 0.08,
                wet_darken: 0.4,
                wet_smoothing: 0.9,
                dry_color: [0.02, 0.014, 0.008],
                dry_alpha: 0.5,
                dry_roughness: 0.45,
                dry_time: 0.0,
                viscosity: 0.1,
                density: 880.0,
                surface_tension: 0.032,
                ..water
            },
            "mud" => Self {
                absorption_color: [0.3, 0.18, 0.09],
                absorption_distance: 0.0005,
                color: [0.13, 0.08, 0.045],
                opacity: 0.95,
                drop_opacity: 1.0,
                foam: 0.0,
                wet_roughness: 0.35,
                wet_darken: 0.3,
                wet_smoothing: 0.5,
                bead: 0.5,
                dry_color: [0.27, 0.19, 0.12],
                dry_alpha: 0.9,
                dry_roughness: 0.95,
                dry_time: 120.0,
                viscosity: 0.5,
                density: 1500.0,
                ..water
            },
            _ => return None,
        })
    }

    /// Whether it can be drawn and moved. The error is a sentence naming
    /// the field.
    pub fn validate(&self) -> Result<(), String> {
        let share = |name: &str, v: f32| match v.is_finite() && (0.0..=1.0).contains(&v) {
            true => Ok(()),
            false => Err(format!("{name} must be a number from 0 to 1 (got {v})")),
        };
        let positive = |name: &str, v: f32| match v.is_finite() && v > 0.0 {
            true => Ok(()),
            false => Err(format!(
                "{name} must be a finite, positive number (got {v})"
            )),
        };
        let at_least_zero = |name: &str, v: f32| match v.is_finite() && v >= 0.0 {
            true => Ok(()),
            false => Err(format!(
                "{name} must be a finite, non-negative number (got {v})"
            )),
        };
        if !(self.ior.is_finite() && (1.0..=3.0).contains(&self.ior)) {
            return Err(format!("ior must be from 1 to 3 (got {})", self.ior));
        }
        for (name, color) in [
            ("absorption_color", self.absorption_color),
            ("color", self.color),
            ("dry_color", self.dry_color),
        ] {
            if !color
                .iter()
                .all(|c| c.is_finite() && (0.0..=1.0).contains(c))
            {
                return Err(format!(
                    "{name} must be three numbers from 0 to 1 (got {color:?})"
                ));
            }
        }
        for (name, v) in [
            ("opacity", self.opacity),
            ("drop_opacity", self.drop_opacity),
            ("foam", self.foam),
            ("wet_roughness", self.wet_roughness),
            ("wet_darken", self.wet_darken),
            ("wet_smoothing", self.wet_smoothing),
            ("bead", self.bead),
            ("dry_alpha", self.dry_alpha),
            ("dry_roughness", self.dry_roughness),
        ] {
            share(name, v)?;
        }
        for (name, v) in [
            ("absorption_distance", self.absorption_distance),
            ("viscosity", self.viscosity),
            ("density", self.density),
            ("surface_tension", self.surface_tension),
            ("decal_scale", self.decal_scale),
        ] {
            positive(name, v)?;
        }
        at_least_zero("dry_time", self.dry_time)?;
        at_least_zero("drag", self.drag)
    }

    /// What a metre of it absorbs (Beer-Lambert's coefficient), a channel
    /// that lets nothing through taken as letting a ten-thousandth.
    pub fn absorption(&self) -> [f32; 3] {
        self.absorption_color
            .map(|c| -c.max(1e-4).ln() / self.absorption_distance)
    }

    /// How dry a mark is, 0 to 1, `age` seconds on, drying `rate` times as
    /// fast as the profile says.
    pub fn dryness(&self, age: f32, rate: f32) -> f32 {
        match self.dry_time > 0.0 {
            true => (age.max(0.0) * rate / self.dry_time).clamp(0.0, 1.0),
            false => 0.0,
        }
    }

    /// Whether a mark this dry has gone: one that leaves nothing behind.
    pub fn gone(&self, dryness: f32) -> bool {
        dryness >= 1.0 && self.dry_alpha <= 0.0
    }
}

/// The scene's fluids (ADR-0110): the built-in profiles and the
/// `[fluid.<name>]` tables over them. A resource every sim has.
#[derive(Debug, Clone, PartialEq)]
pub struct Fluids {
    profiles: BTreeMap<String, FluidProfile>,
    /// Those the scene defined, which the world dump shows.
    defined: Vec<String>,
}

impl Default for Fluids {
    fn default() -> Self {
        let profiles = BUILT_IN_FLUIDS
            .iter()
            .map(|&name| {
                let profile = FluidProfile::built_in(name).expect("a built-in's name");
                (name.to_string(), profile)
            })
            .collect();
        Self {
            profiles,
            defined: Vec::new(),
        }
    }
}

impl Fluids {
    pub fn get(&self, name: &str) -> Option<&FluidProfile> {
        self.profiles.get(name)
    }

    /// Every profile's name, sorted.
    pub fn names(&self) -> Vec<String> {
        self.profiles.keys().cloned().collect()
    }

    /// Why `name` isn't a fluid, naming those that are.
    pub fn unknown(&self, name: &str) -> String {
        format!(
            "there's no fluid '{name}' (there are {})",
            self.names().join(", ")
        )
    }

    /// Adds or replaces a profile, as `[fluid.<name>]` does.
    pub fn insert(&mut self, name: impl Into<String>, profile: FluidProfile) -> Result<(), String> {
        let name = name.into();
        if name.is_empty() {
            return Err("a fluid needs a name".to_string());
        }
        profile.validate()?;
        if !self.defined.contains(&name) {
            self.defined.push(name.clone());
            self.defined.sort();
        }
        self.profiles.insert(name, profile);
        Ok(())
    }

    /// Adds `[fluid.<name>]` as a scene writes it: `fields` over the
    /// built-in profile `like` names, or the one of the same name, or
    /// water.
    pub fn define(&mut self, name: &str, fields: &serde_json::Value) -> Result<(), String> {
        let Some(fields) = fields.as_object() else {
            return Err("a fluid is a table".to_string());
        };
        let mut fields = fields.clone();
        let base = match fields.remove("like") {
            None => FluidProfile::built_in(name)
                .or_else(|| FluidProfile::built_in(DEFAULT_FLUID))
                .expect("water is built in"),
            Some(like) => like
                .as_str()
                .and_then(FluidProfile::built_in)
                .ok_or_else(|| {
                    format!(
                        "like must name a built-in fluid, one of {} (got {like})",
                        BUILT_IN_FLUIDS.join(", ")
                    )
                })?,
        };
        let mut whole = serde_json::to_value(base).expect("a profile serializes");
        let table = whole.as_object_mut().expect("a profile is a table");
        table.extend(fields);
        let profile = serde_json::from_value(whole).map_err(|e| e.to_string())?;
        self.insert(name, profile)
    }

    /// The profiles the scene defined, whole, for the world dump; `None`
    /// when it has only the built-in ones.
    pub fn dump(&self) -> Option<serde_json::Value> {
        if self.defined.is_empty() {
            return None;
        }
        let table = self
            .defined
            .iter()
            .map(|name| {
                let profile = serde_json::to_value(&self.profiles[name]);
                (name.clone(), profile.expect("a profile serializes"))
            })
            .collect();
        Some(serde_json::Value::Object(table))
    }
}

/// A mark's outline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecalShape {
    /// Round, its edge uneven by `irregularity`.
    #[default]
    Blob,
    /// The whole of `size`: a wet shore, a soaked strip of wall.
    Box,
}

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}
fn is_false(v: &bool) -> bool {
    !*v
}
fn one() -> f32 {
    1.0
}
fn default_depth() -> f32 {
    0.2
}
fn default_softness() -> f32 {
    0.15
}
fn default_irregularity() -> f32 {
    0.35
}
fn default_film() -> f32 {
    0.001
}
fn default_angle_fade() -> [f32; 2] {
    [50.0, 75.0]
}

/// A fluid on the surfaces around it (ADR-0109): every opaque, unskinned
/// mesh and terrain within a box centred on its `Transform` is wet with
/// `fluid` there, `size` metres along the `Transform`'s x and z and
/// `depth` along its y, which points out of the surface (so unrotated
/// it's on a floor). The `fluids` system ages it: it dries as the profile
/// says.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "DecalFields")]
pub struct Decal {
    pub fluid: String,
    pub size: [f32; 2],
    pub depth: f32,
    pub shape: DecalShape,
    /// How wide its edge fades, as a share of its half size, 0 to 1.
    pub softness: f32,
    /// How uneven its outline is, 0 to 1, `seed`'s own way.
    pub irregularity: f32,
    pub seed: u32,
    /// Metres of fluid in it where it's deepest: how much the fluid's own
    /// absorption tints it.
    pub film: f32,
    /// It fades out on surfaces turned this many degrees from facing it,
    /// from the first to the second.
    pub angle_fade_degrees: [f32; 2],
    /// How much of it there is, 0 to 1.
    pub strength: f32,
    /// Times as fast as the profile it dries; 0 stays wet.
    pub dry_rate: f32,
    /// Seconds since it was wet.
    pub age: f32,
    /// Despawns its entity once it has dried clear.
    #[serde(skip_serializing_if = "is_false")]
    pub despawn: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DecalFields {
    fluid: String,
    size: [f32; 2],
    #[serde(default = "default_depth")]
    depth: f32,
    #[serde(default)]
    shape: DecalShape,
    #[serde(default = "default_softness")]
    softness: f32,
    #[serde(default = "default_irregularity")]
    irregularity: f32,
    #[serde(default)]
    seed: u32,
    #[serde(default = "default_film")]
    film: f32,
    #[serde(default = "default_angle_fade")]
    angle_fade_degrees: [f32; 2],
    #[serde(default = "one")]
    strength: f32,
    #[serde(default = "one")]
    dry_rate: f32,
    #[serde(default)]
    age: f32,
    #[serde(default)]
    despawn: bool,
}

impl TryFrom<DecalFields> for Decal {
    type Error = String;

    fn try_from(f: DecalFields) -> Result<Self, String> {
        let decal = Decal {
            fluid: f.fluid,
            size: f.size,
            depth: f.depth,
            shape: f.shape,
            softness: f.softness,
            irregularity: f.irregularity,
            seed: f.seed,
            film: f.film,
            angle_fade_degrees: f.angle_fade_degrees,
            strength: f.strength,
            dry_rate: f.dry_rate,
            age: f.age,
            despawn: f.despawn,
        };
        decal.validate()?;
        Ok(decal)
    }
}

impl Decal {
    pub fn new(fluid: impl Into<String>, size: [f32; 2]) -> Self {
        Self {
            fluid: fluid.into(),
            size,
            depth: default_depth(),
            shape: DecalShape::Blob,
            softness: default_softness(),
            irregularity: default_irregularity(),
            seed: 0,
            film: default_film(),
            angle_fade_degrees: default_angle_fade(),
            strength: 1.0,
            dry_rate: 1.0,
            age: 0.0,
            despawn: false,
        }
    }

    /// Whether it can be drawn: what loading a scene checks, and the
    /// renderer again. The error is a sentence naming the field.
    pub fn validate(&self) -> Result<(), String> {
        let positive = |v: f32| v.is_finite() && v > 0.0;
        let share = |v: f32| v.is_finite() && (0.0..=1.0).contains(&v);
        let at_least_zero = |v: f32| v.is_finite() && v >= 0.0;
        if !self.size.iter().all(|&v| positive(v)) {
            return Err(format!(
                "Decal size must be two finite, positive numbers of metres (got {:?})",
                self.size
            ));
        }
        if !positive(self.depth) {
            return Err(format!(
                "Decal depth must be a finite, positive number of metres (got {})",
                self.depth
            ));
        }
        for (name, v) in [
            ("softness", self.softness),
            ("irregularity", self.irregularity),
            ("strength", self.strength),
        ] {
            if !share(v) {
                return Err(format!("Decal {name} must be from 0 to 1 (got {v})"));
            }
        }
        for (name, v) in [
            ("film", self.film),
            ("dry_rate", self.dry_rate),
            ("age", self.age),
        ] {
            if !at_least_zero(v) {
                return Err(format!(
                    "Decal {name} must be a finite, non-negative number (got {v})"
                ));
            }
        }
        let [from, to] = self.angle_fade_degrees;
        if !(from.is_finite() && to.is_finite() && 0.0 <= from && from < to && to <= 90.0) {
            return Err(format!(
                "Decal angle_fade_degrees must be two rising angles from 0 to 90 (got {:?})",
                self.angle_fade_degrees
            ));
        }
        Ok(())
    }
}

fn default_count() -> u32 {
    64
}
fn default_direction() -> [f32; 3] {
    [0.0, 1.0, 0.0]
}
fn default_speed() -> f32 {
    4.0
}
fn default_speed_jitter() -> f32 {
    0.4
}
fn default_spread() -> f32 {
    25.0
}
fn default_radius() -> f32 {
    0.02
}
fn default_drop_size() -> [f32; 2] {
    [0.003, 0.012]
}
fn default_lifetime() -> f32 {
    3.0
}

/// Drops of `fluid` thrown once from its `Transform` (ADR-0110). On the
/// tick it fires, the `fluids` system follows each drop's arc through the
/// world to what it will hit, and from then on the burst is its own: it
/// stays where it was thrown whatever its entity does. Each drop is drawn
/// until the tick it lands, and as a mark (a `Decal` in all but name) from
/// then on. Drops, and where they land, come from `seed`, or from the
/// sim's.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(try_from = "BurstFields")]
pub struct DropletBurst {
    pub fluid: String,
    pub count: u32,
    /// Where they're thrown, in the `Transform`'s space.
    pub direction: [f32; 3],
    /// Metres a second, and how far a drop's strays from it, as a share.
    pub speed: f32,
    pub speed_jitter: f32,
    /// The half angle of the cone they're thrown in, 0 to 180.
    pub spread_degrees: f32,
    /// Metres around the `Transform` they start in.
    pub radius: f32,
    /// The smallest and the largest drops' width, metres; most are small.
    pub size: [f32; 2],
    /// Seconds a drop that hits nothing flies.
    pub lifetime: f32,
    /// Seconds before it fires.
    pub delay: f32,
    /// How large its marks are, over the profile's `decal_scale`.
    pub decal_scale: f32,
    /// Times as fast as the profile its marks dry; 0 stays wet.
    pub dry_rate: f32,
    pub seed: Option<u64>,
    /// Despawns its entity once no drop or mark of it shows.
    pub despawn: bool,
    /// The system's: what it threw, once it has.
    pub thrown: Option<Thrown>,
}

/// A fired burst.
#[derive(Debug, Clone, PartialEq)]
pub struct Thrown {
    /// The tick it fired on.
    pub tick: u64,
    /// Ticks since.
    pub ticks: u32,
    /// Seconds since.
    pub age: f32,
    /// Shared, and never changed.
    pub drops: Arc<[Droplet]>,
}

/// One drop of a fired burst: its whole flight and what it leaves.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Droplet {
    pub origin: Vec3,
    pub velocity: Vec3,
    /// Metres across.
    pub size: f32,
    pub end: DropEnd,
    /// The tick, counted from the one that fired it, from which it's no
    /// longer in the air.
    pub end_tick: u32,
}

/// How a drop's flight ends.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DropEnd {
    /// On something that stays where it is, leaving this mark.
    Mark(DropMark),
    /// On something that moves, or in the air after its lifetime: gone.
    Gone,
}

/// The mark a drop leaves, as a decal's numbers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DropMark {
    pub position: Vec3,
    /// Its y out of the surface, its x along the drop's way over it.
    pub rotation: Quat,
    /// Metres along x and z.
    pub size: [f32; 2],
    pub depth: f32,
    pub irregularity: f32,
    pub film: f32,
    pub seed: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BurstFields {
    fluid: String,
    #[serde(default = "default_count")]
    count: u32,
    #[serde(default = "default_direction")]
    direction: [f32; 3],
    #[serde(default = "default_speed")]
    speed: f32,
    #[serde(default = "default_speed_jitter")]
    speed_jitter: f32,
    #[serde(default = "default_spread")]
    spread_degrees: f32,
    #[serde(default = "default_radius")]
    radius: f32,
    #[serde(default = "default_drop_size")]
    size: [f32; 2],
    #[serde(default = "default_lifetime")]
    lifetime: f32,
    #[serde(default)]
    delay: f32,
    #[serde(default = "one")]
    decal_scale: f32,
    #[serde(default = "one")]
    dry_rate: f32,
    #[serde(default)]
    seed: Option<u64>,
    #[serde(default)]
    despawn: bool,
}

impl TryFrom<BurstFields> for DropletBurst {
    type Error = String;

    fn try_from(f: BurstFields) -> Result<Self, String> {
        let burst = DropletBurst {
            fluid: f.fluid,
            count: f.count,
            direction: f.direction,
            speed: f.speed,
            speed_jitter: f.speed_jitter,
            spread_degrees: f.spread_degrees,
            radius: f.radius,
            size: f.size,
            lifetime: f.lifetime,
            delay: f.delay,
            decal_scale: f.decal_scale,
            dry_rate: f.dry_rate,
            seed: f.seed,
            despawn: f.despawn,
            thrown: None,
        };
        burst.validate()?;
        Ok(burst)
    }
}

/// Lifetimes past this would trace arcs for no one to see.
const MAX_DROP_LIFETIME: f32 = 20.0;

impl DropletBurst {
    pub fn new(fluid: impl Into<String>) -> Self {
        Self {
            fluid: fluid.into(),
            count: default_count(),
            direction: default_direction(),
            speed: default_speed(),
            speed_jitter: default_speed_jitter(),
            spread_degrees: default_spread(),
            radius: default_radius(),
            size: default_drop_size(),
            lifetime: default_lifetime(),
            delay: 0.0,
            decal_scale: 1.0,
            dry_rate: 1.0,
            seed: None,
            despawn: false,
            thrown: None,
        }
    }

    /// Whether it can be thrown. The error is a sentence naming the field.
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=MAX_BURST_DROPS).contains(&self.count) {
            return Err(format!(
                "DropletBurst count must be from 1 to {MAX_BURST_DROPS} (got {})",
                self.count
            ));
        }
        let direction = Vec3::from_array(self.direction);
        if !(direction.is_finite() && direction.length_squared() > 1e-12) {
            return Err(format!(
                "DropletBurst direction must be a finite vector that isn't zero (got {:?})",
                self.direction
            ));
        }
        for (name, v) in [
            ("speed", self.speed),
            ("radius", self.radius),
            ("delay", self.delay),
            ("dry_rate", self.dry_rate),
        ] {
            if !(v.is_finite() && v >= 0.0) {
                return Err(format!(
                    "DropletBurst {name} must be a finite, non-negative number (got {v})"
                ));
            }
        }
        if !(self.speed_jitter.is_finite() && (0.0..=1.0).contains(&self.speed_jitter)) {
            return Err(format!(
                "DropletBurst speed_jitter must be from 0 to 1 (got {})",
                self.speed_jitter
            ));
        }
        if !(self.spread_degrees.is_finite() && (0.0..=180.0).contains(&self.spread_degrees)) {
            return Err(format!(
                "DropletBurst spread_degrees must be from 0 to 180 (got {})",
                self.spread_degrees
            ));
        }
        let [small, large] = self.size;
        if !(small.is_finite() && large.is_finite() && 0.0 < small && small <= large) {
            return Err(format!(
                "DropletBurst size must be two positive widths in metres, the smaller first \
                 (got {:?})",
                self.size
            ));
        }
        if !(self.lifetime.is_finite() && self.lifetime > 0.0 && self.lifetime <= MAX_DROP_LIFETIME)
        {
            return Err(format!(
                "DropletBurst lifetime must be over 0 and at most {MAX_DROP_LIFETIME} seconds \
                 (got {})",
                self.lifetime
            ));
        }
        if !(self.decal_scale.is_finite() && self.decal_scale > 0.0) {
            return Err(format!(
                "DropletBurst decal_scale must be a finite, positive number (got {})",
                self.decal_scale
            ));
        }
        Ok(())
    }
}

/// Gravity on a drop, metres a second squared.
pub const DROP_GRAVITY: Vec3 = Vec3::new(0.0, -9.81, 0.0);

impl Droplet {
    /// Where it is `t` seconds into its flight, in air that slows it by
    /// `drag`.
    pub fn position(&self, t: f32, drag: f32) -> Vec3 {
        if drag * t < 1e-3 {
            return self.origin + self.velocity * t + DROP_GRAVITY * (0.5 * t * t);
        }
        // v' = g - drag v, integrated.
        let terminal = DROP_GRAVITY / drag;
        self.origin + terminal * t + (self.velocity - terminal) * (-(-drag * t).exp_m1() / drag)
    }

    /// How fast it goes then.
    pub fn velocity_at(&self, t: f32, drag: f32) -> Vec3 {
        if drag * t < 1e-3 {
            return self.velocity + DROP_GRAVITY * t;
        }
        let terminal = DROP_GRAVITY / drag;
        terminal + (self.velocity - terminal) * (-drag * t).exp()
    }
}

/// A burst's `thrown` in a world dump: how its drops are doing, and a
/// digest of every one of them for a determinism diff to compare.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ThrownSummary {
    pub tick: u64,
    pub age: f32,
    pub airborne: usize,
    pub marks: usize,
    pub gone: usize,
    pub digest: String,
}

impl Thrown {
    pub fn summary(&self) -> ThrownSummary {
        let (mut airborne, mut marks, mut gone) = (0, 0, 0);
        // FNV-1a, 64-bit, as a scatter's.
        let mut digest: u64 = 0xcbf2_9ce4_8422_2325;
        let mut eat = |word: u32| {
            for byte in word.to_le_bytes() {
                digest ^= u64::from(byte);
                digest = digest.wrapping_mul(0x0000_0100_0000_01b3);
            }
        };
        for drop in self.drops.iter() {
            match (drop.end, self.ticks < drop.end_tick) {
                (_, true) => airborne += 1,
                (DropEnd::Mark(_), _) => marks += 1,
                (DropEnd::Gone, _) => gone += 1,
            }
            let start = drop.origin.to_array().into_iter();
            start
                .chain(drop.velocity.to_array())
                .chain([drop.size])
                .for_each(|v| eat(v.to_bits()));
            eat(drop.end_tick);
            if let DropEnd::Mark(m) = drop.end {
                let words = m.position.to_array().into_iter();
                words
                    .chain(m.rotation.to_array())
                    .chain(m.size)
                    .chain([m.depth, m.irregularity, m.film])
                    .for_each(|v| eat(v.to_bits()));
                eat(m.seed);
            }
        }
        ThrownSummary {
            tick: self.tick,
            age: self.age,
            airborne,
            marks,
            gone,
            digest: format!("{digest:016x}"),
        }
    }
}

impl Serialize for DropletBurst {
    /// Its fields as a scene writes them, and `thrown` as a summary.
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Shown<'a> {
            fluid: &'a str,
            count: u32,
            direction: [f32; 3],
            speed: f32,
            speed_jitter: f32,
            spread_degrees: f32,
            radius: f32,
            size: [f32; 2],
            lifetime: f32,
            #[serde(skip_serializing_if = "is_zero")]
            delay: f32,
            decal_scale: f32,
            dry_rate: f32,
            #[serde(skip_serializing_if = "Option::is_none")]
            seed: Option<u64>,
            #[serde(skip_serializing_if = "is_false")]
            despawn: bool,
            #[serde(skip_serializing_if = "Option::is_none")]
            thrown: Option<ThrownSummary>,
        }
        Shown {
            fluid: &self.fluid,
            count: self.count,
            direction: self.direction,
            speed: self.speed,
            speed_jitter: self.speed_jitter,
            spread_degrees: self.spread_degrees,
            radius: self.radius,
            size: self.size,
            lifetime: self.lifetime,
            delay: self.delay,
            decal_scale: self.decal_scale,
            dry_rate: self.dry_rate,
            seed: self.seed,
            despawn: self.despawn,
            thrown: self.thrown.as_ref().map(Thrown::summary),
        }
        .serialize(serializer)
    }
}

/// A burst or a decal a script asked for this tick, which the `fluids`
/// system spawns on the next (scripts run after every system).
#[derive(Debug, Clone, PartialEq)]
pub enum FluidEvent {
    Burst {
        position: Vec3,
        burst: DropletBurst,
        /// The entity whose body the drops leave without hitting it.
        from: Option<hecs::Entity>,
    },
    Decal {
        transform: Transform,
        decal: Decal,
    },
}

/// What scripts asked for, in a `Sim`'s `Resources`. The `fluids` system
/// puts it there and takes what's in it, so without one a script's call
/// fails rather than doing nothing.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct FluidEventQueue(pub Vec<FluidEvent>);

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_scene_fluid_starts_from_the_profile_it_names_or_its_own_or_water() {
        let mut fluids = Fluids::default();
        assert_eq!(fluids.dump(), None);
        fluids
            .define("wine", &json!({"like": "blood", "dry_time": 9.0}))
            .unwrap();
        let blood = FluidProfile::built_in("blood").unwrap();
        let wine = FluidProfile {
            dry_time: 9.0,
            ..blood.clone()
        };
        assert_eq!(fluids.get("wine"), Some(&wine));
        fluids.define("blood", &json!({"opacity": 0.5})).unwrap();
        let thin = FluidProfile {
            opacity: 0.5,
            ..blood
        };
        assert_eq!(fluids.get("blood"), Some(&thin));
        fluids.define("rain", &json!({})).unwrap();
        assert_eq!(fluids.get("rain"), fluids.get("water"));
        let dump = fluids.dump().unwrap();
        let names: Vec<_> = dump.as_object().unwrap().keys().collect();
        assert_eq!(names, ["blood", "rain", "wine"]);
        // What's dumped defines the same fluids again.
        let mut again = Fluids::default();
        for (name, fields) in dump.as_object().unwrap() {
            again.define(name, fields).unwrap();
        }
        assert_eq!(again, fluids);
    }

    #[test]
    fn a_bad_fluid_is_refused_by_field() {
        for (fields, named) in [
            (json!({"ior": 0.5}), "ior"),
            (json!({"wet_roughness": 2.0}), "wet_roughness"),
            (json!({"absorption_distance": 0.0}), "absorption_distance"),
            (json!({"dry_time": -1.0}), "dry_time"),
            (json!({"color": [0.0, 2.0, 0.0]}), "color"),
            (json!({"viscosity": 0.0}), "viscosity"),
            (json!({"wetness": 1.0}), "wetness"),
            (json!({"like": "lava"}), "like"),
            (json!(3), "table"),
        ] {
            let error = Fluids::default().define("x", &fields).unwrap_err();
            assert!(error.contains(named), "{fields}: {error}");
        }
    }

    #[test]
    fn every_built_in_fluid_is_valid_and_water_dries_clear() {
        let fluids = Fluids::default();
        for name in BUILT_IN_FLUIDS {
            fluids.get(name).unwrap().validate().unwrap();
        }
        let (water, blood) = (fluids.get("water").unwrap(), fluids.get("blood").unwrap());
        assert!(water.gone(water.dryness(water.dry_time, 1.0)));
        assert!(!water.gone(water.dryness(water.dry_time, 0.9)));
        assert!(!blood.gone(1.0));
        let oil = fluids.get("oil").unwrap();
        assert_eq!(oil.dryness(1e6, 1.0), 0.0);
    }

    #[test]
    fn a_decal_loads_with_defaults_and_refuses_what_cant_be_drawn() {
        let load = |v: serde_json::Value| serde_json::from_value::<Decal>(v);
        let decal = load(json!({"fluid": "water", "size": [1.0, 2.0]})).unwrap();
        assert_eq!(decal, Decal::new("water", [1.0, 2.0]));
        // A dump loads as the decal it shows.
        assert_eq!(load(serde_json::to_value(&decal).unwrap()).unwrap(), decal);
        for (field, value) in [
            ("size", json!([0.0, 1.0])),
            ("depth", json!(0.0)),
            ("softness", json!(1.5)),
            ("irregularity", json!(-0.1)),
            ("strength", json!(2.0)),
            ("film", json!(-1.0)),
            ("dry_rate", json!(-1.0)),
            ("angle_fade_degrees", json!([70.0, 60.0])),
            ("shape", json!("star")),
            ("wet", json!(true)),
        ] {
            let mut v = json!({"fluid": "water", "size": [1.0, 2.0]});
            v[field] = value;
            assert!(load(v).is_err(), "{field}");
        }
    }

    #[test]
    fn a_burst_loads_with_defaults_and_refuses_what_cant_be_thrown() {
        let load = |v: serde_json::Value| serde_json::from_value::<DropletBurst>(v);
        let burst = load(json!({"fluid": "blood"})).unwrap();
        assert_eq!(burst, DropletBurst::new("blood"));
        assert_eq!(load(serde_json::to_value(&burst).unwrap()).unwrap(), burst);
        for (field, value) in [
            ("count", json!(0)),
            ("count", json!(MAX_BURST_DROPS + 1)),
            ("direction", json!([0.0, 0.0, 0.0])),
            ("speed", json!(-1.0)),
            ("speed_jitter", json!(1.5)),
            ("spread_degrees", json!(200.0)),
            ("size", json!([0.02, 0.01])),
            ("lifetime", json!(0.0)),
            ("lifetime", json!(1e9)),
            ("decal_scale", json!(0.0)),
            ("thrown", json!({})),
        ] {
            let mut v = json!({"fluid": "blood"});
            v[field] = value;
            assert!(load(v).is_err(), "{field}");
        }
    }

    #[test]
    fn a_drops_arc_is_the_integral_of_its_velocity() {
        let drop = Droplet {
            origin: Vec3::new(1.0, 2.0, 3.0),
            velocity: Vec3::new(3.0, 4.0, -1.0),
            size: 0.01,
            end: DropEnd::Gone,
            end_tick: 0,
        };
        for drag in [0.0, 0.3, 2.0] {
            let (mut p, steps) = (drop.origin.as_dvec3(), 20_000);
            let dt = 1.0 / steps as f32;
            for i in 0..steps {
                let t = (i as f32 + 0.5) * dt;
                p += drop.velocity_at(t, drag).as_dvec3() * f64::from(dt);
            }
            let end = drop.position(1.0, drag);
            assert!((end - p.as_vec3()).length() < 1e-3, "{drag}: {end} {p}");
        }
    }
}
