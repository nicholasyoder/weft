//! Turning on the spot by Rocketbox's own turn clips (ADR-0096), in the
//! real scene on the trail, over a store of its committed heightmap and
//! the fixture store's skeleton and clips (ADR-0097). The engine's own
//! turns, over made-up clips, are `crates/engine-controller/tests/turns.rs`.

use std::path::{Path, PathBuf};

use engine_anim::StateMachine;
use engine_controller::{ThirdPerson, ThirdPersonCamera};
use engine_core::sim::Sim;
use engine_core::{Input, JointPalette, KeyCode, MouseDelta, Transform};
use glam::{Mat4, Vec3};

const ROOT: &str = env!("CARGO_MANIFEST_DIR");
/// The scene's `FootIk` toes (left, right).
const TOES: [usize; 2] = [12, 13];

/// A store holding the ground's heightmap and the fixture's clips, made
/// once per test binary.
fn store() -> &'static Path {
    static STORE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    STORE.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("hiker-turns-store-{}", std::process::id()));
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

fn build() -> Sim {
    let scene = Path::new(ROOT).join("scenes/hiker.toml");
    hiker::game()
        .build_sim(engine_cli::SimSource::Scene(scene), 1, store())
        .unwrap_or_else(|e| panic!("{e:?}"))
}

fn the<T: hecs::Component + Clone>(sim: &Sim) -> T {
    let mut q = sim.world.query::<&T>();
    let found = q.iter().next().unwrap().1.clone();
    found
}

/// Degrees from `from` to `to`, the short way.
fn degrees(from: f32, to: f32) -> f32 {
    (to - from + 180f32.to_radians())
        .rem_euclid(360f32.to_radians())
        .to_degrees()
        - 180.0
}

/// The toes in the world, and their height over the ground under them.
fn toes(sim: &Sim) -> [(Vec3, f32); 2] {
    let mut q = sim
        .world
        .query::<(&StateMachine, &Transform, &JointPalette)>();
    let (_, (_, t, palette)) = q.iter().next().unwrap();
    let store = engine_assets::AssetStore::new(store());
    let skeleton = the::<engine_anim::Animator>(sim).skeleton;
    thread_local!(static REST: std::cell::OnceCell<[Vec3; 2]> = const { std::cell::OnceCell::new() });
    let rest = REST.with(|rest| {
        *rest.get_or_init(|| {
            let s = engine_assets::skeleton::decode(&store.get(&skeleton).unwrap()).unwrap();
            TOES.map(|j| {
                Mat4::from_cols_array_2d(&s.joints[j].inverse_bind_matrix)
                    .inverse()
                    .w_axis
                    .truncate()
            })
        })
    });
    let place = Mat4::from_scale_rotation_translation(t.scale, t.rotation, t.position);
    let body = sim.world.query::<&ThirdPerson>().iter().next().unwrap().0;
    let physics = sim.resources.required::<engine_physics::PhysicsState>();
    [0, 1].map(|i| {
        let toe = (place * Mat4::from_cols_array_2d(&palette.matrices[TOES[i]]))
            .transform_point3(rest[i]);
        let ground = physics
            .cast_ray(toe + Vec3::Y * 0.6, Vec3::NEG_Y, 2.0, Some(body))
            .unwrap()
            .map_or(t.position.y, |hit| hit.point.y);
        (toe, toe.y - ground)
    })
}

struct Played {
    gaits: Vec<(String, u64)>,
    /// How far off the camera it faces at the end, degrees.
    off: f32,
    /// How far round it came, degrees.
    turned: f32,
    /// How far the body went, metres, and the fastest in a tick, m/s.
    moved: f32,
    fastest: f32,
    /// The most a toe moved in a tick at all, m/s (a pop shows here).
    toe: f32,
    /// The most a planted toe slid over the ground, m/s: down this tick
    /// and the two before, as `recording.rs` has it.
    planted: f32,
    /// The most it turned in a tick, degrees a second.
    rate: f32,
}

