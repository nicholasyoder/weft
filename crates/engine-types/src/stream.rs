//! Running water (ADR-0113): a [`Stream`]'s path as the sheet of water that
//! runs along it, level, sloped or falling, which `engine-physics` floats
//! things down and `engine-render`'s stream.wgsl draws.

use glam::{Vec2, Vec3};
use serde::{Deserialize, Serialize};

use crate::water::WATER_GRAVITY;

/// At most this many points in a [`Stream::path`].
pub const MAX_STREAM_POINTS: usize = 1024;

/// Metres along a stream between two of its stations, at most.
const STEP: f32 = 0.35;

/// The thinnest a sheet of it gets as it speeds up, metres.
const THINNEST: f32 = 0.03;

/// How quickly its bed holds it to its `speed`, 1/m, and how quickly air
/// does where it falls free of one.
const BED_DRAG: f32 = 1.2;
const AIR_DRAG: f32 = 0.02;

/// Water that runs along a path: a brook, a river, rapids, a waterfall.
/// Steep parts are falls. Bodies with a `Buoyancy` are carried down it, and
/// where it ends in a `FluidVolume` it goes on as a current there.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "StreamFields")]
pub struct Stream {
    pub fluid: String,
    /// `[x, y, z, width]` of its surface's middle, downstream, metres from
    /// its `Transform`: a smooth curve goes through them.
    pub path: Vec<[f32; 4]>,
    /// Metres a second where it's level. It's faster downhill, and a fall
    /// gains what anything falling does.
    pub speed: f32,
    /// Metres deep in the middle where it runs at `speed`.
    pub depth: f32,
    /// How rough its surface is, 0 to 1. Only drawn.
    pub chop: f32,
    /// How readily it whitens where it's fast and steep, 0 to 1.
    pub foam: f32,
    /// How much of the light a metre of it scatters, 0 clear.
    pub turbidity: f32,
    /// How much of what's on screen it reflects, 0 to 1.
    pub reflections: f32,
    /// Metres past its edges that what it runs by is wet.
    pub wet_shore: f32,
    /// How much slower someone walks in it up to the chest, 0 to 1.
    pub wading: f32,
    /// Whether what falls or wades into it throws drops.
    pub splashes: bool,
    pub visible: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StreamFields {
    #[serde(default = "water")]
    fluid: String,
    path: Vec<[f32; 4]>,
    #[serde(default = "default_speed")]
    speed: f32,
    #[serde(default = "default_depth")]
    depth: f32,
    #[serde(default = "half")]
    chop: f32,
    #[serde(default = "default_foam")]
    foam: f32,
    #[serde(default = "default_turbidity")]
    turbidity: f32,
    #[serde(default = "one")]
    reflections: f32,
    #[serde(default = "default_wet_shore")]
    wet_shore: f32,
    #[serde(default = "default_wading")]
    wading: f32,
    #[serde(default = "yes")]
    splashes: bool,
    #[serde(default = "yes")]
    visible: bool,
}

fn water() -> String {
    "water".to_string()
}
fn default_speed() -> f32 {
    1.2
}
fn default_depth() -> f32 {
    0.4
}
fn half() -> f32 {
    0.5
}
fn default_foam() -> f32 {
    0.7
}
fn default_turbidity() -> f32 {
    0.12
}
fn one() -> f32 {
    1.0
}
fn default_wet_shore() -> f32 {
    0.35
}
fn default_wading() -> f32 {
    0.55
}
fn yes() -> bool {
    true
}

impl TryFrom<StreamFields> for Stream {
    type Error = String;

