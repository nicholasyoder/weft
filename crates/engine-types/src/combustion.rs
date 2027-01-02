//! Fire, smoke, muzzle flashes and explosions as one thing: a box of
//! burning gas moved on the GPU (ADR-0130). A candle and a bomb differ by
//! their [`Fuel`], their size and where the fuel comes in. Only drawn, and
//! it lights the scene: nothing is pushed or burnt by it. What's fixed in
//! the scene is solid to it, and its clock is a [`CombustionTrack`].

use std::collections::BTreeMap;

use glam::{IVec3, Quat, Vec3};
use serde::{Deserialize, Serialize};

/// The most places fuel comes in, debris included.
pub const MAX_FIRE_SOURCES: usize = 32;
/// The most burning bits an explosion throws.
pub const MAX_DEBRIS: u32 = 20;
/// The most sparks one has.
pub const MAX_SPARKS: u32 = 4096;
/// The most and the fewest cells along a side.
pub const FIRE_CELLS: (u32, u32) = (8, 192);

/// How a fuel burns, and what its flame and smoke look like.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fuel {
    /// Kelvin it catches at.
    pub ignition: f32,
    /// How fast it burns where there's air and it's hot, 1/s.
    pub burn: f32,
    /// Kelvin over the air its flame can reach.
    pub heat: f32,
    /// How much of the gas's growth as it heats is felt: 1 is real.
    pub expansion: f32,
    /// 0 burns only where it meets air (wax, wood), 1 brings its own
    /// oxygen (powder).
    pub premixed: f32,
    /// Glowing soot a unit of it makes, and how fast that burns out, 1/s.
    pub soot: f32,
    pub burnout: f32,
    /// How much of the burnt-out soot is left as smoke.
    pub smoke: f32,
    /// How fast smoke thins by itself, 1/s.
    pub clearing: f32,
    /// What a metre of soot and of smoke hides.
    pub soot_density: f32,
    pub smoke_density: f32,
    /// How white the smoke is, 0 to 1.
    pub albedo: f32,
    /// The blue of the reaction itself, where there's no soot yet.
    pub blue: f32,
    /// Heat lost by radiating (by T⁴) and by mixing with what's round it,
    /// 1/s at 1,000 K over and 1/s.
    pub radiates: f32,
    pub mixes: f32,
    /// How hard hot gas rises, and how hard smoke sinks: 1 is real.
    pub buoyancy: f32,
    pub weight: f32,
    /// How much of the swirl the grid loses is put back, and how much is
    /// added that's too small for it.
    pub swirl: f32,
    pub turbulence: f32,
}

/// The fuels built in.
pub const FUELS: [&str; 6] = ["wax", "wood", "petrol", "propellant", "explosive", "gas"];

impl Fuel {
    pub fn named(name: &str) -> Option<Self> {
        let wood = Self {
            ignition: 600.0,
            burn: 9.0,
            heat: 1620.0,
            expansion: 0.6,
            premixed: 0.05,
            soot: 1.0,
            burnout: 4.0,
            smoke: 0.9,
            clearing: 0.06,
            soot_density: 3.0,
            smoke_density: 3.5,
            albedo: 0.3,
            blue: 0.0,
            radiates: 0.16,
            mixes: 0.5,
            buoyancy: 1.0,
            weight: 0.0,
            swirl: 0.35,
            turbulence: 0.5,
        };
        Some(match name {
            "wood" => wood,
            "wax" => Self {
                burn: 90.0,
                heat: 1650.0,
                expansion: 1.0,
                premixed: 0.02,
                burnout: 40.0,
                smoke: 0.0,
                soot_density: 160.0,
                blue: 2.5,
                radiates: 0.5,
                mixes: 1.0,
                swirl: 0.0,
                turbulence: 0.0,
                buoyancy: 0.15,
                ..wood
            },
            "petrol" => Self {
                burn: 7.0,
                heat: 1700.0,
                smoke: 0.9,
                smoke_density: 5.0,
                albedo: 0.12,
                clearing: 0.06,
                ..wood
            },
            "gas" => Self {
                burn: 25.0,
                heat: 1900.0,
                premixed: 0.4,
                soot: 0.15,
                smoke: 0.0,
                blue: 1.0,
                ..wood
            },
            "propellant" => Self {
                ignition: 500.0,
                burn: 900.0,
                heat: 2600.0,
                expansion: 0.8,
                premixed: 1.0,
                soot: 1.0,
                burnout: 90.0,
                smoke: 0.12,
                clearing: 1.5,
                soot_density: 14.0,
                smoke_density: 7.0,
                albedo: 0.8,
                blue: 0.0,
                radiates: 9.0,
                mixes: 3.0,
                buoyancy: 1.0,
                weight: 0.0,
                swirl: 0.5,
                turbulence: 0.3,
            },
            "explosive" => Self {
                ignition: 500.0,
                burn: 5.0,
                heat: 1950.0,
                expansion: 1.0,
                premixed: 0.35,
                soot: 1.0,
                burnout: 2.4,
                smoke: 1.0,
                clearing: 0.03,
                soot_density: 1.6,
                smoke_density: 13.0,
                albedo: 0.16,
                blue: 0.0,
                radiates: 0.32,
                mixes: 0.15,
                buoyancy: 0.7,
                weight: 0.0,
                swirl: 0.5,
                turbulence: 0.7,
            },
            _ => return None,
        })
    }

