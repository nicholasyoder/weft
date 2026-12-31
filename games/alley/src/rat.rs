//! The rat: ambient life along the west wall. It scurries along a path
//! of waypoints hugging the wall, stops to sniff now and then, turns
//! round at the path's ends, and bolts for one of them when the player
//! comes near, where it hides for a while before coming back out.
//!
//! - The path is a polyline on the ground (`[x, z]` points); the rat's
//!   place on it is `at`, metres from the first point. It runs one way
//!   (`forward`) a random distance, sniffs a random time, and runs on;
//!   at an end it sniffs and turns back. Each draw comes from the sim's
//!   seeded RNG, so a seed always gives the same rat.
//! - Its facing follows the direction of travel, turning at a limited
//!   rate, so corners and turnarounds are a quick swing, not a snap.
//! - The scurry clip's speed is set from the ground speed and the rat's
//!   scale (`gait`, below), so its feet keep up with the ground; the sniff
//!   plays at 1. `Animator.fade` (ADR-0061) blends the switches.
//! - Both ends of the path are hiding places. When the player's body
//!   comes within `wary` metres, the rat runs at `flee_speed` along the
//!   path to the end away from the player and hides
//!   (`MeshRef.visible = false`, ADR-0060; the rat is out of the light
//!   probes, so hiding it recaptures nothing). After a random time, once
//!   the player is more than twice `wary` from that end, it comes out,
//!   sniffs, and carries on. Bolting plays its `squeak` where it is.
//!
//! Everything is a pure function of the scene, the seed and the player's
//! moves, so `alley test` holds with the rat in the scene.

use engine_anim::Animator;
use engine_controller::FirstPerson;
use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::{SoundEvent, SoundEventQueue, Transform};
use engine_render::MeshRef;
use glam::{Quat, Vec2};
use rand::Rng;
use serde::{Deserialize, Serialize};

/// How fast the rat turns to face its way, radians a second (a half
/// turn in about a quarter of a second).
pub const TURN_RATE: f32 = 12.0;

/// What the rat is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RatState {
    /// Running along the path at `speed`.
    #[default]
    Scurry,
    /// Stopped, sniffing.
    Sniff,
    /// Bolting along the path at `flee_speed` to an end, to hide.
    Flee,
    /// Out of sight at an end of the path.
    Hidden,
}

/// The rat's behaviour and its state. On the rat's root entity, next to
/// its `Transform`, `Animator` and `MeshRef`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "RatFields")]
pub struct Rat {
    /// The waypoints, `[x, z]` on the ground, in order. Both ends are
    /// hiding places.
    pub path: Vec<[f32; 2]>,
    /// Metres a second, scurrying.
    pub speed: f32,
    /// Metres a second, bolting for cover.
    pub flee_speed: f32,
    /// Metres a second the scurry clip carries the rat at
    /// `Animator.speed` 1 and scale 1: its fore paws' backward speed in
    /// mid-stance. `Animator.speed` is the ground speed over this times
    /// the `Transform`'s scale.
    pub gait: f32,
    /// Metres run between sniffs, drawn evenly from this range.
    pub run: [f32; 2],
    /// Seconds a sniff lasts, drawn evenly from this range.
    pub sniff: [f32; 2],
    /// Seconds hidden before coming back out, drawn evenly.
    pub hide: [f32; 2],
    /// Metres from the player's body (on the ground) that make the rat
    /// bolt. 0 never does.
    pub wary: f32,
    /// The clips, by their names in the `Animator`'s set (ADR-0087):
    /// `scurry` and `sniff` by default, as `scenes/kit/rat.toml` has them.
    pub scurry_clip: String,
    pub sniff_clip: String,
    /// The one-shot it plays where it is when it bolts (a store hash; a
    /// squeak), and its volume. Placed by the rat's `AudioSpatial`, if it
    /// has one (ADR-0062).
    pub squeak: Option<String>,
    pub squeak_volume: f32,
    /// What it's doing.
    pub state: RatState,
    /// Metres along the path.
    pub at: f32,
    /// Running toward the path's last point (else its first).
    pub forward: bool,
    /// What's left of the current state: metres of the run while
    /// scurrying, seconds while sniffing or hidden. Unset in a scene
    /// file: the first tick draws it.
    pub left: Option<f32>,
    /// Facing, radians about +Y from +Z (the rat's nose is its +Z).
    /// Unset in a scene file: the first tick faces the way it runs.
    pub heading: Option<f32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RatFields {
    path: Vec<[f32; 2]>,
    speed: f32,
    flee_speed: f32,
    gait: f32,
    run: [f32; 2],
    sniff: [f32; 2],
    hide: [f32; 2],
    #[serde(default)]
    wary: f32,
    #[serde(default = "scurry")]
    scurry_clip: String,
    #[serde(default = "sniff")]
    sniff_clip: String,
    #[serde(default)]
    squeak: Option<String>,
    #[serde(default = "one")]
    squeak_volume: f32,
    #[serde(default)]
    state: RatState,
    #[serde(default)]
    at: f32,
    #[serde(default = "yes")]
    forward: bool,
    #[serde(default)]
    left: Option<f32>,
    #[serde(default)]
    heading: Option<f32>,
}

fn yes() -> bool {
    true
}

fn scurry() -> String {
    "scurry".to_string()
}

fn sniff() -> String {
    "sniff".to_string()
}

fn one() -> f32 {
    1.0
}

/// Whether `[low, high]` is a finite, positive, non-empty range.
fn is_range(r: [f32; 2]) -> bool {
    r.iter().all(|v| v.is_finite() && *v > 0.0) && r[0] <= r[1]
}

fn is_rate(v: f32) -> bool {
    v.is_finite() && v > 0.0
}

impl TryFrom<RatFields> for Rat {
    type Error = String;