    fn try_from(f: StreamFields) -> Result<Self, String> {
        let stream = Stream {
            fluid: f.fluid,
            path: f.path,
            speed: f.speed,
            depth: f.depth,
            chop: f.chop,
            foam: f.foam,
            turbidity: f.turbidity,
            reflections: f.reflections,
            wet_shore: f.wet_shore,
            wading: f.wading,
            splashes: f.splashes,
            visible: f.visible,
        };
        stream.validate()?;
        Ok(stream)
    }
}

impl Stream {
    /// One of `fluid` along `path` with everything else at its default.
    pub fn new(fluid: impl Into<String>, path: Vec<[f32; 4]>) -> Self {
        Self {
            fluid: fluid.into(),
            path,
            speed: default_speed(),
            depth: default_depth(),
            chop: 0.5,
            foam: default_foam(),
            turbidity: default_turbidity(),
            reflections: 1.0,
            wet_shore: default_wet_shore(),
            wading: default_wading(),
            splashes: true,
            visible: true,
        }
    }

    /// Whether it can be drawn and run. The error is a sentence naming the
    /// field.
    pub fn validate(&self) -> Result<(), String> {
        if !(2..=MAX_STREAM_POINTS).contains(&self.path.len()) {
            return Err(format!(
                "Stream path must have from 2 to {MAX_STREAM_POINTS} points (got {})",
                self.path.len()
            ));
        }
        for (i, p) in self.path.iter().enumerate() {
            if !(p.iter().all(|v| v.is_finite()) && (0.05..=1000.0).contains(&p[3])) {
                return Err(format!(
                    "Stream path[{i}] must be a finite [x, y, z, width], the width from 0.05 to \
                     1000 (got {p:?})"
                ));
            }
            if let Some(next) = self.path.get(i + 1) {
                let way = Vec3::from_slice(&next[..3]) - Vec3::from_slice(&p[..3]);
                // Over every (x, z) there's one height of it.
                if Vec2::new(way.x, way.z).length() < 1e-3 {
                    return Err(format!(
                        "Stream path[{}] is straight over or under path[{i}]: a fall goes at \
                         least a little way out too (got {p:?} and {next:?})",
                        i + 1
                    ));
                }
            }
        }
        for (name, v, lo, hi) in [
            ("speed", self.speed, 0.01, 30.0),
            ("depth", self.depth, 0.01, 100.0),
            ("chop", self.chop, 0.0, 1.0),
            ("foam", self.foam, 0.0, 1.0),
            ("turbidity", self.turbidity, 0.0, 100.0),
            ("reflections", self.reflections, 0.0, 1.0),
            ("wet_shore", self.wet_shore, 0.0, 10.0),
            ("wading", self.wading, 0.0, 1.0),
        ] {
            if !(v.is_finite() && (lo..=hi).contains(&v)) {
                return Err(format!(
                    "Stream {name} must be a number from {lo} to {hi} (got {v})"
                ));
            }
        }
        Ok(())
    }

