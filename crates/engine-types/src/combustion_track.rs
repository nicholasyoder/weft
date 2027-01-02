//! A [`Combustion`]'s clock (ADR-0130): when it was lit and fired, where it
//! has been while it burns, what's solid near it, and whether anything of
//! it is left. The `combustion` system writes one on each, and the
//! renderer steps the gas by it, so that a picture of a tick is the same
//! whether every tick before it was drawn or none was.

use std::collections::VecDeque;
use std::sync::Arc;

use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::{Combustion, FireSource};

/// Ticks a second.
const RATE: f64 = 60.0;
/// Ticks back from now that are kept of it, and stepped to catch up.
pub const FIRE_HISTORY: u64 = 3600;

/// Something solid near a fire, in the world.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FireSolid {
    Box {
        center: Vec3,
        half: Vec3,
        turn: Quat,
    },
    Ball {
        center: Vec3,
        radius: f32,
    },
    /// Everything within `radius` of a line.
    Capsule {
        ends: [Vec3; 2],
        radius: f32,
    },
    Cylinder {
        center: Vec3,
        half_height: f32,
        radius: f32,
        turn: Quat,
    },
    /// Everything on the far side of a plane from its normal.
    Below {
        point: Vec3,
        normal: Vec3,
    },
    /// A piece of a surface, a terrain's or a mesh's.
    Triangle([Vec3; 3]),
}

/// Where it was from a tick on.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Pose {
    tick: u64,
    at: Vec3,
    turn: Quat,
}

/// The `combustion` system's, on each `Combustion`. The dump shows a
/// summary.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(from = "CombustionTrackSummary")]
pub struct CombustionTrack {
    /// Its own seconds at the start of a tick, and how many go by in one
    /// of the sim's since.
    clock: Option<(u64, f64, f32)>,
    /// When it was fired, in its own seconds.
    shots: Vec<f64>,
    /// Since it woke, oldest first.
    poses: VecDeque<Pose>,
    /// The last tick it was taken through.
    last: u64,
    /// The tick it last woke in, while it's awake.
    woke: Option<u64>,
    /// Whether it has burnt at all.
    burnt: bool,
    /// What's solid in the part of the world it has been in since it woke,
    /// that part, and the physics' revision that was for.
    solids: Arc<Vec<FireSolid>>,
    region: Option<([Vec3; 2], u64)>,
}

/// What a world dump shows of a [`CombustionTrack`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CombustionTrackSummary {
    /// Whether anything of it is left to step and draw.
    pub awake: bool,
    /// How often it was fired, of what's still in the air.
    pub shots: usize,
    pub solids: usize,
    /// A 64-bit FNV-1a, 16 hex digits, of when and where it burnt and of
    /// what's solid.
    pub digest: String,
}

impl CombustionTrack {
    /// Takes it through `tick`, in which it's at `at`, turned by `turn`
    /// (`aim` included), and takes up [`Combustion::fire`].
    pub fn advance(&mut self, it: &mut Combustion, tick: u64, at: Vec3, turn: Quat) {
        let now = match self.clock {
            None => -f64::from(it.start) * f64::from(it.rate),
            Some(_) => self.time_at(tick),
        };
        if self.clock.is_none_or(|(.., rate)| rate != it.rate) {
            self.clock = Some((tick, now, it.rate));
        }
        if std::mem::take(&mut it.fire) {
            self.shots.push(now);
        }
        self.last = tick;
        let dt = f64::from(it.rate) / RATE;
        let awake = self.awake(it, now, dt);
        match (awake, self.woke) {
            (true, None) => {
                self.woke = Some(tick);
                self.burnt = true;
                self.poses.clear();
                self.region = None;
            }
            (false, Some(_)) => {
                self.woke = None;
                self.poses.clear();
                self.region = None;
                self.solids = Arc::default();
            }
            _ => {}
        }
        // What's over is of no more use, but while it's awake the picture
        // of this tick may yet have to be stepped up to.
        let keeps = match awake {
            true => FIRE_HISTORY as f64 * dt,
            false => 0.0,
        };
        let lasts = spent(it).map_or(0.0, |(_, end)| end) + f64::from(it.lingers());
        self.shots.retain(|s| s + lasts + keeps > now);
        if awake {
            let pose = Pose { tick, at, turn };
            let same = |p: &Pose| (p.at, p.turn) == (at, turn);
            if !self.poses.back().is_some_and(same) {
                self.poses.push_back(pose);
            }
            while self.poses.len() > 1 && self.poses[1].tick + FIRE_HISTORY <= tick {
                self.poses.pop_front();
            }
        }
    }

