//! Lighting the fire, M3's second step. The fire pit carries a [`Fire`];
//! once every log is gathered (`Gatherer::all_gathered`), looking at the
//! pit within the player's reach shows the `FirePrompt`, and a fresh press
//! of E lights it. Before that, looking at the pit says to gather firewood
//! first, and each log picked up appears in the pit (an [`EmberLog`]).
//!
//! The fire's parts are ordinary scene entities, each marked by what it
//! is, and `fire_system` drives them every tick from the `Fire`:
//!
//! - [`FireLight`]: a point `Light` whose intensity and color flicker.
//! - [`EmberLog`]: the gathered logs, stacked in the pit, which char
//!   (`Material.color`) and glow (`emissive`, with the same flicker) once lit.
//! - [`FireParticles`]: `ParticleEmitter`s (flames, sparks), authored
//!   `emitting = false` and switched on.
//! - [`FireCrackle`]: an `AudioSource` loop, authored `playing = false`
//!   and set playing.
//!
//! The flicker is layered value noise: three octaves, each a smooth curve
//! through random knots drawn from the sim's seeded RNG at 2.5, 5 and 9
//! knots a second, so the light wavers at a few hertz rather than jumping
//! every tick, and a given seed always flickers the same way. Its state is
//! part of the dumped `Fire`, so `inspect` shows it.
//!
//! The fire catches over `catch_time` seconds after it's lit: light and
//! embers ramp up from nothing, and the flames' emitter starts its run at
//! age 0 (ADR-0039). A fire authored `lit = true` with no `lit_tick` has
//! been burning since before the scene began, at full strength.

use engine_audio::AudioSource;
use engine_core::scheduler::{SystemArgs, SystemError};
use engine_render::{Light, Material, MeshRef, ParticleEmitter, Text};
use rand::Rng;
use serde::{Deserialize, Serialize};

use crate::firewood::{looked_at, player, use_pressed};

/// Knots per second and amplitude of each flicker octave. The amplitudes
/// sum to 1, so the flicker stays within `[-1, 1]`.
pub const OCTAVES: [(f32, f32); 3] = [(2.5, 0.55), (5.0, 0.3), (9.0, 0.15)];

/// The fire: whether it's lit, how it burns, and its flicker's state.
/// Sits on the fire pit, whose collider the view ray finds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "FireFields")]
pub struct Fire {
    /// Burning.
    pub lit: bool,
    /// The tick it was lit; `None` before, or for a fire authored lit.
    pub lit_tick: Option<u64>,
    /// The light's mean intensity once it has caught.
    pub intensity: f32,
    /// How far the light's intensity swings either side of its mean, as a
    /// fraction of it: `intensity * (1 ± flicker)`.
    pub flicker: f32,
    /// The light's color temperature at its dimmest and brightest, kelvin.
    /// The flicker moves between them, hotter when brighter.
    pub kelvin: [f32; 2],
    /// The ember logs' mean emissive radiance once caught (linear RGB).
    pub ember: [f32; 3],
    /// How far the embers' glow swings either side of its mean, as a
    /// fraction of it.
    pub ember_flicker: f32,
    /// The ember logs' `Material.color` once caught: the wood blackens as
    /// it burns, so the glow reads against char rather than pale wood. It
    /// goes there from white over `catch_time`.
    pub charred: [f32; 3],
    /// Seconds from lighting to full strength.
    pub catch_time: f32,
    /// A multiplier on the embers' glow, 1 by default. The day cycle
    /// dims it at dusk, where the full glow reads as hot plastic (P35).
    pub glow: f32,
    /// Whether E was held last tick: lighting needs a fresh press.
    pub use_held: bool,
    /// The flicker's state: `None` until the fire first burns.
    pub noise: Option<FlickerNoise>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FireFields {
    #[serde(default)]
    lit: bool,
    #[serde(default)]
    lit_tick: Option<u64>,
    intensity: f32,
    flicker: f32,
    kelvin: [f32; 2],
    ember: [f32; 3],
    ember_flicker: f32,
    charred: [f32; 3],
    catch_time: f32,
    #[serde(default = "one")]
    glow: f32,
    #[serde(default)]
    use_held: bool,
    #[serde(default)]
    noise: Option<FlickerNoise>,
}

fn one() -> f32 {
    1.0
}

impl TryFrom<FireFields> for Fire {
    type Error = String;