    /// Where it runs, its `Transform` at `origin`.
    pub fn course(&self, origin: Vec3) -> StreamCourse {
        let points: Vec<Vec3> = self
            .path
            .iter()
            .map(|p| origin + Vec3::from_slice(&p[..3]))
            .collect();
        // Past its ends it goes on as it was going.
        let last = points.len() - 1;
        let at = |i: isize| match i {
            i if i < 0 => points[0] * 2.0 - points[1],
            i if i as usize > last => points[last] * 2.0 - points[last - 1],
            i => points[i as usize],
        };
        let mut line: Vec<(Vec3, f32)> = Vec::new();
        for i in 0..last {
            let k = i as isize;
            let around = [at(k - 1), at(k), at(k + 1), at(k + 2)];
            let long = around[1].distance(around[2]);
            let cuts = (long / STEP).ceil().clamp(1.0, 256.0) as usize;
            for c in 0..cuts {
                let t = c as f32 / cuts as f32;
                let smooth = t * t * (3.0 - 2.0 * t);
                let width = self.path[i][3] + (self.path[i + 1][3] - self.path[i][3]) * smooth;
                line.push((through(around, t), width));
            }
        }
        line.push((points[last], self.path[last][3]));

        let mut stations: Vec<Station> = Vec::with_capacity(line.len());
        let (mut along, mut time, mut speed) = (0.0_f32, 0.0_f32, self.speed);
        for (i, &(position, width)) in line.iter().enumerate() {
            let before = line[i.saturating_sub(1)].0;
            let after = line[(i + 1).min(line.len() - 1)].0;
            let way = (after - before).normalize_or(Vec3::X);
            if i > 0 {
                let long = position.distance(before);
                let drop = before.y - position.y;
                let free = falling((drop / long.max(1e-6)).max(0.0));
                let drag = BED_DRAG + (AIR_DRAG - BED_DRAG) * free;
                let hold = (-drag * long).exp();
                let level = self.speed * self.speed;
                let gained = (speed * speed + 2.0 * WATER_GRAVITY * drop).max(0.0);
                let next = (level + (gained - level) * hold).max(level * 0.04).sqrt();
                time += long / (0.5 * (speed + next)).max(1e-3);
                along += long;
                speed = next;
            }
            let flat = Vec2::new(way.x, way.z).normalize_or(Vec2::X);
            let side = Vec3::new(-flat.y, 0.0, flat.x);
            stations.push(Station {
                position,
                width,
                way,
                side,
                normal: side.cross(way).normalize_or(Vec3::Y),
                speed,
                along,
                time,
                thickness: (self.depth * self.speed / speed)
                    .clamp(THINNEST.min(self.depth), self.depth * 1.5),
            });
        }
        let (mut low, mut high) = (Vec2::MAX, Vec2::MIN);
        for s in &stations {
            let p = Vec2::new(s.position.x, s.position.z);
            (low, high) = (low.min(p - s.width * 0.5), high.max(p + s.width * 0.5));
        }
        StreamCourse {
            stations,
            depth: self.depth,
            low,
            high,
        }
    }
}

/// How much of a fall a slope is whose sine is `drop`: 0 on a bed, 1 in the
/// air.
pub fn falling(drop: f32) -> f32 {
    let t = ((drop - 0.5) / 0.3).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// A centripetal Catmull-Rom curve from `p[1]` to `p[2]`: it never loops
/// or overshoots where a short step follows a long one, as at a ledge.
fn through(p: [Vec3; 4], t: f32) -> Vec3 {
    let knot = |a: Vec3, b: Vec3| a.distance(b).sqrt().max(1e-3);
    let t1 = knot(p[0], p[1]);
    let t2 = t1 + knot(p[1], p[2]);
    let t3 = t2 + knot(p[2], p[3]);
    let t = t1 + (t2 - t1) * t;
    let mix = |a: Vec3, b: Vec3, from: f32, to: f32| a + (b - a) * ((t - from) / (to - from));
    let (a, b, c) = (
        mix(p[0], p[1], 0.0, t1),
        mix(p[1], p[2], t1, t2),
        mix(p[2], p[3], t2, t3),
    );
    mix(mix(a, b, 0.0, t2), mix(b, c, t1, t3), t1, t2)
}

/// A place along a stream.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Station {
    /// The middle of its surface.
    pub position: Vec3,
    pub width: f32,
    /// The way it runs, down a fall too, unit length.
    pub way: Vec3,
    /// Level and across it, to the right looking downstream with +Y up.
    pub side: Vec3,
    /// Out of its surface.
    pub normal: Vec3,
    /// m/s in the middle.
    pub speed: f32,
    /// Metres from its start.
    pub along: f32,
    /// Seconds from its start, as the middle of it goes.
    pub time: f32,
    /// How thick the sheet is: as much runs by a fast part as a slow one.
    pub thickness: f32,
}

/// Where a [`Stream`] runs in the world.
#[derive(Debug, Clone, PartialEq)]
pub struct StreamCourse {
    pub stations: Vec<Station>,
    depth: f32,
    /// What it covers on the ground.
    low: Vec2,
    high: Vec2,
}

/// A point of a stream's surface.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StreamPoint {
    pub height: f32,
    pub normal: Vec3,
    /// m/s, down the slope.
    pub flow: Vec3,
    /// The height of its underside there.
    pub bottom: f32,
    /// From -1 at its left edge to 1 at its right.
    pub across: f32,
    /// Metres from its start.
    pub along: f32,
}