    /// Seconds what's left of it takes to be gone once its sources are
    /// over ([`Combustion::linger`]).
    fn lingers(name: &str) -> f32 {
        match name {
            "wax" => 0.6,
            "gas" => 2.0,
            "propellant" => 2.0,
            "wood" => 6.0,
            "petrol" => 9.0,
            _ => 12.0,
        }
    }

    fn fields(&mut self) -> [(&'static str, &mut f32); 19] {
        [
            ("ignition", &mut self.ignition),
            ("burn", &mut self.burn),
            ("heat", &mut self.heat),
            ("expansion", &mut self.expansion),
            ("premixed", &mut self.premixed),
            ("soot", &mut self.soot),
            ("burnout", &mut self.burnout),
            ("smoke", &mut self.smoke),
            ("clearing", &mut self.clearing),
            ("soot_density", &mut self.soot_density),
            ("smoke_density", &mut self.smoke_density),
            ("albedo", &mut self.albedo),
            ("blue", &mut self.blue),
            ("radiates", &mut self.radiates),
            ("mixes", &mut self.mixes),
            ("buoyancy", &mut self.buoyancy),
            ("weight", &mut self.weight),
            ("swirl", &mut self.swirl),
            ("turbulence", &mut self.turbulence),
        ]
    }
}

/// Where fuel, heat or smoke comes in: everything within `radius` of the
/// line from `at` to `to`, metres from the `Transform` and turned with it
/// and with [`Combustion::aim`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct FireSource {
    pub at: [f32; 3],
    /// `at` when left out: a ball.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<[f32; 3]>,
    pub radius: f32,
    /// How flat it is, 1 for not at all: a bed of fuel is 0.3.
    pub flat: f32,
    /// What the gas there is: fuel (0 to 1), kelvin, and smoke.
    pub fuel: f32,
    pub temperature: f32,
    pub smoke: f32,
    /// m/s it comes in at, and m/s outward from its middle.
    pub velocity: [f32; 3],
    pub blast: f32,
    /// How uneven it is, 0 to 1.
    pub uneven: f32,
    /// When, in seconds of the fire's own time since it was lit or last
    /// fired: from `start`, for `duration` (one step at 0), `count` times
    /// `every` seconds. Without a `duration` it goes on for good, from when
    /// it's lit, fired or not.
    pub start: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<f32>,
    pub every: f32,
    pub count: u32,
}

impl Default for FireSource {
    fn default() -> Self {
        Self {
            at: [0.0; 3],
            to: None,
            radius: 0.1,
            flat: 1.0,
            fuel: 1.0,
            temperature: 1100.0,
            smoke: 0.0,
            velocity: [0.0; 3],
            blast: 0.0,
            uneven: 0.0,
            start: 0.0,
            duration: None,
            every: 0.0,
            count: 1,
        }
    }
}

impl FireSource {
    /// Seconds from when it's fired to when the last of it has come in;
    /// `None` for one that goes on.
    pub fn lasts(&self) -> Option<f32> {
        let again = match self.every > 0.0 {
            true => (self.count - 1) as f32 * self.every,
            false => 0.0,
        };
        self.duration.map(|d| self.start + again + d)
    }