    fn try_from(f: FireFields) -> Result<Self, String> {
        let finite_non_negative = |v: f32| v.is_finite() && v >= 0.0;
        if !finite_non_negative(f.intensity) {
            return Err(format!(
                "Fire intensity must be finite and non-negative (got {})",
                f.intensity
            ));
        }
        for (name, depth) in [("flicker", f.flicker), ("ember_flicker", f.ember_flicker)] {
            if !(0.0..=1.0).contains(&depth) {
                return Err(format!("Fire {name} must be within 0..1 (got {depth})"));
            }
        }
        if !f.kelvin.iter().all(|k| (1000.0..=6600.0).contains(k)) || f.kelvin[0] > f.kelvin[1] {
            return Err(format!(
                "Fire kelvin must be [dimmest, brightest] within 1000..6600 K (got {:?})",
                f.kelvin
            ));
        }
        if !f.ember.iter().copied().all(finite_non_negative) {
            return Err(format!(
                "Fire ember must be finite and non-negative (got {:?})",
                f.ember
            ));
        }
        if !f.charred.iter().all(|c| (0.0..=1.0).contains(c)) {
            return Err(format!(
                "Fire charred must be a color within 0..1 (got {:?})",
                f.charred
            ));
        }
        if !(f.catch_time.is_finite() && f.catch_time > 0.0) {
            return Err(format!(
                "Fire catch_time must be positive seconds (got {})",
                f.catch_time
            ));
        }
        if !finite_non_negative(f.glow) {
            return Err(format!(
                "Fire glow must be finite and non-negative (got {})",
                f.glow
            ));
        }
        Ok(Self {
            lit: f.lit,
            lit_tick: f.lit_tick,
            intensity: f.intensity,
            flicker: f.flicker,
            kelvin: f.kelvin,
            ember: f.ember,
            ember_flicker: f.ember_flicker,
            charred: f.charred,
            catch_time: f.catch_time,
            glow: f.glow,
            use_held: f.use_held,
            noise: f.noise,
        })
    }
}

impl engine_cli::registry::Named for Fire {
    const NAME: &'static str = "Fire";
}

/// Layered 1D value noise, stepped once a tick. Each octave runs a smooth
/// (smoothstep) curve from knot `knots[i][0]` to `knots[i][1]`, `phase[i]`
/// of the way along; passing a knot draws the next one, evenly in
/// `[-1, 1]`, from the sim's RNG.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlickerNoise {
    pub phase: [f32; 3],
    pub knots: [[f32; 2]; 3],
    /// The current flicker, in `[-1, 1]`.
    pub value: f32,
}

impl FlickerNoise {
    /// Fresh noise: every octave between two random knots, at a random
    /// phase, so the octaves don't start in step.
    pub fn new(rng: &mut impl Rng) -> Self {
        let mut noise = Self {
            phase: [0.0; 3],
            knots: [[0.0; 2]; 3],
            value: 0.0,
        };
        for i in 0..OCTAVES.len() {
            noise.knots[i] = [rng.gen_range(-1.0..=1.0), rng.gen_range(-1.0..=1.0)];
            noise.phase[i] = rng.gen_range(0.0..1.0);
        }
        noise.value = noise.sample();
        noise
    }

    /// Moves `dt` seconds along, drawing knots as they're passed.
    pub fn step(&mut self, dt: f32, rng: &mut impl Rng) {
        for (i, &(rate, _)) in OCTAVES.iter().enumerate() {
            self.phase[i] += rate * dt;
            while self.phase[i] >= 1.0 {
                self.phase[i] -= 1.0;
                self.knots[i] = [self.knots[i][1], rng.gen_range(-1.0..=1.0)];
            }
        }
        self.value = self.sample();
    }

    fn sample(&self) -> f32 {
        OCTAVES
            .iter()
            .enumerate()
            .map(|(i, &(_, amplitude))| {
                let p = self.phase[i];
                let s = p * p * (3.0 - 2.0 * p);
                let [a, b] = self.knots[i];
                amplitude * (a + (b - a) * s)
            })
            .sum::<f32>()
            .clamp(-1.0, 1.0)
    }
}

