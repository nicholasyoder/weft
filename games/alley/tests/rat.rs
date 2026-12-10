//! The rat (M3, src/rat.rs), headless with the game's own registry: no
//! window or GPU, and no asset store for the scene tests ("animation" is
//! a no-op without one, so the Animator shows what the rat system picked).
//! The player is placed by moving its body before the first step, as in
//! walk.rs.

use std::path::Path;

use alley::rat::{Rat, RatState};
use assert_cmd::Command;
use engine_anim::Animator;
use engine_controller::FirstPerson;
use engine_core::sim::Sim;
use engine_core::Transform;
use engine_physics::PhysicsState;
use engine_render::MeshRef;
use glam::{Vec2, Vec3};

const DT: f32 = 1.0 / 60.0;
/// The prefab's scale in the alley: a 37 cm brown rat.
const SCALE: f32 = 2.5;
/// Half the rat's width at that scale (the scan is 3.2 cm wide), and
/// its height (3.4 cm).
const HALF_WIDTH: f32 = 0.0162 * SCALE;
const HEIGHT: f32 = 0.034 * SCALE;
/// The fixture store with the rat's skeleton and clips (P53).
const STORE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/store");

fn scene() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("scenes/alley.toml")
}

fn load(seed: u64) -> Sim {
    let (components, systems) = alley::registry();
    engine_scene::load(&scene(), seed, &components, &systems)
        .unwrap_or_else(|e| panic!("{e:?}"))
        .0
}

/// The scene with the player's body moved to `at` on the street before
/// physics registers it.
fn load_with_player(seed: u64, at: Vec2) -> Sim {
    let sim = load(seed);
    let player = {
        let mut q = sim.world.query::<&FirstPerson>();
        q.iter().next().expect("no player").0
    };
    sim.world.get::<&mut Transform>(player).unwrap().position = Vec3::new(at.x, 1.0, at.y);
    sim
}

fn rat_entity(sim: &Sim) -> hecs::Entity {
    let mut q = sim.world.query::<&Rat>();
    let mut found = q.iter().map(|(e, _)| e);
    let rat = found.next().expect("no rat");
    assert!(found.next().is_none(), "one rat");
    rat
}

fn rat(sim: &Sim) -> Rat {
    (*sim.world.get::<&Rat>(rat_entity(sim)).unwrap()).clone()
}

fn transform(sim: &Sim) -> Transform {
    *sim.world.get::<&Transform>(rat_entity(sim)).unwrap()
}

fn animator(sim: &Sim) -> Animator {
    (*sim.world.get::<&Animator>(rat_entity(sim)).unwrap()).clone()
}

fn visible(sim: &Sim) -> bool {
    sim.world.get::<&MeshRef>(rat_entity(sim)).unwrap().visible
}

fn ground(t: &Transform) -> Vec2 {
    Vec2::new(t.position.x, t.position.z)
}

/// Where the rat's nose points, on the ground.
fn facing(t: &Transform) -> Vec2 {
    let f = t.rotation * Vec3::Z;
    Vec2::new(f.x, f.z).normalize()
}

/// Distance from `p` to the rat's path.
fn off_path(r: &Rat, p: Vec2) -> f32 {
    r.along(r.nearest(p)).0.distance(p)
}

/// The rat in the scene: the prefab at 2.5×, out of the light probes,
/// casting its shadow (culled since ADR-0065, P54), on its path along the west wall, behind the bins at one end and the
/// barrier at the other.
#[test]
fn the_rat_is_placed_along_the_west_wall() {
    let mut sim = load(1);
    sim.run(1).unwrap();
    let t = transform(&sim);
    assert_eq!(t.scale, Vec3::splat(SCALE));
    let mesh = sim.world.get::<&MeshRef>(rat_entity(&sim)).unwrap().clone();
    assert!(
        !mesh.in_light_probes,
        "a moving mesh stays out of the probes"
    );
    assert!(mesh.visible);
    assert!(mesh.casts_shadow, "the rat casts its shadow (P54)");
    let r = rat(&sim);
    for p in &r.path {
        assert!(
            (-2.95..-1.8).contains(&p[0]),
            "hugging the west wall: {p:?}"
        );
    }
    let first = Vec2::from_array(r.path[0]);
    let last = Vec2::from_array(*r.path.last().unwrap());
    // Behind (north of) the bins, which stand at z = 2.9..4.8.
    assert!(first.y < 2.9 && first.x < -2.7, "{first}");
    // Behind (south of) the barrier, whose back is at z = 20.6.
    assert!(last.y > 20.6 && last.y < 21.1, "{last}");
    assert!(off_path(&r, ground(&t)) < 1e-4);
    assert_eq!(r.state, RatState::Scurry);
}

