//! The committed walk, `recordings/walk.toml` (ADR-0091), played headless:
//! W held from standing, the camera turned 45° left by the mouse while
//! walking, then let go. Its held keys and mouse motion reach the
//! third-person controller tick by tick, as the live loop's would, so the
//! walk can be judged and pinned without a window: the gaits it goes
//! through, where it turns, and that a planted foot stays planted through
//! the start, the turn and the stop.
//!
//! The store is the trail's committed heightmap and the fixture store's
//! skeleton and walk, walk_start and walk_stop clips. The idle (1.46 MB,
//! hiker P13) isn't in it, so the walk is followed to the end of its
//! stop, where the idle would begin, and the CLI runs it to tick 300.

use std::path::{Path, PathBuf};

use engine_anim::{Animator, RootMotion};
use engine_cli::recording::Recording;
use engine_controller::{Gait, Locomotion, ThirdPerson, ThirdPersonCamera};
use engine_core::sim::Sim;
use engine_core::{JointPalette, SceneName, Transform};
use glam::{Mat4, Quat, Vec3};

const ROOT: &str = env!("CARGO_MANIFEST_DIR");
const RECORDING: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/recordings/walk.toml");
/// The ticks the mouse turns the camera (100-129) and the hiker comes
/// round after it.
const TURNING: std::ops::Range<u64> = 100..170;
const SKELETON: &str = "e0aa18d348f09dd4dbde645158ab0235855b2d218daa96b0be5437fa98556d08";

/// A store holding the ground's heightmap and the fixture's clips, made
/// once per test binary.
fn store() -> &'static Path {
    static STORE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    STORE.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("hiker-rec-store-{}", std::process::id()));
        let store = engine_assets::AssetStore::new(&dir);
        let png = Path::new(ROOT).join("../trail/assets-src/hillside-height.png");
        engine_assets::import_heightmap(&png, &store).unwrap();
        let fixture = Path::new(ROOT).join("tests/fixtures/store");
        for shard in std::fs::read_dir(fixture).unwrap() {
            let shard = shard.unwrap().path();
            let dest = dir.join(shard.file_name().unwrap());
            std::fs::create_dir_all(&dest).unwrap();
            for blob in std::fs::read_dir(&shard).unwrap() {
                let blob = blob.unwrap().path();
                std::fs::copy(&blob, dest.join(blob.file_name().unwrap())).unwrap();
            }
        }
        dir
    })
}

/// The recording's scene, built as every command builds it.
fn build(recording: &Recording) -> Sim {
    hiker::game()
        .build_sim(recording.source(), recording.seed, store())
        .unwrap_or_else(|e| panic!("{e:?}"))
}

fn the<T: hecs::Component + Clone>(sim: &Sim) -> T {
    let mut q = sim.world.query::<&T>();
    let found: Vec<T> = q.iter().map(|(_, c)| c.clone()).collect();
    assert_eq!(found.len(), 1, "one {}", std::any::type_name::<T>());
    found.into_iter().next().unwrap()
}

fn body(sim: &Sim) -> Vec3 {
    let mut q = sim.world.query::<(&ThirdPerson, &Transform)>();
    q.iter().next().unwrap().1 .1.position
}

/// The hiker's body part: its placement and pose.
fn model(sim: &Sim) -> (Transform, JointPalette) {
    let mut q = sim.world.query::<(&SceneName, &Transform, &JointPalette)>();
    let (_, (_, t, p)) = q
        .iter()
        .find(|(_, (n, ..))| n.0 == "hiker/body")
        .expect("the body part, posed");
    (*t, p.clone())
}

/// Where the model faces on the ground, as a yaw about +Y (it faces +Z
/// unturned).
fn heading(rotation: Quat) -> f32 {
    let f = rotation * Vec3::Z;
    f.x.atan2(f.z)
}