/// Swings the camera `degrees` left over `sweep` ticks from tick 30, with
/// `keys(tick)` held, for `ticks` ticks.
fn play(swing: f32, sweep: u64, ticks: u64, keys: impl Fn(u64) -> Vec<KeyCode>) -> Played {
    let mut sim = build();
    let mut played = Played {
        gaits: vec![],
        off: 0.0,
        turned: 0.0,
        moved: 0.0,
        fastest: 0.0,
        toe: 0.0,
        planted: 0.0,
        rate: 0.0,
    };
    let counts = swing.to_radians() / the::<ThirdPersonCamera>(&sim).mouse_sensitivity;
    let place = |sim: &Sim| {
        let mut q = sim.world.query::<(&ThirdPerson, &Transform)>();
        let at = q.iter().next().unwrap().1 .1.position;
        at
    };
    let from = place(&sim);
    let mut before: Vec<[(Vec3, f32); 2]> = vec![];
    while sim.tick < ticks {
        let tick = sim.tick;
        let mut input = Input::default();
        for key in keys(tick) {
            input.set_held(key, true);
        }
        if (30..30 + sweep).contains(&tick) {
            input.set_mouse_delta(MouseDelta {
                dx: -counts / sweep as f32,
                dy: 0.0,
            });
        }
        sim.resources.insert(input);
        let (was, facing) = (place(&sim), the::<ThirdPerson>(&sim).facing);
        sim.step().unwrap();
        let gait = the::<StateMachine>(&sim).state;
        if played.gaits.last().map(|g| &g.0) != Some(&gait) {
            played.gaits.push((gait, tick));
        }
        let turn = degrees(facing, the::<ThirdPerson>(&sim).facing);
        played.turned += turn;
        played.rate = played.rate.max(turn.abs() * 60.0);
        let speed = (place(&sim) - was).with_y(0.0).length() * 60.0;
        played.fastest = played.fastest.max(speed);
        let now = toes(&sim);
        for i in 0..2 {
            if let Some(last) = before.first() {
                let step = (now[i].0 - last[i].0) * 60.0;
                played.toe = played.toe.max(step.length());
                if before.len() == 2
                    && [&now, &before[0], &before[1]]
                        .iter()
                        .all(|t| t[i].1 < 0.009)
                {
                    played.planted = played.planted.max(step.with_y(0.0).length());
                }
            }
        }
        before.insert(0, now);
        before.truncate(2);
    }
    played.off = degrees(
        the::<ThirdPerson>(&sim).facing,
        the::<ThirdPersonCamera>(&sim).yaw,
    );
    played.moved = (place(&sim) - from).with_y(0.0).length();
    played
}

/// The fastest a planted toe slides in the clip as authored, m/s, and
/// when: sampled on its own at 60 Hz, over its own floor.
fn authored(clip: &str) -> (f32, f32) {
    let animator = the::<engine_anim::Animator>(&build());
    let store = engine_assets::AssetStore::new(store());
    let skeleton =
        engine_assets::skeleton::decode(&store.get(&animator.skeleton).unwrap()).unwrap();
    let clip =
        engine_assets::animation::decode(&store.get(&animator.clips[clip]).unwrap()).unwrap();
    let rest = TOES.map(|j| {
        Mat4::from_cols_array_2d(&skeleton.joints[j].inverse_bind_matrix)
            .inverse()
            .w_axis
            .truncate()
    });
    let mut worst = (0.0f32, 0.0);
    let mut before: Vec<[Vec3; 2]> = vec![];
    for tick in 0..(clip.duration * 60.0) as u32 {
        let time = tick as f32 / 60.0;
        let palette = engine_anim::sampling::sample(&skeleton, &clip, time);
        let now = [0, 1].map(|i| palette[TOES[i]].transform_point3(rest[i]));
        for i in 0..2 {
            let down = |t: &[Vec3; 2]| t[i].y < 0.009;
            if before.len() == 2 && down(&now) && before.iter().all(down) {
                let speed = (now[i] - before[0][i]).with_y(0.0).length() * 60.0;
                if speed > worst.0 {
                    worst = (speed, time);
                }
            }
        }
        before.insert(0, now);
        before.truncate(2);
    }
    worst
}