    /// Whether any of it comes in from `t` for `dt` seconds.
    pub fn active(&self, t: f32, dt: f32) -> bool {
        // A little early, so that rounding never has what's due just as a
        // step ends come in on both sides of it.
        let t = t - 0.01 * dt;
        let since = t + dt - self.start;
        if since <= 0.0 {
            return false;
        }
        let Some(duration) = self.duration else {
            return true;
        };
        let round = match self.every > 0.0 {
            // The last one that has begun by the end of the step.
            true => (((since / self.every).ceil() - 1.0).max(0.0)).min(self.count as f32 - 1.0),
            false => 0.0,
        };
        let began = self.start + round * self.every;
        t <= began || t < began + duration
    }
}

/// Burning bits an explosion throws, each trailing flame and smoke.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Debris {
    pub count: u32,
    /// m/s of the slowest and the fastest.
    pub speed: [f32; 2],
    /// Metres, and seconds it burns.
    pub radius: f32,
    pub life: f32,
}

/// Glowing specks carried by the gas.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sparks {
    pub count: u32,
    /// m/s they set off at, and seconds they last at most.
    pub speed: f32,
    pub life: f32,
    /// Metres across.
    pub size: f32,
    /// All at once, or over and over.
    #[serde(default)]
    pub burst: bool,
}

/// The light it casts on the scene: as bright and as warm as what burns.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FireLight {
    /// Metres from the `Transform`. Without shadows the light is where the
    /// fire is brightest instead.
    pub at: [f32; 3],
    pub range: f32,
    #[serde(default)]
    pub shadows: bool,
    /// Over what's physically its own.
    #[serde(default = "one")]
    pub gain: f32,
}

fn one() -> f32 {
    1.0
}

/// A box of burning gas. Its `Transform` is the middle of its bottom unless
/// `anchor` or `ahead` say otherwise; the box's sides stay along the world's
/// axes, and the gas where it is in the world, however that moves or turns.
/// The system `combustion` keeps its time: without it, nothing burns.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "CombustionFields")]
pub struct Combustion {
    /// One of [`FUELS`], and what's different about this one, by field.
    pub fuel: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub with: BTreeMap<String, f32>,
    /// Metres along x, y and z.
    pub size: [f32; 3],
    /// Cells along the longest of them.
    pub cells: u32,
    /// Where in the box the `Transform` is, as shares of its sides.
    pub anchor: [f32; 3],
    /// Metres the box is moved on from there the way it's aimed.
    pub ahead: f32,
    /// What turns its sources, light and way ahead, which is -z, on top of
    /// its `Transform`'s rotation: a camera's rotation for a gun's.
    pub aim: Quat,
    pub sources: Vec<FireSource>,
    /// Waits for [`Combustion::fire`], rather than being lit at `start`.
    pub triggered: bool,
    /// Fires it: the `combustion` system takes it up, and sets it back.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub fire: bool,
    /// Seconds from when its sources are over to when the last of its gas
    /// has thinned away, and it sleeps; by its `fuel` when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linger: Option<f32>,
    /// Whether its entity goes once it's burnt out.
    pub despawn: bool,
    /// Whether the scene's fixed colliders are solid to it.
    pub solids: bool,
    /// Drawn with the view models, over the world and hidden by them alone:
    /// the flash of a gun that is one.
    pub over_view_models: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub debris: Option<Debris>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sparks: Option<Sparks>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub light: Option<FireLight>,
    /// Whether its bottom is ground, or open.
    pub floor: bool,
    /// m/s along x and z, and how much of it comes and goes.
    pub wind: [f32; 2],
    pub gusts: f32,
    /// Seconds from when it's in the sim to when it's lit.
    pub start: f32,
    /// Its seconds to the sim's: under 1 is slow motion.
    pub rate: f32,
    /// Steps a tick, and rounds of its pressure a step.
    pub substeps: u32,
    pub iterations: u32,
    /// 0 to 1: how much of what moving the gas blurs is put back.
    pub sharpness: f32,
    /// 0 to 1: folds finer than a cell, only drawn.
    pub detail: f32,
    /// How bright its glow is to the scene's light.
    pub brightness: f32,
    pub seed: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, default)]
struct CombustionFields {
    fuel: String,
    with: BTreeMap<String, f32>,
    size: [f32; 3],
    cells: u32,
    anchor: [f32; 3],
    ahead: f32,
    aim: Quat,
    sources: Vec<FireSource>,
    triggered: bool,
    fire: bool,
    linger: Option<f32>,
    despawn: bool,
    solids: bool,
    over_view_models: bool,
    debris: Option<Debris>,
    sparks: Option<Sparks>,
    light: Option<FireLight>,
    floor: bool,
    wind: [f32; 2],
    gusts: f32,
    start: f32,
    rate: f32,
    substeps: u32,
    iterations: u32,
    sharpness: f32,
    detail: f32,
    brightness: f32,
    seed: u32,
}