/// The path is clear of the walls, the props and the fittings at the
/// rat's height and width: rays along each leg, at its sides and centre,
/// from its feet to its back, hit nothing in either direction.
#[test]
fn the_rats_path_is_clear() {
    let mut sim = load(1);
    sim.run(1).unwrap();
    let r = rat(&sim);
    let physics = sim.resources.get::<PhysicsState>().unwrap();
    for leg in r.path.windows(2) {
        let (a, b) = (Vec2::from_array(leg[0]), Vec2::from_array(leg[1]));
        let dir = (b - a).normalize();
        let side = Vec2::new(-dir.y, dir.x);
        for lateral in [-HALF_WIDTH, 0.0, HALF_WIDTH] {
            for y in [0.01, 0.5 * HEIGHT, HEIGHT] {
                let at = |p: Vec2| {
                    let q = p + side * lateral;
                    Vec3::new(q.x, y, q.y)
                };
                for (from, to) in [(at(a), at(b)), (at(b), at(a))] {
                    let hit = physics
                        .cast_ray(from, (to - from).normalize(), from.distance(to), None)
                        .unwrap();
                    assert!(
                        hit.is_none(),
                        "leg {a} -> {b}, {lateral} m aside, {y} m up: hits {:?} at {}",
                        hit.map(|h| h.entity),
                        hit.map_or(Vec3::ZERO, |h| h.point)
                    );
                }
            }
        }
    }
}

/// Left alone for a minute, the rat stays on its path, runs at its
/// speed facing the way it goes, stops to sniff now and then, and plays
/// the clip for what it's doing: the scurry at the speed its feet keep
/// up with the ground, the sniff at 1.
#[test]
fn the_rat_scurries_along_its_path_and_stops_to_sniff() {
    let mut sim = load(1);
    sim.run(1).unwrap();
    let r0 = rat(&sim);
    let scurry_speed = r0.speed / (r0.gait * SCALE);
    let mut last = ground(&transform(&sim));
    let (mut sniffs, mut sniffing, mut moved, mut turned_back) = (0, false, 0.0, false);
    let mut aligned = (0, 0);
    let first_forward = r0.forward;
    for _ in 0..(60 * 60) {
        sim.run(1).unwrap();
        let (r, t, a) = (rat(&sim), transform(&sim), animator(&sim));
        let p = ground(&t);
        assert!(off_path(&r, p) < 1e-3, "off its path at {p}");
        assert!((t.position.y).abs() < 1e-6, "on the street: {}", t.position);
        let step = p.distance(last);
        assert!(step <= r.speed * DT + 1e-4, "{step} m in a tick");
        assert!(visible(&sim));
        match r.state {
            RatState::Scurry => {
                assert_eq!(a.clip, r.scurry_clip);
                assert!((a.speed - scurry_speed).abs() < 1e-4, "{}", a.speed);
                if step > 0.0 {
                    let d = facing(&t).dot((p - last) / step);
                    assert!(d > 0.0, "running backwards at {p}");
                    aligned.0 += usize::from(d > 0.99);
                    aligned.1 += 1;
                }
                sniffing = false;
            }
            RatState::Sniff => {
                assert_eq!(a.clip, r.sniff_clip);
                assert_eq!(a.speed, 1.0);
                // The tick it stops may still have run the last bit.
                assert!(!sniffing || step < 1e-6, "sniffing on the move");
                if !sniffing {
                    sniffs += 1;
                }
                sniffing = true;
            }
            other => panic!("nobody near, but the rat's {other:?}"),
        }
        turned_back |= r.forward != first_forward;
        moved += step;
        last = p;
    }
    assert!(sniffs >= 5, "{sniffs} sniffs in a minute");
    assert!(moved > 10.0, "ran {moved} m in a minute");
    assert!(turned_back, "reached an end and turned back");
    // Facing the way it runs, but for the swing into each corner.
    assert!(
        aligned.0 as f32 > 0.9 * aligned.1 as f32,
        "{aligned:?} ticks facing its way"
    );
}

/// Runs until `done`, at most `seconds`, and returns the ticks it took.
fn run_until(sim: &mut Sim, seconds: f32, done: impl Fn(&Sim) -> bool) -> u32 {
    for tick in 0..(seconds / DT) as u32 {
        if done(sim) {
            return tick;
        }
        sim.run(1).unwrap();
    }
    panic!("not done in {seconds} s: the rat is {:?}", rat(sim));
}