/// How much slower it runs toward its edges, where the banks hold it: 1 in
/// the middle.
pub fn across_speed(across: f32) -> f32 {
    1.0 - 0.6 * across * across
}

impl StreamCourse {
    /// Its surface over or under `(x, z)`; `None` off it.
    pub fn at(&self, x: f32, z: f32) -> Option<StreamPoint> {
        let p = Vec2::new(x, z);
        if p.cmplt(self.low).any() || p.cmpgt(self.high).any() {
            return None;
        }
        let flat = |v: Vec3| Vec2::new(v.x, v.z);
        // `(how far off as a share of its half width, segment, t)`, and
        // whether that's past an end, where there's none of it.
        let mut best: Option<(f32, usize, f32)> = None;
        let mut past = false;
        for (i, pair) in self.stations.windows(2).enumerate() {
            let (a, b) = (flat(pair[0].position), flat(pair[1].position));
            let way = b - a;
            let t = (p - a).dot(way) / way.length_squared().max(1e-12);
            let beyond = (t < 0.0 && i == 0) || (t > 1.0 && i + 2 == self.stations.len());
            let t = t.clamp(0.0, 1.0);
            let half = 0.5 * (pair[0].width + (pair[1].width - pair[0].width) * t);
            let off = (p - a - way * t).length() / half;
            if off <= 1.0 && best.is_none_or(|(o, ..)| off < o) {
                best = Some((off, i, t));
                past = beyond;
            }
        }
        let (off, i, t) = best.filter(|_| !past)?;
        let (a, b) = (&self.stations[i], &self.stations[i + 1]);
        let mix = |a: f32, b: f32| a + (b - a) * t;
        let way = a.way.lerp(b.way, t).normalize_or(a.way);
        let side = a.side.lerp(b.side, t).normalize_or(a.side);
        let normal = a.normal.lerp(b.normal, t).normalize_or(a.normal);
        let middle = a.position.lerp(b.position, t);
        let across = off * (p - flat(middle)).dot(flat(side)).signum();
        let height = middle.y;
        let free = falling(-way.y);
        let thick = mix(a.thickness, b.thickness);
        let deep = self.depth + (thick - self.depth) * free;
        // What it carries it keeps off its banks.
        let speed = mix(a.speed, b.speed);
        let inward = side * (-across * across.abs() * 0.2 * (1.0 - free));
        Some(StreamPoint {
            height,
            normal,
            flow: (way * across_speed(across) + inward) * speed,
            bottom: height - deep / normal.y.max(0.05),
            across,
            along: mix(a.along, b.along),
        })
    }

    /// What its end does to the water it runs or falls into.
    pub fn mouth(&self) -> Mouth {
        let end = self.stations.last().expect("at least two");
        let flat = Vec2::new(end.way.x, end.way.z);
        let free = falling(-end.way.y);
        // A fall goes down, comes up and spreads at a part of its speed.
        let speed = end.speed * (1.0 - 0.72 * free);
        Mouth {
            at: Vec2::new(end.position.x, end.position.z),
            height: end.position.y,
            way: flat.normalize_or(Vec2::X),
            speed: speed.min(3.0),
            width: end.width,
            plunge: ((end.speed * -end.way.y) / 8.0).clamp(0.0, 1.0),
        }
    }
}

/// Where a stream runs into a body of water, and the current it makes
/// there: a jet, widening and slowing as it goes. stream_flow in
/// water_waves.wgsl repeats [`Mouth::flow`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mouth {
    /// `[x, z]`.
    pub at: Vec2,
    pub height: f32,
    /// The way it goes on, along x and z.
    pub way: Vec2,
    /// m/s where it comes in.
    pub speed: f32,
    pub width: f32,
    /// How hard it falls in, 0 to 1: how white it churns.
    pub plunge: f32,
}

