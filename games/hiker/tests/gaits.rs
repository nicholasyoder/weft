//! The hiker's state machine (ADR-0100) in the real scene on the trail:
//! walk and run in one stride, jumps with the legs let go of the ground,
//! and each foot heard as it comes down.

use std::path::{Path, PathBuf};

use engine_anim::{AnimationEvents, Animator, FootIk, StateMachine};
use engine_controller::ThirdPerson;
use engine_core::sim::Sim;
use engine_core::{Input, JointPalette, KeyCode, Transform};
use glam::{Mat4, Vec3};

const ROOT: &str = env!("CARGO_MANIFEST_DIR");
/// The scene's `FootIk` toes (left, right).
const TOES: [usize; 2] = [12, 13];

/// A store holding the ground's heightmap and the fixture's clips, made
/// once per test binary.
fn store() -> &'static Path {
    static STORE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    STORE.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("hiker-gaits-store-{}", std::process::id()));
        let store = engine_assets::AssetStore::new(&dir);
        let png = Path::new(ROOT).join("../trail/assets-src/hillside-height.png");
        engine_assets::import_heightmap(&png, &store).unwrap();
        for shard in std::fs::read_dir(Path::new(ROOT).join("tests/fixtures/store")).unwrap() {
            for blob in std::fs::read_dir(shard.unwrap().path()).unwrap() {
                store
                    .put(&std::fs::read(blob.unwrap().path()).unwrap())
                    .unwrap();
            }
        }
        dir
    })
}

fn the<T: hecs::Component + Clone>(sim: &Sim) -> T {
    let mut q = sim.world.query::<&T>();
    let found = q.iter().next().unwrap().1.clone();
    found
}

fn body(sim: &Sim) -> Vec3 {
    let mut q = sim.world.query::<(&ThirdPerson, &Transform)>();
    let at = q.iter().next().unwrap().1 .1.position;
    at
}

/// The toes in the world, and their height over the ground under them.
fn toes(sim: &Sim) -> [(Vec3, f32); 2] {
    static REST: std::sync::OnceLock<[Vec3; 2]> = std::sync::OnceLock::new();
    let rest = REST.get_or_init(|| {
        let hash = the::<Animator>(sim).skeleton;
        let bytes = engine_assets::AssetStore::new(store()).get(&hash).unwrap();
        let skeleton = engine_assets::skeleton::decode(&bytes).unwrap();
        TOES.map(|j| {
            Mat4::from_cols_array_2d(&skeleton.joints[j].inverse_bind_matrix)
                .inverse()
                .w_axis
                .truncate()
        })
    });
    let mut q = sim
        .world
        .query::<(&StateMachine, &Transform, &JointPalette)>();
    let (_, (_, t, palette)) = q.iter().next().unwrap();
    let place = Mat4::from_scale_rotation_translation(t.scale, t.rotation, t.position);
    let body = sim.world.query::<&ThirdPerson>().iter().next().unwrap().0;
    let physics = sim.resources.required::<engine_physics::PhysicsState>();
    [0, 1].map(|i| {
        let toe = (place * Mat4::from_cols_array_2d(&palette.matrices[TOES[i]]))
            .transform_point3(rest[i]);
        let ground = physics
            .cast_ray(toe + Vec3::Y * 0.6, Vec3::NEG_Y, 4.0, Some(body))
            .unwrap()
            .map_or(t.position.y, |hit| hit.point.y);
        (toe, toe.y - ground)
    })
}

/// What a tick looked like.
struct Tick {
    state: String,
    phase: f32,
    airborne: bool,
    let_go: f32,
    at: Vec3,
    toes: [(Vec3, f32); 2],
    /// How fast a planted toe slid, m/s: down this tick and the two before.
    planted: f32,
    fired: Vec<String>,
}

fn play(ticks: u64, keys: impl Fn(u64) -> Vec<KeyCode>) -> Vec<Tick> {
    let scene = Path::new(ROOT).join("scenes/hiker.toml");
    let mut sim = hiker::game()
        .build_sim(engine_cli::SimSource::Scene(scene), 1, store())
        .unwrap_or_else(|e| panic!("{e:?}"));
    let mut out: Vec<Tick> = vec![];
    for tick in 0..ticks {
        let mut input = Input::default();
        for key in keys(tick) {
            input.set_held(key, true);
        }
        sim.resources.insert(input);
        sim.step().unwrap();
        let machine = the::<StateMachine>(&sim);
        let ik = the::<FootIk>(&sim);
        let toes = toes(&sim);
        let mut planted = 0.0f32;
        if let [.., earlier, last] = out.as_slice() {
            for i in 0..2 {
                if [&toes, &last.toes, &earlier.toes]
                    .iter()
                    .all(|t| t[i].1 < 0.009)
                {
                    let step = (toes[i].0 - last.toes[i].0).with_y(0.0).length();
                    planted = planted.max(step * 60.0);
                }
            }
        }
        let fired = the::<AnimationEvents>(&sim).fired;
        out.push(Tick {
            phase: machine.playing.last().unwrap().phase,
            state: machine.state,
            airborne: ik.airborne,
            let_go: ik.let_go,
            at: body(&sim),
            toes,
            planted,
            fired: fired.into_iter().map(|f| f.name).collect(),
        });
    }
    out
}