/// A player within 2 m makes the rat bolt along its path for the end
/// away from them, hide there out of sight, and come out again later
/// once they're not near that end.
#[test]
fn the_rat_bolts_from_the_player_hides_and_comes_back() {
    // The rat starts at z = 13.8 along the wall. A player just north of
    // it: it bolts south, for the barrier.
    let mut sim = load_with_player(1, Vec2::new(-1.6, 12.6));
    sim.run(1).unwrap();
    let r = rat(&sim);
    assert_eq!(r.state, RatState::Flee);
    assert!(r.forward, "away from the player");
    assert!((animator(&sim).speed - r.flee_speed / (r.gait * SCALE)).abs() < 1e-4);
    let ticks = run_until(&mut sim, 15.0, |s| rat(s).state == RatState::Hidden);
    // ~7 m at 1.5 m/s.
    let seconds = ticks as f32 * DT;
    assert!((4.0..6.0).contains(&seconds), "{seconds} s to hide");
    let r = rat(&sim);
    assert_eq!(r.at, r.length());
    assert!(!visible(&sim), "hidden behind the barrier");
    assert_eq!(
        ground(&transform(&sim)),
        Vec2::from_array(*r.path.last().unwrap())
    );
    // Out again within its hide time (8-15 s), with a sniff, facing back.
    let ticks = run_until(&mut sim, 16.0, |s| rat(s).state != RatState::Hidden);
    assert!(ticks as f32 * DT >= 7.9, "{} s hidden", ticks as f32 * DT);
    let r = rat(&sim);
    assert_eq!(r.state, RatState::Sniff);
    assert!(visible(&sim));
    assert!(!r.forward);

    // A player south of it: it bolts north, for behind the bins.
    let mut sim = load_with_player(1, Vec2::new(-1.6, 15.0));
    sim.run(1).unwrap();
    let r = rat(&sim);
    assert_eq!(r.state, RatState::Flee);
    assert!(!r.forward);
    run_until(&mut sim, 15.0, |s| rat(s).state == RatState::Hidden);
    let r = rat(&sim);
    assert_eq!(r.at, 0.0);
    assert!(!visible(&sim));
}

/// The rat stays hidden while the player waits by its hiding place.
#[test]
fn the_rat_stays_hidden_while_the_player_is_near() {
    // Start it hidden behind the bins, with the player standing by them.
    let mut sim = load_with_player(1, Vec2::new(-1.2, 2.4));
    {
        let entity = rat_entity(&sim);
        let mut r = sim.world.get::<&mut Rat>(entity).unwrap();
        r.at = 0.0;
        r.state = RatState::Hidden;
        r.left = Some(1.0);
    }
    sim.run(60 * 5).unwrap();
    assert_eq!(rat(&sim).state, RatState::Hidden);
    assert!(!visible(&sim));
}

/// The rat's moves are the seed's: the same seed twice is the same rat,
/// another seed another one.
#[test]
fn the_rat_is_deterministic_per_seed() {
    let trace = |seed: u64| {
        let mut sim = load(seed);
        (0..60 * 20)
            .map(|_| {
                sim.run(1).unwrap();
                let (r, t) = (rat(&sim), transform(&sim));
                (r.state, t.position.to_array(), t.rotation.to_array())
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(trace(1), trace(1));
    assert_ne!(trace(1), trace(2));
}

/// The fixture store the CLI tests step the scene with (P53) holds the
/// rat's skeleton and its two clips, the hashes the prefab's Animator
/// names them by (ADR-0087), so a re-fetched rat with new hashes fails
/// here first.
#[test]
fn the_fixture_store_holds_the_rats_clips() {
    let sim = load(1);
    let (r, a) = (rat(&sim), animator(&sim));
    let kit =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("scenes/kit/rat.toml"))
            .unwrap();
    let mut hashes = vec![a.skeleton.clone()];
    for (name, clip) in [("scurry", &r.scurry_clip), ("sniff", &r.sniff_clip)] {
        assert_eq!(clip, name, "the Rat plays the kit's clips by name");
        let hash = a.clip_hash(clip).unwrap();
        assert!(
            kit.contains(&format!("#   {name} (")) && kit.contains(&format!("{name} = \"{hash}\"")),
            "{name}'s hash {hash} isn't the kit's"
        );
        hashes.push(hash.to_string());
    }
    assert_eq!(a.clip, r.scurry_clip, "the prefab plays the scurry first");
    for hash in &hashes {
        let path = Path::new(STORE).join(&hash[..2]).join(hash);
        assert!(
            path.is_file(),
            "{} isn't in the fixture store",
            path.display()
        );
    }
    let files = walk(Path::new(STORE));
    assert_eq!(files, 3, "the fixture store holds only the rat's");
}

fn walk(dir: &Path) -> usize {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(&p)
            } else {
                1
            }
        })
        .sum()
}

/// `alley test` runs the scene twice and diffs the dumps: the rat is
/// deterministic through a run, a sniff and the clips' crossfades.
#[test]
fn alley_test_passes_with_the_rat() {
    let output = Command::cargo_bin("alley")
        .unwrap()
        .args([
            "test",
            "--ticks",
            "300",
            "--assets-dir",
            STORE,
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let test: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(test["status"], "pass");
}