    /// Whether any of it is in the air from `now` for `dt` seconds.
    fn awake(&self, it: &Combustion, now: f64, dt: f64) -> bool {
        // A little early, so that rounding never adds a tick.
        let now = now + 1e-3 * dt;
        let quiet = self.quiet(it, now + dt * (1.0 - 2e-3));
        now < quiet + f64::from(it.lingers())
    }

    /// Its own seconds when the last of the sources that are in before its
    /// second `t` is over: never for one that goes on, and long ago when
    /// there are none.
    fn quiet(&self, it: &Combustion, t: f64) -> f64 {
        let goes_on = |s: &FireSource| s.duration.is_none() && f64::from(s.start) < t;
        if it.sources.iter().any(goes_on) {
            return f64::INFINITY;
        }
        let Some((start, end)) = spent(it) else {
            return f64::NEG_INFINITY;
        };
        self.firings(it)
            .rev()
            .find(|f| f + start < t)
            .map_or(f64::NEG_INFINITY, |f| f + end)
    }

    /// When it was lit and fired, in order.
    fn firings<'a>(&'a self, it: &Combustion) -> impl DoubleEndedIterator<Item = f64> + 'a {
        let lit = (!it.triggered).then_some(0.0);
        let before = self.shots.partition_point(|s| *s < 0.0);
        let (early, late) = self.shots.split_at(before);
        early.iter().copied().chain(lit).chain(late.iter().copied())
    }

    /// Its own seconds at the start of `tick`.
    pub fn time_at(&self, tick: u64) -> f64 {
        let (from, time, rate) = self.clock.unwrap_or((0, 0.0, 1.0));
        time + (tick as f64 - from as f64) * f64::from(rate) / RATE
    }

    /// Where it was in `tick`, and how it was turned.
    pub fn pose_at(&self, tick: u64) -> Option<(Vec3, Quat)> {
        let next = self.poses.partition_point(|p| p.tick <= tick);
        let p = self.poses.get(next.saturating_sub(1))?;
        Some((p.at, p.turn))
    }

    /// The tick it woke in; `None` asleep: there's nothing of it, and it
    /// costs nothing.
    pub fn woke(&self) -> Option<u64> {
        self.woke
    }

    /// Whether it has burnt and is out for good unless it's fired: what
    /// `despawn` waits for.
    pub fn is_finished(&self, it: &Combustion) -> bool {
        let now = self.time_at(self.last);
        // Fired early, before it's lit at its `start`.
        let to_come = !it.triggered && spent(it).is_some_and(|(start, _)| start > now);
        self.woke.is_none() && self.burnt && !to_come
    }

    /// The sources that are in from its second `t` for `dt`: each one that
    /// goes on, and of the others the last time each was fired.
    pub fn active<'a>(
        &'a self,
        it: &'a Combustion,
        t: f64,
        dt: f32,
    ) -> impl Iterator<Item = &'a FireSource> {
        it.sources.iter().filter(move |s| {
            let since = match s.duration {
                None => Some(t as f32),
                Some(_) => self.since(it, t, dt, s.start),
            };
            since.is_some_and(|since| s.active(since, dt))
        })
    }

    /// Seconds at `t` since the last firing whose `after` seconds are over
    /// within `dt`.
    pub fn since(&self, it: &Combustion, t: f64, dt: f32, after: f32) -> Option<f32> {
        self.firings(it)
            .rev()
            .map(|f| (t - f) as f32)
            .find(|since| since + dt > after)
    }

    /// The share of its gas a step from its second `t`, `dt` long, leaves,
    /// were it only for what ends it: all until half its `linger` is over,
    /// and none at the end of it. What's fired after `t` isn't known of yet.
    pub fn keeps(&self, it: &Combustion, t: f64, dt: f32) -> f32 {
        // What comes in just now counts.
        let quiet = self.quiet(it, t + 1e-5);
        let left = |t: f64| {
            if t <= quiet {
                return 1.0;
            }
            let gone = (t - quiet) / f64::from(it.lingers()).max(1e-6);
            (1.0 - (gone * 2.0 - 1.0).clamp(0.0, 1.0)).powi(2)
        };
        match left(t) {
            had if had > 0.0 => (left(t + f64::from(dt)) / had) as f32,
            _ => 0.0,
        }
    }

    /// The part of the world to look for solids in, when the box at `low`,
    /// `extent` metres along its sides, has left the last one or the
    /// physics has changed: all it has been in since it woke, and round it.
    pub fn wants_solids(&self, low: Vec3, extent: Vec3, revision: u64) -> Option<[Vec3; 2]> {
        let high = low + extent;
        match self.region {
            Some(([a, b], of)) => {
                let within = a.cmple(low).all() && b.cmpge(high).all();
                let margin = 0.5 * extent;
                (!within || of != revision)
                    .then(|| [a.min(low - margin), b.max(high + margin)])
                    // Nothing new to be in when it's only the physics.
                    .map(|wider| if within { [a, b] } else { wider })
            }
            None => Some([low - 0.5 * extent, high + 0.5 * extent]),
        }
    }

    pub fn set_solids(&mut self, region: [Vec3; 2], revision: u64, solids: Vec<FireSolid>) {
        self.region = Some((region, revision));
        if *self.solids != solids {
            self.solids = Arc::new(solids);
        }
    }

    pub fn solids(&self) -> &Arc<Vec<FireSolid>> {
        &self.solids
    }

    pub fn summary(&self) -> CombustionTrackSummary {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        let mut add = |word: u64| {
            for byte in word.to_le_bytes() {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
            }
        };
        if let Some((tick, time, rate)) = self.clock {
            add(tick);
            add(time.to_bits());
            add(u64::from(rate.to_bits()));
        }
        add(self.woke.unwrap_or(u64::MAX));
        self.shots.iter().for_each(|s| add(s.to_bits()));
        let mut floats = |v: &[f32]| v.iter().for_each(|v| add(u64::from(v.to_bits())));
        for p in &self.poses {
            floats(&p.at.to_array());
            floats(&p.turn.to_array());
        }
        for solid in self.solids.iter() {
            match solid {
                FireSolid::Box { center, half, turn } => {
                    floats(&center.to_array());
                    floats(&half.to_array());
                    floats(&turn.to_array());
                }
                FireSolid::Ball { center, radius } => {
                    floats(&center.to_array());
                    floats(&[*radius]);
                }
                FireSolid::Capsule { ends, radius } => {
                    ends.iter().for_each(|e| floats(&e.to_array()));
                    floats(&[*radius]);
                }
                FireSolid::Cylinder {
                    center,
                    half_height,
                    radius,
                    turn,
                } => {
                    floats(&center.to_array());
                    floats(&[*half_height, *radius]);
                    floats(&turn.to_array());
                }
                FireSolid::Below { point, normal } => {
                    floats(&point.to_array());
                    floats(&normal.to_array());
                }
                FireSolid::Triangle(corners) => {
                    corners.iter().for_each(|c| floats(&c.to_array()));
                }
            }
        }
        CombustionTrackSummary {
            awake: self.woke.is_some(),
            shots: self.shots.len(),
            solids: self.solids.len(),
            digest: format!("{hash:016x}"),
        }
    }
}

