//! Beams (ADR-0127): a strip of light between two points, a shot's tracer, a
//! laser or an arc. The game says where; the `beams` system ends the brief
//! ones.

use engine_core::scheduler::SystemArgs;
use engine_core::{RibbonBlend, SystemError};
use glam::Vec3;
use serde::{Deserialize, Serialize};

/// A straight strip from `start` to `end`, its broad side to whoever looks.
/// Both are in the world, and it needs no `Transform`. Write them each tick
/// for one that lasts, or give it a `duration` for one that's fired.
///
/// Drawn as a `Ribbon` is: with what's see-through, hidden by what's in
/// front, and brightest along its middle. It's never thinner than two
/// pixels, so a far one doesn't break up.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "BeamFields")]
pub struct Beam {
    /// In the world, metres.
    pub start: [f32; 3],
    pub end: [f32; 3],
    /// Metres across.
    pub width: f32,
    /// Linear radiance: over 1 glows.
    pub color: [f32; 3],
    /// 0 to 1.
    pub opacity: f32,
    /// Whether it adds to what's behind it or covers it.
    pub blend: RibbonBlend,
    /// Seconds it lasts; without one, until the game ends it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<f32>,
    /// The share of its `duration`, at the end, it fades away over.
    pub fade: f32,
    /// Seconds since it was fired: the `beams` system's.
    pub age: f32,
    /// The `beams` system despawns the entity once its `duration` is over.
    pub despawn: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BeamFields {
    start: [f32; 3],
    end: [f32; 3],
    #[serde(default = "default_width")]
    width: f32,
    #[serde(default = "white")]
    color: [f32; 3],
    #[serde(default = "one")]
    opacity: f32,
    #[serde(default = "additive")]
    blend: RibbonBlend,
    #[serde(default)]
    duration: Option<f32>,
    #[serde(default = "one")]
    fade: f32,
    #[serde(default)]
    age: f32,
    #[serde(default)]
    despawn: bool,
}

fn default_width() -> f32 {
    0.02
}

fn white() -> [f32; 3] {
    [1.0; 3]
}

fn one() -> f32 {
    1.0
}

fn additive() -> RibbonBlend {
    RibbonBlend::Additive
}

impl TryFrom<BeamFields> for Beam {
    type Error = String;

    fn try_from(f: BeamFields) -> Result<Self, String> {
        let beam = Beam {
            start: f.start,
            end: f.end,
            width: f.width,
            color: f.color,
            opacity: f.opacity,
            blend: f.blend,
            duration: f.duration,
            fade: f.fade,
            age: f.age,
            despawn: f.despawn,
        };
        beam.validate()?;
        Ok(beam)
    }
}

impl Beam {
    /// One that stays until it's despawned, its other fields at their
    /// defaults.
    pub fn new(start: Vec3, end: Vec3) -> Self {
        Self {
            start: start.to_array(),
            end: end.to_array(),
            width: default_width(),
            color: white(),
            opacity: one(),
            blend: additive(),
            duration: None,
            fade: one(),
            age: 0.0,
            despawn: false,
        }
    }

    /// One that fades away over `duration` seconds and takes its entity with
    /// it.
    pub fn tracer(start: Vec3, end: Vec3, duration: f32) -> Self {
        Self {
            duration: Some(duration),
            despawn: true,
            ..Self::new(start, end)
        }
    }

    /// Fires it again between these.
    pub fn fire(&mut self, start: Vec3, end: Vec3) {
        self.start = start.to_array();
        self.end = end.to_array();
        self.age = 0.0;
    }

    /// Whether its `duration` is over. One without isn't ever.
    pub fn is_over(&self) -> bool {
        self.duration.is_some_and(|d| self.age >= d)
    }

    /// `opacity`, faded as its `age` has it.
    pub fn shown(&self) -> f32 {
        let Some(duration) = self.duration else {
            return self.opacity;
        };
        let left = duration - self.age;
        let fading = self.fade * duration;
        match (left > 0.0, left < fading) {
            (false, _) => 0.0,
            (true, true) => self.opacity * left / fading,
            (true, false) => self.opacity,
        }
    }