/// Marks the fire's point `Light`. `fire_system` writes its intensity and
/// color every tick (zero while unlit).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FireLight {}

impl engine_cli::registry::Named for FireLight {
    const NAME: &'static str = "FireLight";
}

/// Marks a `ParticleEmitter` that emits while the fire burns.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FireParticles {}

impl engine_cli::registry::Named for FireParticles {
    const NAME: &'static str = "FireParticles";
}

/// Marks an `AudioSource` that plays while the fire burns.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FireCrackle {}

impl engine_cli::registry::Named for FireCrackle {
    const NAME: &'static str = "FireCrackle";
}

/// A log in the pit. It shows (gets its `MeshRef`) once `slot` logs have
/// been gathered before it, so the pit fills as the player gathers, and
/// its `Material.emissive` glows once the fire is lit. The engine has no
/// visibility switch, so the mesh waits here until then (P33).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EmberLog {
    /// 0 for the first log gathered, 1 for the second, ...
    pub slot: u32,
    pub mesh: MeshRef,
}

impl engine_cli::registry::Named for EmberLog {
    const NAME: &'static str = "EmberLog";
}

/// Marks the `Text` that says what E does at the fire pit. Its content is
/// emptied when the pit isn't in view, and it's centred on `centre` (a
/// pixel x) by the default font's 0.5 em advance (P30).
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FirePrompt {
    pub centre: f32,
}

impl engine_cli::registry::Named for FirePrompt {
    const NAME: &'static str = "FirePrompt";
}

/// The prompt at the pit once the wood is gathered.
pub const LIGHT_PROMPT: &str = "[E] Light the fire";
/// The prompt at the pit before then.
pub const GATHER_PROMPT: &str = "Gather firewood first";