/// Seconds from a firing to when the first of its sources that end comes in
/// and to when the last is over, its debris and sparks with them.
fn spent(it: &Combustion) -> Option<(f64, f64)> {
    let ending = it
        .sources
        .iter()
        .filter_map(|s| Some((s.start, s.lasts()?)));
    let (start, mut end) = ending.reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))?;
    if let Some(d) = it.debris {
        end = end.max(it.sources[0].start + d.life);
    }
    if let Some(s) = it.sparks {
        // They only have to have gone by when its gas has.
        end = end.max(start + s.life - it.lingers());
    }
    Some((f64::from(start), f64::from(end)))
}

impl Serialize for CombustionTrack {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.summary().serialize(serializer)
    }
}

/// A summary can't be read back into what it's of: it starts again.
impl From<CombustionTrackSummary> for CombustionTrack {
    fn from(_: CombustionTrackSummary) -> Self {
        Self::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flash() -> Combustion {
        serde_json::from_value(serde_json::json!({
            "fuel": "propellant", "triggered": true, "linger": 0.5,
            "sources": [{ "duration": 0.01 }, { "start": 0.1, "duration": 0.2, "fuel": 0.0 }]
        }))
        .unwrap()
    }

    fn run(
        track: &mut CombustionTrack,
        it: &mut Combustion,
        ticks: std::ops::Range<u64>,
    ) -> Vec<bool> {
        ticks
            .map(|t| {
                track.advance(it, t, Vec3::ZERO, Quat::IDENTITY);
                track.woke().is_some()
            })
            .collect()
    }

    #[test]
    fn it_sleeps_until_its_fired_and_again_once_its_gas_is_gone() {
        let (mut it, mut track) = (flash(), CombustionTrack::default());
        assert!(run(&mut track, &mut it, 0..30).iter().all(|a| !a));
        assert!(!track.is_finished(&it));
        it.fire();
        let awake = run(&mut track, &mut it, 30..120);
        assert!(!it.fire);
        // 0.3 s of sources and 0.5 of what's left: 48 ticks.
        assert_eq!(awake.iter().filter(|a| **a).count(), 48);
        assert!(awake[0] && !awake[48]);
        assert!(track.is_finished(&it));
        assert_eq!(track.summary().shots, 0);
        it.fire();
        assert!(run(&mut track, &mut it, 120..121)[0]);
        assert_eq!(track.woke(), Some(120));
    }

    #[test]
    fn shots_come_in_again_without_ending_what_the_last_left() {
        let (mut it, mut track) = (flash(), CombustionTrack::default());
        let dt = 1.0 / 60.0;
        let mut jets = Vec::new();
        for t in 0..60 {
            if t % 6 == 0 && t < 30 {
                it.fire();
            }
            track.advance(&mut it, t, Vec3::ZERO, Quat::IDENTITY);
            let on: Vec<f32> = track
                .active(&it, track.time_at(t), dt)
                .map(|s| s.fuel)
                .collect();
            if on.contains(&1.0) {
                jets.push(t);
            }
            // What trickles out is never there twice.
            assert!(on.len() <= 2, "{t}: {on:?}");
            assert_eq!(track.woke(), Some(0));
            assert!(t > 40 || track.keeps(&it, track.time_at(t), dt) == 1.0);
        }
        assert_eq!(jets, [0, 6, 12, 18, 24]);
    }

    #[test]
    fn its_gas_is_all_gone_when_it_sleeps() {
        let (mut it, mut track) = (flash(), CombustionTrack::default());
        it.fire();
        let mut left = 1.0;
        for t in 0..48 {
            track.advance(&mut it, t, Vec3::ZERO, Quat::IDENTITY);
            assert!(track.woke().is_some(), "{t}");
            let keeps = track.keeps(&it, track.time_at(t), 1.0 / 60.0);
            assert!((0.0..=1.0).contains(&keeps));
            left *= keeps;
        }
        assert!(left < 1e-9, "{left}");
    }

    #[test]
    fn one_that_goes_on_never_sleeps_and_one_lit_later_isnt_finished() {
        let mut it: Combustion = serde_json::from_value(serde_json::json!({
            "sources": [{}], "start": 0.5
        }))
        .unwrap();
        let mut track = CombustionTrack::default();
        let awake = run(&mut track, &mut it, 0..5000);
        assert_eq!(awake.iter().filter(|a| !**a).count(), 30);
        let mut once = Combustion {
            sources: vec![FireSource {
                duration: Some(0.0),
                ..FireSource::default()
            }],
            ..it
        };
        let mut track = CombustionTrack::default();
        run(&mut track, &mut once, 0..10);
        assert!(!track.is_finished(&once));
        run(&mut track, &mut once, 10..600);
        assert!(track.is_finished(&once));
    }

    #[test]
    fn its_time_slows_with_its_rate_and_doesnt_jump() {
        let (mut it, mut track) = (flash(), CombustionTrack::default());
        run(&mut track, &mut it, 0..60);
        it.rate = 0.25;
        run(&mut track, &mut it, 60..120);
        assert!((track.time_at(60) - 1.0).abs() < 1e-9);
        assert!((track.time_at(120) - 1.25).abs() < 1e-9);
    }

    #[test]
    fn it_remembers_where_it_was_and_looks_for_solids_when_it_leaves() {
        let mut it: Combustion = serde_json::from_value(serde_json::json!({
            "sources": [{}]
        }))
        .unwrap();
        let mut track = CombustionTrack::default();
        for t in 0..10 {
            let at = Vec3::X * t.min(5) as f32;
            track.advance(&mut it, t, at, Quat::IDENTITY);
        }
        assert_eq!(track.pose_at(3).unwrap().0, Vec3::X * 3.0);
        assert_eq!(track.pose_at(99).unwrap().0, Vec3::X * 5.0);

        let one = Vec3::ONE;
        let region = track.wants_solids(Vec3::ZERO, one, 1).unwrap();
        track.set_solids(region, 1, Vec::new());
        assert!(track.wants_solids(one * 0.3, one, 1).is_none());
        assert_eq!(track.wants_solids(one * 0.3, one, 2), Some(region));
        let wider = track.wants_solids(one * 2.0, one, 1).unwrap();
        assert!(wider[0] == region[0] && wider[1].cmpge(one * 3.0).all());
    }

    #[test]
    fn its_aimed_with_its_top_up() {
        let mut it = flash();
        for way in [Vec3::X, Vec3::new(1.0, 0.7, -0.4), Vec3::Y, Vec3::Z] {
            it.aim_along(way);
            let turned = it.aim * Vec3::NEG_Z;
            assert!((turned - way.normalize()).length() < 1e-5, "{way} {turned}");
            assert!((it.aim * Vec3::X).y.abs() < 1e-5, "{way}");
        }
    }
}