    /// Whether it can be drawn. The error is a sentence naming the field.
    pub fn validate(&self) -> Result<(), String> {
        for (name, v, least) in [
            ("start", self.start, f32::MIN),
            ("end", self.end, f32::MIN),
            ("color", self.color, 0.0),
        ] {
            if !v.iter().all(|c| c.is_finite() && *c >= least) {
                let what = match name {
                    "color" => "finite and not negative",
                    _ => "finite",
                };
                return Err(format!(
                    "Beam {name} must be three numbers, {what} (got {v:?})"
                ));
            }
        }
        for (name, v, lo, hi) in [
            ("width", self.width, 0.0, 1000.0),
            ("opacity", self.opacity, 0.0, 1.0),
            ("fade", self.fade, 0.0, 1.0),
            ("age", self.age, 0.0, f32::MAX),
            ("duration", self.duration.unwrap_or(1.0), 0.001, 3600.0),
        ] {
            if !(v.is_finite() && (lo..=hi).contains(&v)) {
                let hi = match hi == f32::MAX {
                    true => "up".to_string(),
                    false => format!("to {hi}"),
                };
                return Err(format!(
                    "Beam {name} must be a number from {lo} {hi} (got {v})"
                ));
            }
        }
        Ok(())
    }
}

/// The `beams` system: ages each [`Beam`] with a `duration`, and despawns
/// those with `despawn` that are over. Before what fires them, so each is
/// drawn whole in the tick it's fired.
pub fn beams_step(args: &mut SystemArgs) -> Result<(), SystemError> {
    let mut over = Vec::new();
    for (entity, beam) in args.world.query_mut::<&mut Beam>() {
        let Some(duration) = beam.duration else {
            continue;
        };
        beam.age = (beam.age + args.dt).min(duration);
        if beam.despawn && beam.is_over() {
            over.push(entity);
        }
    }
    for entity in over {
        let _ = args.world.despawn(entity);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::sim::Sim;

    #[test]
    fn a_tracer_fades_and_goes_and_a_lasting_one_stays() {
        let mut sim = Sim::new(1, 0.1);
        sim.scheduler_mut().add_system("beams", beams_step);
        let tracer = sim.world.spawn((Beam::tracer(Vec3::ZERO, Vec3::X, 0.45),));
        let laser = sim.world.spawn((Beam::new(Vec3::ZERO, Vec3::X),));
        let shown = |sim: &Sim, e| sim.world.get::<&Beam>(e).unwrap().shown();
        let mut before = shown(&sim, tracer);
        assert_eq!(before, 1.0);
        for _ in 0..4 {
            sim.step().unwrap();
            let now = shown(&sim, tracer);
            assert!(now < before && now > 0.0, "{now}");
            before = now;
        }
        sim.step().unwrap();
        assert!(!sim.world.contains(tracer));
        assert_eq!(
            *sim.world.get::<&Beam>(laser).unwrap(),
            Beam::new(Vec3::ZERO, Vec3::X)
        );
    }

    #[test]
    fn one_kept_rests_unseen_until_its_fired_again() {
        let mut sim = Sim::new(1, 0.1);
        sim.scheduler_mut().add_system("beams", beams_step);
        let e = sim.world.spawn((Beam {
            despawn: false,
            fade: 0.5,
            ..Beam::tracer(Vec3::ZERO, Vec3::X, 0.4)
        },));
        sim.step().unwrap();
        assert_eq!(
            sim.world.get::<&Beam>(e).unwrap().shown(),
            1.0,
            "not fading yet"
        );
        for _ in 0..9 {
            sim.step().unwrap();
        }
        let mut beam = sim.world.get::<&mut Beam>(e).unwrap();
        assert!(beam.is_over() && beam.shown() == 0.0 && beam.age == 0.4);
        beam.fire(Vec3::Y, Vec3::Z);
        assert!(beam.shown() == 1.0 && beam.start == [0.0, 1.0, 0.0]);
    }

    #[test]
    fn a_bad_one_is_refused_by_name() {
        let good = serde_json::json!({ "start": [0, 0, 0], "end": [1, 2, 3] });
        let beam: Beam = serde_json::from_value(good.clone()).unwrap();
        assert_eq!(beam, Beam::new(Vec3::ZERO, Vec3::new(1.0, 2.0, 3.0)));
        let back: Beam = serde_json::from_value(serde_json::to_value(&beam).unwrap()).unwrap();
        assert_eq!(back, beam);
        for (field, bad) in [
            ("width", serde_json::json!(-1.0)),
            ("color", serde_json::json!([1, -1, 0])),
            ("opacity", serde_json::json!(1.5)),
            ("duration", serde_json::json!(0.0)),
            ("fade", serde_json::json!(2.0)),
            ("colour", serde_json::json!([1, 1, 1])),
        ] {
            let mut fields = good.clone();
            fields[field] = bad;
            let error = serde_json::from_value::<Beam>(fields)
                .unwrap_err()
                .to_string();
            assert!(error.contains(field), "{field}: {error}");
        }
        assert!(serde_json::from_value::<Beam>(serde_json::json!({ "start": [0, 0, 0] })).is_err());
    }
}