/// Linear RGB of a blackbody at `kelvin` (1000–6600 K), red normalized to
/// 1: Tanner Helland's fit to the Planckian locus in sRGB, decoded to
/// linear.
pub fn kelvin_to_linear(kelvin: f32) -> [f32; 3] {
    let t = kelvin / 100.0;
    let g = (99.470_8 * t.ln() - 161.119_57) / 255.0;
    let b = if t <= 19.0 {
        0.0
    } else {
        (138.517_73 * (t - 10.0).ln() - 305.044_8) / 255.0
    };
    let linear = |c: f32| {
        let c = c.clamp(0.0, 1.0);
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    [1.0, linear(g), linear(b)]
}

impl Fire {
    /// How far it has caught, `0..=1`: 0 unlit, then a smoothstep ramp
    /// over `catch_time` from `lit_tick`.
    pub fn strength(&self, tick: u64, dt: f32) -> f32 {
        if !self.lit {
            return 0.0;
        }
        let Some(lit) = self.lit_tick else {
            return 1.0;
        };
        let x = (tick.saturating_sub(lit) as f32 * dt / self.catch_time).clamp(0.0, 1.0);
        x * x * (3.0 - 2.0 * x)
    }

    fn flicker_value(&self) -> f32 {
        self.noise.map_or(0.0, |n| n.value)
    }

    /// The light's intensity now.
    pub fn light_intensity(&self, tick: u64, dt: f32) -> f32 {
        self.intensity * self.strength(tick, dt) * (1.0 + self.flicker * self.flicker_value())
    }

    /// The light's color now: hotter (toward `kelvin[1]`) as it flares.
    pub fn light_color(&self) -> [f32; 3] {
        let t = (self.flicker_value() + 1.0) * 0.5;
        kelvin_to_linear(self.kelvin[0] + (self.kelvin[1] - self.kelvin[0]) * t)
    }

    /// The ember logs' emissive radiance now.
    pub fn ember_emissive(&self, tick: u64, dt: f32) -> [f32; 3] {
        let k =
            self.glow * self.strength(tick, dt) * (1.0 + self.ember_flicker * self.flicker_value());
        self.ember.map(|c| c * k)
    }

    /// The ember logs' color now: white (the scan's own) unlit, darkening
    /// to `charred` as the fire catches.
    pub fn ember_color(&self, tick: u64, dt: f32) -> [f32; 3] {
        let s = self.strength(tick, dt);
        self.charred.map(|c| (1.0 - s) + c * s)
    }
}

/// Lights the fire on a fresh E at the pit once the wood is gathered, then
/// flickers it, and drives every part from the `Fire`. Must run after
/// "firewood" (whose count it reads this tick) and before "particles" and
/// "audio", which act on the switches it sets the same tick.
pub fn fire_system(args: &mut SystemArgs) -> Result<(), SystemError> {
    let mut fires: Vec<(hecs::Entity, Fire)> = args
        .world
        .query::<&Fire>()
        .iter()
        .map(|(e, f)| (e, f.clone()))
        .collect();
    fires.sort_by_key(|(e, _)| e.to_bits());
    let Some((pit, mut fire)) = fires.into_iter().next() else {
        return Ok(());
    };

    let gatherer = player(args.world);
    let gathered = gatherer.map_or(0, |(_, g)| g.gathered);
    let ready = gatherer.is_some_and(|(_, g)| g.all_gathered());
    let in_view = gatherer.is_some_and(|(player, g)| {
        looked_at(args.world, args.resources, player, g.reach) == Some(pit)
    });

    let pressed = use_pressed(args.resources);
    let fresh = pressed && !fire.use_held;
    fire.use_held = pressed;
    if !fire.lit && ready && in_view && fresh {
        fire.lit = true;
        fire.lit_tick = Some(args.tick);
    }
    if fire.lit {
        match &mut fire.noise {
            Some(noise) => noise.step(args.dt, args.rng),
            None => fire.noise = Some(FlickerNoise::new(args.rng)),
        }
    }

    let prompt = match (in_view, fire.lit, ready) {
        (false, ..) | (true, true, _) => "",
        (true, false, true) => LIGHT_PROMPT,
        (true, false, false) => GATHER_PROMPT,
    };
    for (_, (p, text)) in args.world.query::<(&FirePrompt, &mut Text)>().iter() {
        if text.content != prompt {
            text.content = prompt.to_owned();
            text.x = p.centre - prompt.len() as f32 * 0.25 * text.size;
        }
    }

    let (tick, dt) = (args.tick, args.dt);
    for (_, (_, light)) in args.world.query::<(&FireLight, &mut Light)>().iter() {
        light.intensity = fire.light_intensity(tick, dt);
        light.color = fire.light_color();
    }
    for (_, (_, emitter)) in args
        .world
        .query::<(&FireParticles, &mut ParticleEmitter)>()
        .iter()
    {
        emitter.emitting = fire.lit;
    }
    for (_, (_, source)) in args
        .world
        .query::<(&FireCrackle, &mut AudioSource)>()
        .iter()
    {
        source.playing = fire.lit;
    }

    // Every gathered log is in the pit; all of them once it's lit.
    let shown = if fire.lit { u32::MAX } else { gathered };
    let emissive = fire.ember_emissive(tick, dt);
    let color = fire.ember_color(tick, dt);
    let mut appearing = Vec::new();
    for (entity, (log, material, mesh)) in args
        .world
        .query::<(&EmberLog, &mut Material, Option<&MeshRef>)>()
        .iter()
    {
        material.emissive = emissive;
        material.color = color;
        if log.slot < shown && mesh.is_none() {
            appearing.push((entity, log.mesh.clone()));
        }
    }
    for (entity, mesh) in appearing {
        args.world
            .insert_one(entity, mesh)
            .map_err(|e| SystemError::new("FIRE_EMBER_LOG", e.to_string()))?;
    }

    if let Ok(mut f) = args.world.get::<&mut Fire>(pit) {
        *f = fire;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kelvin_runs_from_deep_orange_toward_white() {
        let [r, g, b] = kelvin_to_linear(1900.0);
        assert_eq!((r, b), (1.0, 0.0));
        assert!((0.2..0.25).contains(&g), "{g}");
        let [_, g2, b2] = kelvin_to_linear(2200.0);
        assert!(g2 > g && b2 > 0.0 && b2 < 0.05, "{g2} {b2}");
        let [_, g3, b3] = kelvin_to_linear(6500.0);
        assert!(g3 > 0.9 && b3 > 0.9, "{g3} {b3}");
    }

    #[test]
    fn octave_amplitudes_sum_to_one() {
        let sum: f32 = OCTAVES.iter().map(|&(_, a)| a).sum();
        assert!((sum - 1.0).abs() < 1e-6);
    }
}