/// The two toes' rest positions and joints (the two lowest joints at
/// rest, besides the ground joint).
fn toe_joints() -> Vec<(usize, Vec3)> {
    let bytes = engine_assets::AssetStore::new(store())
        .get(SKELETON)
        .unwrap();
    let skeleton = engine_assets::skeleton::decode(&bytes).unwrap();
    let rest: Vec<Vec3> = skeleton
        .joints
        .iter()
        .map(|j| {
            Mat4::from_cols_array_2d(&j.inverse_bind_matrix)
                .inverse()
                .w_axis
                .truncate()
        })
        .collect();
    let mut lowest: Vec<usize> = (1..rest.len()).collect();
    lowest.sort_by(|a, b| rest[*a].y.total_cmp(&rest[*b].y));
    lowest[..2].iter().map(|&j| (j, rest[j])).collect()
}

/// The toes in the world and their height over the ground beneath them
/// (with foot IK, a planted toe on a slope sits on the ground rather than
/// at `local.y == 0`).
fn toes(sim: &Sim, joints: &[(usize, Vec3)]) -> Vec<(Vec3, f32)> {
    let (t, palette) = model(sim);
    let place = Mat4::from_scale_rotation_translation(t.scale, t.rotation, t.position);
    let player_entity = sim.world.query::<&ThirdPerson>().iter().next().unwrap().0;
    let physics = sim.resources.required::<engine_physics::PhysicsState>();
    joints
        .iter()
        .map(|&(j, rest)| {
            let local = Mat4::from_cols_array_2d(&palette.matrices[j]).transform_point3(rest);
            let world = place.transform_point3(local);
            let ground_y = physics
                .cast_ray(world + Vec3::Y * 0.6, Vec3::NEG_Y, 2.0, Some(player_entity))
                .unwrap()
                .map_or(t.position.y, |hit| hit.point.y);
            (world, world.y - ground_y)
        })
        .collect()
}

/// The yaw from `from` to `to`, wrapped to (-π, π].
fn turn(from: f32, to: f32) -> f32 {
    let d = (to - from).rem_euclid(std::f32::consts::TAU);
    if d > std::f32::consts::PI {
        d - std::f32::consts::TAU
    } else {
        d
    }
}