    fn try_from(f: RatFields) -> Result<Self, String> {
        if f.path.len() < 2 || f.path.iter().flatten().any(|v| !v.is_finite()) {
            return Err("Rat: path needs at least two finite [x, z] points".into());
        }
        if f.path.windows(2).any(|w| w[0] == w[1]) {
            return Err("Rat: path has two equal points in a row".into());
        }
        for (name, v) in [
            ("speed", f.speed),
            ("flee_speed", f.flee_speed),
            ("gait", f.gait),
        ] {
            if !is_rate(v) {
                return Err(format!("Rat: {name} must be positive (got {v})"));
            }
        }
        for (name, r) in [("run", f.run), ("sniff", f.sniff), ("hide", f.hide)] {
            if !is_range(r) {
                return Err(format!(
                    "Rat: {name} must be a positive [low, high] range (got {r:?})"
                ));
            }
        }
        if !(f.wary.is_finite() && f.wary >= 0.0) {
            return Err(format!("Rat: wary must be non-negative (got {})", f.wary));
        }
        if !(f.squeak_volume.is_finite() && f.squeak_volume >= 0.0) {
            return Err(format!(
                "Rat: squeak_volume must be non-negative (got {})",
                f.squeak_volume
            ));
        }
        let rat = Self {
            path: f.path,
            speed: f.speed,
            flee_speed: f.flee_speed,
            gait: f.gait,
            run: f.run,
            sniff: f.sniff,
            hide: f.hide,
            wary: f.wary,
            scurry_clip: f.scurry_clip,
            sniff_clip: f.sniff_clip,
            squeak: f.squeak,
            squeak_volume: f.squeak_volume,
            state: f.state,
            at: f.at,
            forward: f.forward,
            left: f.left,
            heading: f.heading,
        };
        if !(rat.at.is_finite() && (0.0..=rat.length()).contains(&rat.at)) {
            return Err(format!(
                "Rat: at must be on the path, 0..={} (got {})",
                rat.length(),
                rat.at
            ));
        }
        Ok(rat)
    }
}

impl engine_cli::registry::Named for Rat {
    const NAME: &'static str = "Rat";
}

impl Rat {
    fn point(&self, i: usize) -> Vec2 {
        Vec2::from_array(self.path[i])
    }

    /// The path's length, metres.
    pub fn length(&self) -> f32 {
        (1..self.path.len())
            .map(|i| self.point(i).distance(self.point(i - 1)))
            .sum()
    }