/// How many widths on a jet has slowed to 1/e.
const JET_REACH: f32 = 7.0;
/// How fast it widens, metres a metre.
const JET_SPREAD: f32 = 0.22;

impl Mouth {
    /// How fast it makes the water at `p`, on the ground plane, go, m/s.
    pub fn flow(&self, p: Vec2) -> Vec2 {
        let off = p - self.at;
        let along = off.dot(self.way);
        let side = Vec2::new(-self.way.y, self.way.x);
        let across = off.dot(side);
        let half = self.width * 0.5;
        let spread = half + JET_SPREAD * along.max(0.0);
        let q = across / spread;
        let t = ((along + half) / self.width).clamp(0.0, 1.0);
        let start = t * t * (3.0 - 2.0 * t);
        let strength = self.speed
            * start
            * (-q * q).exp()
            * (half / spread).sqrt()
            * (-along.max(0.0) / (JET_REACH * self.width)).exp();
        // Out to either side as it widens, and round a plunge every way.
        let out = self.way + side * (q * (JET_SPREAD + 0.5 * self.plunge)).clamp(-1.0, 1.0);
        out * strength
    }
}

/// The most a volume's surface may be from a stream's end, metres, for the
/// one to run into the other.
const MOUTH_REACH: f32 = 1.5;

/// At most this many streams run into one volume, the widest of them.
pub const MAX_MOUTHS: usize = 4;