impl Default for CombustionFields {
    fn default() -> Self {
        Self {
            fuel: "wood".to_string(),
            with: BTreeMap::new(),
            size: [1.5, 3.0, 1.5],
            cells: 64,
            anchor: [0.5, 0.0, 0.5],
            ahead: 0.0,
            aim: Quat::IDENTITY,
            sources: Vec::new(),
            triggered: false,
            fire: false,
            linger: None,
            despawn: false,
            solids: true,
            over_view_models: false,
            debris: None,
            sparks: None,
            light: None,
            floor: true,
            wind: [0.0; 2],
            gusts: 0.5,
            start: 0.0,
            rate: 1.0,
            substeps: 1,
            iterations: 16,
            sharpness: 1.0,
            detail: 0.5,
            brightness: 1.0,
            seed: 1,
        }
    }
}

impl CombustionFields {
    fn unchecked(self) -> Combustion {
        let f = self;
        Combustion {
            fuel: f.fuel,
            with: f.with,
            size: f.size,
            cells: f.cells,
            anchor: f.anchor,
            ahead: f.ahead,
            aim: f.aim,
            sources: f.sources,
            triggered: f.triggered,
            fire: f.fire,
            linger: f.linger,
            despawn: f.despawn,
            solids: f.solids,
            over_view_models: f.over_view_models,
            debris: f.debris,
            sparks: f.sparks,
            light: f.light,
            floor: f.floor,
            wind: f.wind,
            gusts: f.gusts,
            start: f.start,
            rate: f.rate,
            substeps: f.substeps,
            iterations: f.iterations,
            sharpness: f.sharpness,
            detail: f.detail,
            brightness: f.brightness,
            seed: f.seed,
        }
    }
}

/// What a scene's has for what it leaves out, and no source: not valid
/// until it has one.
impl Default for Combustion {
    fn default() -> Self {
        CombustionFields::default().unchecked()
    }
}

impl TryFrom<CombustionFields> for Combustion {
    type Error = String;

    fn try_from(f: CombustionFields) -> Result<Self, String> {
        let it = f.unchecked();
        it.validate()?;
        Ok(it)
    }
}

impl Combustion {
    /// Fires it in this tick, or in the next after the `combustion` system:
    /// its sources with a `duration` come in again from their `start`, into
    /// whatever gas is still there. One asleep wakes.
    pub fn fire(&mut self) {
        self.fire = true;
    }

    /// Aims it along `direction` in the world, for a `Transform` that isn't
    /// turned: a muzzle whose gun isn't a view model.
    pub fn aim_along(&mut self, direction: Vec3) {
        let way = direction.normalize_or(Vec3::NEG_Z);
        // Yaw and then pitch, so its top stays up.
        let flat = way.x.hypot(way.z);
        let yaw = match flat > 1e-6 {
            true => (-way.x).atan2(-way.z),
            false => 0.0,
        };
        self.aim = Quat::from_rotation_y(yaw) * Quat::from_rotation_x(way.y.atan2(flat));
    }

    /// Seconds its gas takes to be gone once its sources are over.
    pub fn lingers(&self) -> f32 {
        self.linger.unwrap_or_else(|| Fuel::lingers(&self.fuel))
    }

    /// Its low corner for a `Transform` at `at` turned by `turn`, `aim`
    /// included, in cells of the world's grid: what moves it moves it by
    /// whole cells.
    pub fn corner(&self, at: Vec3, turn: Quat) -> IVec3 {
        let sides = Vec3::from(self.grid().map(|n| n as f32));
        let middle = at + turn * Vec3::NEG_Z * self.ahead;
        (middle / self.cell() - sides * Vec3::from(self.anchor))
            .round()
            .as_ivec3()
    }

    /// The same in metres. A floor is the ground's, wherever that is.
    pub fn low(&self, at: Vec3, turn: Quat) -> Vec3 {
        let mut low = self.corner(at, turn).as_vec3() * self.cell();
        if self.floor {
            let middle = at + turn * Vec3::NEG_Z * self.ahead;
            low.y = middle.y - self.anchor[1] * self.extent().y;
        }
        low
    }