    /// The point `s` metres along the path (clamped to it), and the
    /// unit direction of the leg it's on, toward the last point.
    pub fn along(&self, s: f32) -> (Vec2, Vec2) {
        let mut left = s.max(0.0);
        let last = self.path.len() - 1;
        for i in 1..=last {
            let (a, b) = (self.point(i - 1), self.point(i));
            let leg = a.distance(b);
            if left <= leg || i == last {
                let dir = (b - a) / leg;
                return (a + dir * left.min(leg), dir);
            }
            left -= leg;
        }
        unreachable!("a path has at least one leg")
    }

    /// The direction of travel at `at`, on the ground. At a corner it's
    /// the next leg's, so the rat turns into it as it gets there.
    pub fn travel(&self) -> Vec2 {
        let ahead = if self.forward { 1e-3 } else { -1e-3 };
        let (_, dir) = self.along(self.at + ahead);
        if self.forward {
            dir
        } else {
            -dir
        }
    }

    /// Metres along the path of the point nearest `p`.
    pub fn nearest(&self, p: Vec2) -> f32 {
        let mut best = (f32::MAX, 0.0);
        let mut s0 = 0.0;
        for i in 1..self.path.len() {
            let (a, b) = (self.point(i - 1), self.point(i));
            let leg = b - a;
            let t = ((p - a).dot(leg) / leg.length_squared()).clamp(0.0, 1.0);
            let d = p.distance(a + leg * t);
            if d < best.0 {
                best = (d, s0 + t * leg.length());
            }
            s0 += leg.length();
        }
        best.1
    }