#[test]
fn rocketboxs_turn_clips_turn_the_hiker_on_the_spot() {
    std::thread::scope(|threads| {
        for (swing, want) in [
            (90.0, "turn_left_90"),
            (-90.0, "turn_right_90"),
            (180.0 - 1.0, "turn_left_180"),
            (-179.0, "turn_right_180"),
            (65.0, "turn_left_90"),
            (-130.0, "turn_right_90"),
            (140.0, "turn_left_180"),
        ] {
            threads.spawn(move || {
                let p = play(swing, 10, 230, |_| vec![]);
                eprintln!(
                    "swing {swing}: {:?} turned {:.2} off {:.3} moved {:.3} m, body {:.2} toe {:.2} planted {:.2} m/s, {:.0} deg/s",
                    p.gaits, p.turned, p.off, p.moved, p.fastest, p.toe, p.planted, p.rate
                );
                let gaits: Vec<String> = p.gaits.iter().map(|g| g.0.clone()).collect();
                assert_eq!(gaits, ["idle", want, "idle"], "{swing}");
                assert!(p.off.abs() < 1.0, "{swing}: {} degrees off", p.off);
                assert!((p.turned - swing).abs() < 1.0, "{swing}: {}", p.turned);
                assert!(p.moved < 0.1, "{swing}: moved {} m", p.moved);
                // Its feet do what the clip's do, blended and scaled: the
                // left turns' stepping toe skims the ground as authored.
                let (own, at) = authored(want);
                eprintln!("  {want} as authored: planted {own:.2} m/s at {at:.2} s");
                assert!(p.planted < own + 0.15, "{swing}: {} m/s", p.planted);
            });
        }
        // Under the threshold, it stays as it is; asked to go, at once or
        // mid-turn, the walk takes over and faces its way.
        for (swing, walk_from, want) in [
            (50.0, None, vec!["idle"]),
            (
                90.0,
                Some(45),
                vec!["idle", "turn_left_120_to_walk", "move"],
            ),
            (
                90.0,
                Some(90),
                vec![
                    "idle",
                    "turn_left_90",
                    "idle",
                    "turn_left_60_to_walk",
                    "move",
                ],
            ),
        ] {
            threads.spawn(move || {
                let p = play(swing, 10, 230, |t| match walk_from {
                    Some(from) if t >= from => vec![KeyCode::W],
                    _ => vec![],
                });
                let gaits: Vec<String> = p.gaits.iter().map(|g| g.0.clone()).collect();
                assert_eq!(gaits, want, "{swing}, walking from {walk_from:?}");
                let off = if walk_from.is_some() { 0.0 } else { swing };
                assert!((p.off - off).abs() < 0.5, "{} degrees off", p.off);
            });
        }
        // Asked to go another way from standing, it turns into the walk by
        // the clip nearest the angle (hiker P24), its feet planted as the
        // clip has them, and comes out walking that way.
        for (swing, want) in [
            (45.0, "turn_left_60_to_walk"),
            (-45.0, "turn_right_60_to_walk"),
            (-80.0, "turn_right_60_to_walk"),
            (110.0, "turn_left_120_to_walk"),
            (-120.0, "turn_right_120_to_walk"),
            (175.0, "turn_left_180_to_walk"),
            (-175.0, "turn_right_180_to_walk"),
        ] {
            threads.spawn(move || {
                let p = play(swing, 5, 230, |t| match t {
                    36.. => vec![KeyCode::W],
                    _ => vec![],
                });
                let (own, at) = authored(want);
                eprintln!(
                    "off at {swing}: {:?} turned {:.2} off {:.3}, body {:.2} toe {:.2} planted {:.2} m/s ({own:.2} at {at:.2} s authored), {:.0} deg/s",
                    p.gaits, p.turned, p.off, p.fastest, p.toe, p.planted, p.rate
                );
                let gaits: Vec<String> = p.gaits.iter().map(|g| g.0.clone()).collect();
                assert_eq!(gaits, ["idle", want, "move"], "{swing}");
                assert!(p.off.abs() < 1.0, "{swing}: {} degrees off", p.off);
                assert!((p.turned - swing).abs() < 1.0, "{swing}: {}", p.turned);
                assert!(p.planted < own + 0.2, "{swing}: {} m/s", p.planted);
            });
        }
        // Turned right round while walking, the body goes round the foot
        // it's on: quickly, but no lurch, and the foot stays.
        for flip in [150, 160, 170, 180] {
            threads.spawn(move || {
                let p = play(0.0, 10, 230, |t| {
                    vec![if t < flip { KeyCode::W } else { KeyCode::S }]
                });
                eprintln!(
                    "W to S at {flip}: body {:.2} planted {:.2} m/s",
                    p.fastest, p.planted
                );
                assert!(p.fastest < 3.2, "the body went {} m/s", p.fastest);
                assert!(p.planted < 0.6, "a planted toe slid {} m/s", p.planted);
            });
        }
    });
}