/// Start, walk, turn, stop: the gaits in order, the camera turned by the
/// recording's 675 counts and the hiker turned after it, and how fast a
/// planted toe slides, walking straight and in the turn.
#[test]
fn the_recorded_walk_starts_turns_and_stops_with_its_feet_planted() {
    let recording = Recording::load(Path::new(RECORDING)).unwrap();
    let inputs = recording.track();
    let mut sim = build(&recording);
    let joints = toe_joints();
    let camera_yaw = the::<ThirdPersonCamera>(&sim).yaw;
    let facing = the::<ThirdPerson>(&sim).facing;

    let mut gaits = vec![];
    let mut before: Vec<Vec<(Vec3, f32)>> = Vec::new();
    // The fastest a planted toe moved, m/s, and when: turning, and not.
    let (mut straight, mut turning) = ((0.0f32, 0), (0.0f32, 0));
    let mut heading_before_turn = None;
    let mut stop_from = None;
    while sim.tick < recording.ticks {
        let tick = sim.tick;
        sim.resources.insert(inputs.input(tick));
        sim.step().unwrap();
        let gait = the::<Locomotion>(&sim).gait;
        if gaits.last() != Some(&gait) {
            gaits.push(gait);
            if gait == Gait::WalkStop {
                stop_from = Some(body(&sim));
            }
        }
        if tick == 99 {
            heading_before_turn = Some(heading(model(&sim).0.rotation));
        }
        let now = toes(&sim, &joints);
        if let [last, earlier] = before.as_slice() {
            // Down this tick and the two before: planted.
            for i in 0..2 {
                let ((p, h), (q, was), (_, first)) = (now[i], last[i], earlier[i]);
                if h < 0.009 && was < 0.009 && first < 0.009 {
                    let speed = (p - q).with_y(0.0).length() * 60.0;
                    let worst = if TURNING.contains(&tick) {
                        &mut turning
                    } else {
                        &mut straight
                    };
                    if speed > worst.0 {
                        *worst = (speed, tick);
                    }
                }
            }
        }
        before.insert(0, now);
        before.truncate(2);
        // The stop's end is where the idle (not in the fixture) begins.
        if gait == Gait::WalkStop && the::<Animator>(&sim).time >= 2.0 {
            break;
        }
    }
    assert_eq!(
        gaits,
        [Gait::WalkStart, Gait::Walk, Gait::WalkStop],
        "start, walk (through the turn), stop"
    );
    // Starting, walking straight and stopping, a planted toe moves no
    // faster than the clips roll it (0.25 m/s measured).
    assert!(
        straight.0 < 0.3,
        "a planted toe slid at {} m/s at tick {}",
        straight.0,
        straight.1
    );
    // Turning while walking, the model is spun about its origin at the
    // body's turn rate with a foot down, which swings that foot round:
    // 0.41 m/s measured (hiker P21). Pinned so it can only get better.
    assert!(
        turning.0 < 0.48,
        "a planted toe slid at {} m/s at tick {} in the turn",
        turning.0,
        turning.1
    );

    // The camera turned left by exactly the recording's motion: 30 ticks
    // of -22.5 counts at 0.066° a count.
    let turned = the::<ThirdPersonCamera>(&sim).yaw - camera_yaw;
    let want = 675.0 * 0.022_f32.to_radians() * 3.0;
    assert!((turned - want).abs() < 1e-4, "camera turned {turned}");
    // And the hiker after it: facing the camera's new way, 45° left of
    // where it walked before the turn.
    let facing_turn = turn(facing, the::<ThirdPerson>(&sim).facing);
    assert!(
        (facing_turn - want).abs() < 0.02,
        "body turned {facing_turn}"
    );
    let walked = turn(
        heading_before_turn.unwrap(),
        heading(model(&sim).0.rotation),
    );
    assert!((walked - want).abs() < 0.05, "model turned {walked}");

    // The stop carried it on from where it began in step, and it ends at
    // rest.
    let stopped = (body(&sim) - stop_from.unwrap()).with_y(0.0).length();
    assert!(
        (0.3..1.4).contains(&stopped),
        "the stop covered {stopped} m"
    );
    let motion = the::<RootMotion>(&sim);
    assert!(
        motion.translation.length() < 1e-3,
        "still moving: {motion:?}"
    );
}

/// The CLI and MCP take the same recording: `hiker test --recording`
/// runs it twice and the two worlds are the same, and `inspect` at a tick
/// is where the Rust run above is at that tick.
#[test]
fn the_cli_replays_the_recorded_walk_deterministically() {
    let store = store().to_str().unwrap();
    let output = assert_cmd::Command::cargo_bin("hiker")
        .unwrap()
        .args(["test", "--recording", RECORDING, "--ticks", "300"])
        .args(["--assets-dir", store, "--format", "json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let passed: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(passed["status"], "pass");
    assert_eq!(passed["recording"], RECORDING);
    assert_eq!(passed["ticks"], 300);

    let recording = Recording::load(Path::new(RECORDING)).unwrap();
    let mut sim = build(&recording);
    for tick in 0..300 {
        sim.resources.insert(recording.track().input(tick));
        sim.step().unwrap();
    }
    let player = passed["world"]["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["components"]["SceneName"] == "player")
        .unwrap();
    let p = &player["components"]["Transform"]["position"];
    let at = Vec3::new(
        p[0].as_f64().unwrap() as f32,
        p[1].as_f64().unwrap() as f32,
        p[2].as_f64().unwrap() as f32,
    );
    assert_eq!(at, body(&sim), "the CLI's walk is the Rust one");
}