/// The states gone through, in order.
fn states(ticks: &[Tick]) -> Vec<&str> {
    let mut states: Vec<&str> = ticks.iter().map(|t| t.state.as_str()).collect();
    states.dedup();
    states
}

/// Shift held and let go while walking: one state throughout, the stride
/// never lost, a planted toe sliding no more than the run's own push-off
/// (0.5 m/s), and every step heard once, left and right in turn, with
/// that foot down.
#[test]
fn walking_into_a_run_and_back_keeps_its_stride() {
    std::thread::scope(|threads| {
        // Shift from four places in the stride.
        for from in [150usize, 166, 182, 198] {
            threads.spawn(move || {
                let ticks = play(450, |t| match t {
                    t if (from..from + 150).contains(&(t as usize)) => {
                        vec![KeyCode::W, KeyCode::LeftShift]
                    }
                    _ => vec![KeyCode::W],
                });
                assert_eq!(states(&ticks), ["idle", "walk_start", "move"]);
                let begun = ticks.iter().position(|t| t.state == "move").unwrap() + 1;
                let mut planted = 0.0f32;
                for w in ticks[begun..].windows(2) {
                    let step = (w[1].phase - w[0].phase).rem_euclid(1.0);
                    assert!(step > 0.005 && step < 0.03, "a stride jumped by {step}");
                    planted = planted.max(w[1].planted);
                }
                eprintln!("shift at {from}: planted {planted:.2} m/s");
                assert!(planted < 0.75, "a planted toe slid {planted} m/s");
                // At a run by then: 3.07 m/s.
                let ran = (ticks[from + 140].at - ticks[from + 95].at).with_y(0.0);
                let speed = ran.length() * 60.0 / 45.0;
                assert!((2.7..3.4).contains(&speed), "ran at {speed} m/s");

                let steps: Vec<(usize, &String)> = ticks
                    .iter()
                    .enumerate()
                    .flat_map(|(t, tick)| tick.fired.iter().map(move |f| (t, f)))
                    .collect();
                assert!(steps.len() >= 14, "{steps:?}");
                for w in steps.windows(2) {
                    assert_ne!(w[0].1, w[1].1, "{w:?}");
                    let apart = w[1].0 - w[0].0;
                    assert!((15..42).contains(&apart), "{w:?}");
                }
                for (t, name) in steps {
                    let foot = usize::from(name == "foot_down_right");
                    let height = ticks[t].toes[foot].1;
                    // A run's lands flat from a swing, a mix's a little early.
                    assert!(height < 0.12, "{name} at {t}, its toe {height} m up");
                }
            });
        }
    });
}

/// A jump, standing, walking and running: into the air the tick it leaves
/// the ground, the legs let go of it within 0.15 s, not a step heard, no
/// toe left behind or through the ground, on at the speed it left with, and
/// back to what it was doing as it lands.
#[test]
fn a_jump_lets_the_legs_go_and_lands_on_them() {
    std::thread::scope(|threads| {
        for (name, held, after) in [
            ("standing", vec![], "idle"),
            ("walking", vec![KeyCode::W], "move"),
            ("running", vec![KeyCode::W, KeyCode::LeftShift], "move"),
        ] {
            threads.spawn(move || {
                let ticks = play(260, |t| {
                    let mut keys = held.clone();
                    if (130..135).contains(&t) {
                        keys.push(KeyCode::Space);
                    }
                    keys
                });
                let states = states(&ticks);
                assert_eq!(
                    &states[states.len() - 2..],
                    ["air", after],
                    "{name}: {states:?}"
                );
                let up = ticks.iter().position(|t| t.airborne).unwrap();
                let down = up + ticks[up..].iter().position(|t| !t.airborne).unwrap();
                eprintln!("{name}: up {up} down {down}");
                assert!((130..=131).contains(&up) && (24..45).contains(&(down - up)));
                assert!(ticks[up..down].iter().all(|t| t.state == "air"));
                assert!(ticks[..up]
                    .iter()
                    .chain(&ticks[down + 1..])
                    .all(|t| t.state != "air"));
                assert!((ticks[up + 9].let_go - 1.0).abs() < 1e-3);
                assert_eq!(ticks[down + 10].let_go, 0.0);
                assert!(ticks[up..down].iter().all(|t| t.fired.is_empty()), "{name}");
                let top = &ticks[(up + down) / 2];
                assert!(top.toes.iter().all(|t| t.1 > 0.2), "{name}: {:?}", top.toes);
                for t in &ticks[up..down + 30] {
                    assert!(t.toes.iter().all(|t| t.1 > -0.04), "{name}: {:?}", t.toes);
                }
                // Over the ground at the speed it had, up or down the slope.
                let speed = |a: usize, b: usize| {
                    (ticks[b].at - ticks[a].at).with_y(0.0).length() * 60.0 / (b - a) as f32
                };
                let (before, flying) = (speed(up - 46, up - 1), speed(up + 2, down - 2));
                assert!((flying - before).abs() < 0.35, "{name}: {before}, {flying}");
            });
        }
    });
}