    /// Metres along its sides, of whole cells.
    pub fn extent(&self) -> Vec3 {
        Vec3::from(self.grid().map(|n| n as f32)) * self.cell()
    }

    /// Its fuel, with what's different about this one.
    pub fn burns(&self) -> Result<Fuel, String> {
        let mut fuel = Fuel::named(&self.fuel).ok_or_else(|| {
            format!(
                "`fuel` must be one of {} (got {:?})",
                FUELS.join(", "),
                self.fuel
            )
        })?;
        for (name, value) in &self.with {
            if !(value.is_finite() && *value >= 0.0) {
                return Err(format!("`with.{name}` must be finite and not negative"));
            }
            let mut fields = fuel.fields();
            let Some((_, field)) = fields.iter_mut().find(|(n, _)| n == name) else {
                let known = fields.map(|(n, _)| n).join(", ");
                return Err(format!("`with.{name}` isn't one of {known}"));
            };
            **field = *value;
        }
        Ok(fuel)
    }

    /// Metres a cell.
    pub fn cell(&self) -> f32 {
        self.size.into_iter().fold(0.0, f32::max) / self.cells as f32
    }

    /// Cells along x, y and z, a multiple of 4 each: its light is found on
    /// a grid that much coarser.
    pub fn grid(&self) -> [u32; 3] {
        let cell = self.cell();
        self.size
            .map(|s| ((s / cell / 4.0).round() as u32 * 4).max(FIRE_CELLS.0))
    }