/// The mouths of `courses` in a volume `size` metres across `center`: what
/// its currents are made by, and what the renderer draws churning.
pub fn mouths_in<'a>(
    courses: impl Iterator<Item = &'a StreamCourse>,
    center: Vec3,
    half: Vec2,
) -> Vec<Mouth> {
    let mut mouths: Vec<Mouth> = courses
        .map(StreamCourse::mouth)
        .filter(|m| {
            let off = (m.at - Vec2::new(center.x, center.z)).abs();
            off.cmple(half).all() && (m.height - center.y).abs() < MOUTH_REACH
        })
        .collect();
    if mouths.len() > MAX_MOUTHS {
        mouths.sort_by(|a, b| b.width.total_cmp(&a.width));
        mouths.truncate(MAX_MOUTHS);
    }
    mouths
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Level for 10 m, a fall of 5, and level again.
    fn ledge() -> Stream {
        Stream::new(
            "water",
            vec![
                [0.0, 6.0, 0.0, 3.0],
                [0.0, 5.95, 5.0, 3.0],
                [0.0, 5.9, 10.0, 3.0],
                [0.0, 5.4, 10.6, 3.0],
                [0.0, 3.5, 11.3, 3.0],
                [0.0, 0.9, 11.9, 3.0],
                [0.0, 0.8, 16.0, 4.0],
                [0.0, 0.7, 24.0, 4.0],
            ],
        )
    }

    #[test]
    fn it_goes_through_its_points_and_its_slope_is_its_heights() {
        let stream = ledge();
        let course = stream.course(Vec3::new(10.0, 1.0, 0.0));
        for p in &stream.path {
            let at = course.at(10.0 + p[0], p[2].clamp(0.01, 23.99)).unwrap();
            assert!((at.height - 1.0 - p[1]).abs() < 0.03, "{p:?} {at:?}");
        }
        assert!(course.at(10.0, -1.0).is_none());
        assert!(course.at(10.0, 24.5).is_none());
        assert!(course.at(11.6, 5.0).is_none());
        for z in [3.0, 8.0, 11.3, 14.0, 20.0] {
            let h = |d: f32| course.at(10.3, z + d).unwrap().height;
            let slope = (h(0.05) - h(-0.05)) / 0.1;
            let n = course.at(10.3, z).unwrap().normal;
            // The slope of the plane its normal is of.
            let want = -n.z / n.y;
            assert!(
                (slope.atan() - want.atan()).abs() < 0.06,
                "{z}: {slope} {want}"
            );
            assert!((n.length() - 1.0).abs() < 1e-5 && n.y > 0.0);
        }
    }

    #[test]
    fn it_speeds_up_falling_and_the_bed_slows_it_again() {
        let course = ledge().course(Vec3::ZERO);
        let speed = |z: f32| course.at(0.0, z).unwrap().flow.length();
        assert!((speed(5.0) - 1.2).abs() < 0.25, "{}", speed(5.0));
        let falls = speed(11.8);
        let free = (2.0_f32 * 9.81 * 4.6 + 1.44).sqrt();
        assert!((falls / free - 1.0).abs() < 0.25, "{falls} of {free}");
        assert!(speed(20.0) < 1.6, "{}", speed(20.0));
        // Down the fall, and slower by the banks.
        assert!(course.at(0.0, 11.5).unwrap().flow.y < -3.0);
        let edge = course.at(1.4, 5.0).unwrap().flow.length();
        assert!(edge < 0.6 * speed(5.0));
        // As much runs by everywhere.
        for s in &course.stations {
            assert!(s.thickness <= 0.6 && s.thickness >= THINNEST);
        }
        assert!(course.stations.windows(2).all(|w| w[1].time > w[0].time));
    }

    #[test]
    fn a_fall_is_thin_and_whats_behind_it_is_dry() {
        let course = ledge().course(Vec3::ZERO);
        let sheet = course.at(0.0, 11.5).unwrap();
        assert!(sheet.height - sheet.bottom < 1.2, "{sheet:?}");
        let level = course.at(0.0, 5.0).unwrap();
        assert!((level.height - level.bottom - 0.4).abs() < 0.02);
    }

    #[test]
    fn a_mouths_jet_spreads_and_dies_down() {
        let mouth = Mouth {
            at: Vec2::new(1.0, 2.0),
            height: 0.0,
            way: Vec2::Y,
            speed: 2.0,
            width: 3.0,
            plunge: 0.0,
        };
        let on = |d: f32| mouth.flow(Vec2::new(1.0, 2.0 + d));
        assert!((on(1.5).y - 2.0).abs() < 0.5, "{}", on(1.5));
        assert!(on(5.0).y < on(2.0).y && on(5.0).y > 0.4);
        assert!(on(60.0).length() < 0.05);
        assert!(on(-4.0).length() < 1e-6);
        assert!(mouth.flow(Vec2::new(9.0, 4.0)).length() < 0.01);
        assert!(mouth.flow(Vec2::new(3.0, 8.0)).x > 0.0);
    }

    #[test]
    fn what_cant_run_is_named() {
        let read =
            |v: serde_json::Value| serde_json::from_value::<Stream>(v).map_err(|e| e.to_string());
        let path = serde_json::json!([[0, 0, 0, 1], [0, 0, 1, 1]]);
        assert!(read(serde_json::json!({ "path": path })).is_ok());
        for (fields, named) in [
            (serde_json::json!({ "path": [[0, 0, 0, 1]] }), "path"),
            (
                serde_json::json!({ "path": [[0, 0, 0, 1], [0, 0, 1, 0]] }),
                "path[1]",
            ),
            (
                serde_json::json!({ "path": [[0, 5, 0, 1], [0, 0, 0, 1]] }),
                "straight over",
            ),
            (serde_json::json!({ "path": path, "speed": 0.0 }), "speed"),
            (serde_json::json!({ "path": path, "foam": 2.0 }), "foam"),
            (serde_json::json!({ "path": path, "wide": 2.0 }), "wide"),
        ] {
            let error = read(fields).unwrap_err();
            assert!(error.contains(named), "{named}: {error}");
        }
    }
}