    /// The end of the path the rat is running to.
    fn end(&self) -> f32 {
        if self.forward {
            self.length()
        } else {
            0.0
        }
    }
}

/// The heading (radians about +Y from +Z) that faces `dir` on the ground.
pub fn heading_of(dir: Vec2) -> f32 {
    dir.x.atan2(dir.y)
}

/// `from` turned toward `to` by at most `max` radians, the short way.
fn turn_toward(from: f32, to: f32, max: f32) -> f32 {
    let tau = std::f32::consts::TAU;
    let diff = (to - from + std::f32::consts::PI).rem_euclid(tau) - std::f32::consts::PI;
    let turned = from + diff.clamp(-max, max);
    (turned + std::f32::consts::PI).rem_euclid(tau) - std::f32::consts::PI
}

fn draw(rng: &mut impl Rng, range: [f32; 2]) -> f32 {
    if range[0] == range[1] {
        range[0]
    } else {
        rng.gen_range(range[0]..=range[1])
    }
}

/// The player's body on the ground, if there is one (the first
/// `FirstPerson` by entity order).
fn player(world: &hecs::World) -> Option<Vec2> {
    world
        .query::<(&FirstPerson, &Transform)>()
        .iter()
        .map(|(e, (_, t))| (e, Vec2::new(t.position.x, t.position.z)))
        .min_by_key(|(e, _)| e.to_bits())
        .map(|(_, p)| p)
}

/// One rat, one tick: what it does next, and where it is. Returns
/// whether it's visible.
fn step(rat: &mut Rat, rng: &mut impl Rng, dt: f32, player: Option<Vec2>) -> bool {
    let near = |rat: &Rat, at: f32, by: f32| {
        player.is_some_and(|p| rat.wary > 0.0 && rat.along(at).0.distance(p) < by)
    };
    let length = rat.length();

    // Bolt for the end away from the player.
    if matches!(rat.state, RatState::Scurry | RatState::Sniff) && near(rat, rat.at, rat.wary) {
        let player_at = rat.nearest(player.expect("near means there's a player"));
        rat.forward = player_at <= rat.at;
        rat.state = RatState::Flee;
        rat.left = None;
    }

    match rat.state {
        RatState::Scurry | RatState::Flee => {
            let fleeing = rat.state == RatState::Flee;
            let speed = if fleeing { rat.flee_speed } else { rat.speed };
            let mut left = if fleeing {
                f32::MAX
            } else {
                rat.left.unwrap_or_else(|| draw(rng, rat.run))
            };
            let to_end = (rat.end() - rat.at).abs();
            let mv = (speed * dt).min(left).min(to_end);
            rat.at = (rat.at + if rat.forward { mv } else { -mv }).clamp(0.0, length);
            left -= mv;
            let at_end = mv >= to_end;
            if fleeing && at_end {
                rat.state = RatState::Hidden;
                rat.left = Some(draw(rng, rat.hide));
            } else if at_end {
                // An end: sniff, then head back.
                rat.forward = !rat.forward;
                rat.state = RatState::Sniff;
                rat.left = Some(draw(rng, rat.sniff));
            } else if !fleeing && left <= 1e-4 {
                rat.state = RatState::Sniff;
                rat.left = Some(draw(rng, rat.sniff));
            } else {
                rat.left = (!fleeing).then_some(left);
            }
        }
        RatState::Sniff => {
            let left = rat.left.unwrap_or_else(|| draw(rng, rat.sniff)) - dt;
            if left <= 0.0 {
                rat.state = RatState::Scurry;
                rat.left = Some(draw(rng, rat.run));
            } else {
                rat.left = Some(left);
            }
        }
        RatState::Hidden => {
            let left = rat.left.unwrap_or_else(|| draw(rng, rat.hide)) - dt;
            if left <= 0.0 && !near(rat, rat.at, 2.0 * rat.wary) {
                // Out again, facing back along the path: a sniff first.
                rat.forward = rat.at < 0.5 * length;
                rat.state = RatState::Sniff;
                rat.left = Some(draw(rng, rat.sniff));
                rat.heading = Some(heading_of(rat.travel()));
            } else {
                rat.left = Some(left.max(0.0));
            }
        }
    }

    let want = heading_of(rat.travel());
    rat.heading = Some(match rat.heading {
        Some(h) => turn_toward(h, want, TURN_RATE * dt),
        None => want,
    });
    rat.state != RatState::Hidden
}

fn err(e: impl ToString) -> SystemError {
    SystemError::new("RAT_MISSING_COMPONENT", e.to_string())
}

/// The rats, one tick: each runs, sniffs, bolts or hides, and its
/// `Transform`, `Animator` and `MeshRef` follow. Must run after
/// "physics" (it reads the player's body where this tick put it) and
/// before "animation", which plays the clip it picks. A rat needs a
/// `Transform` and an `Animator`; its `MeshRef` is optional (hidden
/// with it).
pub fn rat_system(args: &mut SystemArgs) -> Result<(), SystemError> {
    let player = player(args.world);
    let mut rats: Vec<hecs::Entity> = args.world.query::<&Rat>().iter().map(|(e, _)| e).collect();
    rats.sort_by_key(|e| e.to_bits());
    for entity in rats {
        let mut q = args
            .world
            .query_one::<(
                &mut Rat,
                Option<&mut Transform>,
                Option<&mut Animator>,
                Option<&mut MeshRef>,
            )>(entity)
            .map_err(err)?;
        let (rat, transform, animator, mesh) = q.get().expect("queried from the same world");
        let (Some(transform), Some(animator)) = (transform, animator) else {
            return Err(err(
                "a Rat needs a Transform and an Animator on the same entity",
            ));
        };
        let was = rat.state;
        let visible = step(rat, args.rng, args.dt, player);

        let (p, _) = rat.along(rat.at);
        transform.position.x = p.x;
        transform.position.z = p.y;
        if let (Some(clip), true) = (
            &rat.squeak,
            was != RatState::Flee && rat.state == RatState::Flee,
        ) {
            args.resources
                .get_or_insert_with(SoundEventQueue::default)
                .0
                .push(SoundEvent {
                    entity,
                    clip: clip.clone(),
                    volume: rat.squeak_volume,
                    position: Some(transform.position),
                    speed: 1.0,
                });
        }
        transform.rotation = Quat::from_rotation_y(rat.heading.unwrap_or(0.0));

        let (clip, speed) = match rat.state {
            RatState::Scurry => (&rat.scurry_clip, rat.speed),
            RatState::Flee => (&rat.scurry_clip, rat.flee_speed),
            RatState::Sniff | RatState::Hidden => (&rat.sniff_clip, 0.0),
        };
        let anim_speed = if speed > 0.0 {
            speed / (rat.gait * transform.scale.x.abs().max(1e-6))
        } else {
            1.0
        };
        if animator.clip != *clip {
            animator.clip.clone_from(clip);
            animator.time = 0.0;
        }
        if animator.speed != anim_speed {
            animator.speed = anim_speed;
        }
        if let Some(mesh) = mesh {
            if mesh.visible != visible {
                mesh.visible = visible;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;

    fn rat() -> Rat {
        serde_json::from_str(
            r#"{"path": [[0, 0], [0, 4], [3, 4]], "speed": 1.0, "flee_speed": 2.0,
                "gait": 0.12, "run": [1, 1], "sniff": [0.5, 0.5], "hide": [2, 2],
                "wary": 1.5}"#,
        )
        .unwrap()
    }

    #[test]
    fn along_and_nearest_agree() {
        let r = rat();
        assert_eq!(r.length(), 7.0);
        let (p, d) = r.along(5.0);
        assert!((p - Vec2::new(1.0, 4.0)).length() < 1e-6, "{p}");
        assert_eq!(d, Vec2::X);
        assert!((r.nearest(Vec2::new(1.0, 5.0)) - 5.0).abs() < 1e-6);
        assert!((r.nearest(Vec2::new(-1.0, 2.0)) - 2.0).abs() < 1e-6);
    }

    #[test]
    fn headings_face_the_way_it_runs() {
        // +Z is heading 0, +X a quarter turn.
        assert_eq!(heading_of(Vec2::Y), 0.0);
        let q = Quat::from_rotation_y(heading_of(Vec2::X));
        assert!((q * glam::Vec3::Z - glam::Vec3::X).length() < 1e-6);
        // The short way round, and never past the target.
        let h = turn_toward(3.0, -3.0, 0.1);
        assert!((h - 3.1).abs() < 1e-5, "{h}");
        assert!((turn_toward(0.0, 0.05, 0.1) - 0.05).abs() < 1e-6);
    }

    #[test]
    fn runs_sniffs_and_turns_back_at_the_end() {
        let mut r = rat();
        let mut rng = rand_chacha::ChaCha8Rng::seed_from_u64(1);
        let dt = 1.0 / 60.0;
        // One metre (the run) then a sniff.
        for _ in 0..60 {
            step(&mut r, &mut rng, dt, None);
        }
        assert_eq!(r.state, RatState::Sniff);
        assert!((r.at - 1.0).abs() < 1e-4, "{}", r.at);
        // Run to the far end: it sniffs there and turns back.
        for _ in 0..(60 * 12) {
            step(&mut r, &mut rng, dt, None);
            if r.at >= 7.0 {
                break;
            }
        }
        assert_eq!(r.at, 7.0);
        assert_eq!(r.state, RatState::Sniff);
        assert!(!r.forward);
    }

    #[test]
    fn bolts_away_from_the_player_and_hides_then_comes_back() {
        let mut r = rat();
        r.at = 3.0;
        let mut rng = rand_chacha::ChaCha8Rng::seed_from_u64(1);
        let dt = 1.0 / 60.0;
        // The player comes from the first point's side: it bolts forward.
        step(&mut r, &mut rng, dt, Some(Vec2::new(0.0, 2.0)));
        assert_eq!(r.state, RatState::Flee);
        assert!(r.forward);
        let mut ticks = 0;
        while r.state == RatState::Flee {
            step(&mut r, &mut rng, dt, Some(Vec2::new(0.0, 2.0)));
            ticks += 1;
        }
        assert_eq!(r.state, RatState::Hidden);
        assert_eq!(r.at, 7.0);
        // 4 m at 2 m/s.
        assert!((119..=121).contains(&ticks), "{ticks}");
        // It stays hidden while the player is near its end...
        for _ in 0..(60 * 3) {
            assert!(!step(&mut r, &mut rng, dt, Some(Vec2::new(3.0, 3.0))));
        }
        // ...and comes out once they've gone, facing back.
        assert!(step(&mut r, &mut rng, dt, Some(Vec2::new(0.0, 0.0))));
        assert_eq!(r.state, RatState::Sniff);
        assert!(!r.forward);
    }

    #[test]
    fn a_bad_rat_fails_to_load() {
        let with = |field: &str| {
            let mut v: serde_json::Value = serde_json::to_value(rat()).unwrap();
            let (k, x) = field.split_once('=').unwrap();
            v[k] = serde_json::from_str(x).unwrap();
            serde_json::from_value::<Rat>(v)
        };
        assert!(with("speed=0").is_err());
        assert!(with("run=[2, 1]").is_err());
        assert!(with("path=[[0, 0]]").is_err());
        assert!(with("at=8").is_err());
        assert!(with("wary=-1").is_err());
        assert!(with("at=7").is_ok());
    }
}