    pub fn validate(&self) -> Result<(), String> {
        self.burns()?;
        let all = |v: &[f32]| v.iter().all(|v| v.is_finite());
        if !(all(&self.size) && self.size.iter().all(|s| *s > 0.0 && *s <= 200.0)) {
            return Err("`size` must be over 0 and at most 200 m along each axis".to_string());
        }
        if !(32..=FIRE_CELLS.1).contains(&self.cells) {
            return Err(format!("`cells` must be 32 to {}", FIRE_CELLS.1));
        }
        if !self.anchor.iter().all(|a| (0.0..=1.0).contains(a)) {
            return Err("`anchor` must be three shares, 0 to 1".to_string());
        }
        if !(self.ahead.is_finite() && self.ahead.abs() <= 200.0) {
            return Err("`ahead` must be at most 200 m".to_string());
        }
        if !(self.aim.is_finite() && (self.aim.length() - 1.0).abs() < 1e-2) {
            return Err(format!(
                "`aim` must be a rotation, a quaternion of length 1 (got {})",
                self.aim
            ));
        }
        if !self.linger.is_none_or(|l| (0.0..=600.0).contains(&l)) {
            return Err("`linger` must be 0 to 600 s".to_string());
        }
        let debris = self.debris.map_or(0, |d| d.count);
        if debris > MAX_DEBRIS {
            return Err(format!("`debris.count` must be at most {MAX_DEBRIS}"));
        }
        if self.sources.is_empty() || self.sources.len() + debris as usize > MAX_FIRE_SOURCES {
            return Err(format!(
                "`sources` must have at least one, and with `debris` at most {MAX_FIRE_SOURCES}"
            ));
        }
        for s in &self.sources {
            let finite = all(&s.at) && all(&s.to.unwrap_or_default()) && all(&s.velocity);
            let positive = s.radius > 0.0 && s.flat > 0.0 && all(&[s.radius, s.flat]);
            let amounts = [
                s.fuel,
                s.temperature,
                s.smoke,
                s.blast,
                s.start,
                s.every,
                s.duration.unwrap_or_default(),
            ];
            if !(finite && positive && all(&amounts) && amounts.iter().all(|v| *v >= 0.0)) {
                return Err(format!(
                    "a source's numbers must be finite, its `radius` and `flat` over 0 and its \
                     amounts and times not negative (got {s:?})"
                ));
            }
            if !(0.0..=1.0).contains(&s.uneven) || s.count == 0 {
                return Err("a source's `uneven` must be 0 to 1 and its `count` over 0".to_string());
            }
        }
        if let Some(d) = self.debris {
            if !(all(&d.speed) && d.radius > 0.0 && d.life > 0.0 && d.life <= 20.0) {
                return Err("`debris` must have a `radius` and a `life` up to 20 s".to_string());
            }
        }
        if let Some(s) = self.sparks {
            let good = [s.speed, s.life, s.size]
                .iter()
                .all(|v| v.is_finite() && *v > 0.0);
            if !(good && (1..=MAX_SPARKS).contains(&s.count)) {
                return Err(format!(
                    "`sparks` must be 1 to {MAX_SPARKS}, with a `speed`, a `life` and a `size`"
                ));
            }
        }
        if let Some(l) = self.light {
            if !(all(&l.at) && l.range.is_finite() && l.range > 0.0 && l.gain >= 0.0) {
                return Err("`light` must have a place, a `range` over 0 and a `gain`".to_string());
            }
        }
        if !(1..=16).contains(&self.substeps) || !(2..=100).contains(&self.iterations) {
            return Err("`substeps` must be 1 to 16 and `iterations` 2 to 100".to_string());
        }
        for (name, v, most) in [
            ("sharpness", self.sharpness, 1.0),
            ("detail", self.detail, 1.0),
            ("gusts", self.gusts, 1.0),
            ("rate", self.rate, 4.0),
            ("brightness", self.brightness, 1000.0),
            ("start", self.start, f32::MAX),
        ] {
            if !(0.0..=most).contains(&v) {
                return Err(format!("`{name}` must be 0 to {most} (got {v})"));
            }
        }
        if !self.wind.iter().all(|w| w.abs() <= 50.0) {
            return Err("`wind` must be at most 50 m/s".to_string());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(more: &str) -> Result<Combustion, String> {
        serde_json::from_str(&format!(r#"{{"sources": [{{"radius": 0.2}}]{more}}}"#))
            .map_err(|e| e.to_string())
    }

    #[test]
    fn its_checked_as_it_loads_and_says_whats_wrong() {
        let it = load("").unwrap();
        assert_eq!(it.grid(), [32, 64, 32]);
        let back = serde_json::from_str(&serde_json::to_string(&it).unwrap()).unwrap();
        assert_eq!(it, back);
        for (more, said) in [
            (r#", "fuel": "lava""#, "`fuel`"),
            (r#", "with": {"sootiness": 1}"#, "`with.sootiness`"),
            (r#", "with": {"soot": -1}"#, "`with.soot`"),
            (r#", "cells": 8"#, "`cells`"),
            (r#", "size": [1, 0, 1]"#, "`size`"),
            (r#", "substeps": 0"#, "`substeps`"),
            (r#", "sharpness": 2"#, "`sharpness`"),
            (
                r#", "debris": {"count": 90, "speed": [1, 2], "radius": 1, "life": 1}"#,
                "`debris",
            ),
            (r#", "anchor": [0, 2, 0]"#, "`anchor`"),
            (r#", "aim": [0, 0, 0, 0]"#, "`aim`"),
            (r#", "linger": -1"#, "`linger`"),
            (
                r#", "sparks": {"count": 0, "speed": 1, "life": 1, "size": 1}"#,
                "`sparks`",
            ),
            (r#", "flames": 1"#, "flames"),
        ] {
            let error = load(more).unwrap_err();
            assert!(error.contains(said), "{more}: {error}");
        }
        assert!(Combustion {
            sources: vec![],
            ..it
        }
        .validate()
        .is_err());
    }

    #[test]
    fn its_fuel_is_the_named_one_but_for_what_differs() {
        for name in FUELS {
            assert!(Fuel::named(name).is_some(), "{name}");
        }
        let it = load(r#", "fuel": "petrol", "with": {"burn": 3}"#).unwrap();
        let petrol = Fuel::named("petrol").unwrap();
        assert_eq!(
            it.burns().unwrap(),
            Fuel {
                burn: 3.0,
                ..petrol
            }
        );
    }

    #[test]
    fn a_source_comes_in_when_its_due() {
        let shots = FireSource {
            start: 1.0,
            duration: Some(0.0),
            every: 0.5,
            count: 3,
            ..FireSource::default()
        };
        // Once each, whatever the step.
        for steps in [60, 240, 777] {
            let dt = 1.0 / steps as f32;
            let fired = (0..steps * 4)
                .filter(|i| shots.active(*i as f32 * dt, dt))
                .count();
            assert_eq!(fired, 3, "{steps}");
        }
        let lasting = FireSource::default();
        assert!(lasting.active(0.0, 0.1) && lasting.active(1e4, 0.1));
        let brief = FireSource {
            duration: Some(0.2),
            ..lasting
        };
        assert!(brief.active(0.1, 0.01) && !brief.active(0.25, 0.01));
    }
}
