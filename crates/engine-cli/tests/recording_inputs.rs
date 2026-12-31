//! Input in recordings (ADR-0091): a recording's held keys and mouse
//! motion drive every batch command, tick by tick, through the stock
//! `engine` binary: the first-person controller walks and turns, a script
//! reads the keys, and the motion of a tick is that tick's alone.

use assert_cmd::Command;
use serde_json::Value;

const WALK: &str = "tests/fixtures/recordings/walk.toml";
const TURN_AT_ONCE: &str = "tests/fixtures/recordings/turn_at_once.toml";
const KEYS: &str = "tests/fixtures/recordings/reads_key_held.json";
const SCENARIO: &str = "tests/fixtures/recordings/scenario.toml";
const SCENE: &str = "tests/fixtures/scenes/first_person.toml";

/// The stock `engine`, or for a scene with the testbed's own components
/// (`Position`) the testbed's binary.
fn engine(args: &[&str]) -> std::process::Output {
    let bin = if args.contains(&KEYS) {
        "engine-testbed"
    } else {
        "engine"
    };
    Command::cargo_bin(bin)
        .unwrap()
        .args(args)
        .args(["--format", "json"])
        .output()
        .unwrap()
}

fn ok(args: &[&str]) -> Value {
    let output = engine(args);
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn error(args: &[&str]) -> Value {
    let output = engine(args);
    assert!(!output.status.success(), "{args:?} succeeded");
    let value: Value = serde_json::from_slice(&output.stderr).unwrap();
    value["error"].clone()
}

fn components<'a>(world: &'a Value, name: &str) -> &'a Value {
    &world["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["components"]["SceneName"] == name)
        .unwrap_or_else(|| panic!("no entity '{name}'"))["components"]
}

fn position(world: &Value, name: &str) -> [f64; 3] {
    let p = &components(world, name)["Transform"]["position"];
    [0, 1, 2].map(|i| p[i].as_f64().unwrap())
}

fn yaw(world: &Value) -> f64 {
    components(world, "player")["FirstPerson"]["yaw"]
        .as_f64()
        .unwrap()
}

#[test]
fn a_recording_walks_and_turns_the_player() {
    let still = ok(&["run", SCENE, "--ticks", "90"]);
    let walked = ok(&["run", "--recording", WALK]);
    assert_eq!(walked["recording"], WALK);
    assert!(
        walked["scene"]
            .as_str()
            .unwrap()
            .ends_with("recordings/../scenes/first_person.toml"),
        "the scene is against the recording's directory: {}",
        walked["scene"]
    );
    assert_eq!(
        (walked["seed"].clone(), walked["ticks"].clone()),
        (1.into(), 90.into())
    );
    let (from, to) = (
        position(&still["world"], "player"),
        position(&walked["world"], "player"),
    );
    let moved = ((to[0] - from[0]).powi(2) + (to[2] - from[2]).powi(2)).sqrt();
    assert!(moved > 0.5, "walked {moved} m");
    // Turned right (mouse +x): the yaw went down, by 200 counts' worth.
    let turned = yaw(&still["world"]) - yaw(&walked["world"]);
    let per_count = 0.022_f64.to_radians() * 3.0;
    assert!((turned - 200.0 * per_count).abs() < 1e-3, "turned {turned}");
    // And it let go at tick 70: by tick 90 it has stopped.
    let velocity = &components(&walked["world"], "player")["FirstPerson"]["velocity"];
    assert_eq!(velocity, &serde_json::json!([0.0, 0.0]), "{velocity}");
}

/// Mouse motion is each tick's own, never repeated: ten ticks of 20
/// counts turn exactly as far as one tick of 200.
#[test]
fn each_ticks_motion_is_its_own() {
    let spread = ok(&["inspect", "--recording", WALK]);
    let at_once = ok(&["inspect", "--recording", TURN_AT_ONCE]);
    assert!((yaw(&spread) - yaw(&at_once)).abs() < 1e-5);
    // Before the turn (tick 40), the two are the same world.
    let a = ok(&["inspect", "--recording", WALK, "--ticks", "40"]);
    let b = ok(&["inspect", "--recording", TURN_AT_ONCE, "--ticks", "40"]);
    assert_eq!(a, b);
    let a = ok(&["inspect", "--recording", WALK, "--ticks", "41"]);
    let b = ok(&["inspect", "--recording", TURN_AT_ONCE, "--ticks", "41"]);
    assert_ne!(yaw(&a), yaw(&b));
}

/// `--ticks` replaces the recording's, past its end too (holding nothing),
/// and `--seed` its seed.
#[test]
fn seed_and_ticks_replace_the_recordings() {
    let at_45 = ok(&["inspect", "--recording", WALK, "--ticks", "45"]);
    assert_eq!(at_45["tick"], 45);
    let replayed = ok(&["replay", WALK]);
    assert_eq!(replayed["world"]["tick"], 90);
    let longer = ok(&["run", "--recording", WALK, "--ticks", "120", "--seed", "3"]);
    assert_eq!(
        (longer["ticks"].clone(), longer["seed"].clone()),
        (120.into(), 3.into())
    );
    assert_eq!(longer["world"]["seed"], 3);
    assert!((yaw(&longer["world"]) - yaw(&replayed["world"])).abs() < 1e-6);
}

/// Scripts get the tick's input too, and a tick no entry covers holds
/// nothing: W is held for ticks 2 and 3 only.
#[test]
fn scripts_read_the_recordings_keys_tick_by_tick() {
    let replayed = ok(&["replay", KEYS]);
    let xs: Vec<f64> = replayed["snapshots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|world| {
            components(world, "input-reader")["Position"]["x"]
                .as_f64()
                .unwrap()
        })
        .collect();
    // Snapshot n is after n + 1 ticks: ticks 0..=5.
    assert_eq!(xs, [0.0, 0.0, 1.0, 1.0, 0.0, 0.0]);
}

#[test]
fn test_render_and_mix_take_a_recording() {
    let passed = ok(&["test", "--recording", WALK]);
    assert_eq!(passed["status"], "pass");
    assert_eq!(passed["recording"], WALK);
    assert_eq!(passed["ticks"], 90);
    let walked = ok(&["run", "--recording", WALK]);
    assert_eq!(passed["world"], walked["world"]);

    let dir = std::env::temp_dir().join(format!("engine-cli-rec-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let png = dir.join("walk.png");
    let rendered = ok(&[
        "render",
        "--recording",
        WALK,
        "--to",
        png.to_str().unwrap(),
        "--width",
        "16",
        "--height",
        "16",
        "--ticks",
        "50",
        "--no-gpu-times",
    ]);
    assert_eq!(rendered["recording"], WALK);
    assert!(png.exists());
    let wav = dir.join("walk.wav");
    let mixed = ok(&["mix", "--recording", WALK, "--to", wav.to_str().unwrap()]);
    assert_eq!(
        (mixed["recording"].clone(), mixed["ticks"].clone()),
        (WALK.into(), 90.into())
    );
    assert!(wav.exists());
    std::fs::remove_dir_all(&dir).ok();
    // Without a recording, no `recording` key.
    let plain = ok(&["run", SCENE, "--ticks", "2"]);
    assert!(plain.get("recording").is_none(), "{plain}");
}

#[test]
fn recording_errors_are_structured() {
    // A scenario recording is fine for test and inspect, not for run.
    assert_eq!(ok(&["test", "--recording", SCENARIO])["status"], "pass");
    let e = error(&["run", "--recording", SCENARIO]);
    assert_eq!(e["code"], "RECORDING_INVALID_SOURCE", "{e}");
    assert_eq!(e["context"]["scenario"], "basic");
    // A scene and a recording both is a usage error on the command line.
    let e = error(&["run", SCENE, "--recording", WALK]);
    assert_eq!(e["code"], "INVALID_ARGS", "{e}");
    let e = error(&["test", "--scenario", "basic", "--recording", WALK]);
    assert_eq!(e["code"], "INVALID_ARGS", "{e}");
    // Neither is too, for the stock engine with no default scene.
    let e = error(&["render", "--to", "x.png"]);
    assert_eq!(e["code"], "INVALID_ARGS", "{e}");
    let e = error(&["run", "--recording", WALK, "--ticks", "0"]);
    assert_eq!(e["code"], "INVALID_TICKS", "{e}");

    let dir = std::env::temp_dir().join(format!("engine-cli-rec-bad-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let bad = dir.join("bad.toml");
    std::fs::write(
        &bad,
        "version = 1\nscenario = \"basic\"\nseed = 1\nticks = 10\n\
         [[inputs]]\nat = 2\nhold = [\"W\", \"Shift\"]\n",
    )
    .unwrap();
    let e = error(&["inspect", "--recording", bad.to_str().unwrap()]);
    assert_eq!(e["code"], "RECORDING_UNKNOWN_INPUT", "{e}");
    assert_eq!(e["context"]["field"], "inputs[0].hold");
    assert_eq!(e["context"]["name"], "Shift");
    std::fs::write(
        &bad,
        "version = 1\nscenario = \"basic\"\nseed = 1\nticks = 10\n\
         [[inputs]]\nat = 8\nfor = 5\nhold = [\"W\"]\n",
    )
    .unwrap();
    let e = error(&["replay", bad.to_str().unwrap()]);
    assert_eq!(e["code"], "RECORDING_INVALID", "{e}");
    assert_eq!(e["context"]["field"], "inputs[0].at");
    std::fs::write(
        &bad,
        "version = 1\nscenario = \"basic\"\nseed = 1\nticks = 10\nfps = 60\n",
    )
    .unwrap();
    let e = error(&["replay", bad.to_str().unwrap()]);
    assert_eq!(e["code"], "RECORDING_PARSE_ERROR", "{e}");
    assert_eq!(e["context"]["line"], 5, "{e}");
    std::fs::remove_dir_all(&dir).ok();
}

/// The CLI prints snapshots as they're taken, never holding them all; what
/// it prints is byte for byte the whole answer `weft_replay` gives.
#[test]
fn a_replay_prints_as_it_goes_what_the_whole_answer_would() {
    use engine_cli::ops::{ReplayRequest, Response};
    let every = std::env::temp_dir().join(format!("weft_every_{}.toml", std::process::id()));
    std::fs::write(
        &every,
        "version = 1\nscenario = \"basic\"\nseed = 1\nticks = 7\ndump_every = 3\n",
    )
    .unwrap();
    for recording in [every.to_str().unwrap(), SCENARIO] {
        let output = engine(&["replay", recording]);
        assert!(output.status.success());
        let whole = engine_cli::Game::engine()
            .replay_op(ReplayRequest {
                recording: recording.into(),
                assets_dir: None,
            })
            .unwrap()
            .into_json();
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            serde_json::to_string_pretty(&whole).unwrap() + "\n",
        );
    }
}

/// Snapshots all in one answer can come to gigabytes (the hiker's 10,650
/// entities every 6 ticks took 23 GB), so that's refused before it starts.
#[test]
fn a_replay_too_large_to_answer_at_once_is_refused_before_it_runs() {
    use engine_cli::ops::ReplayRequest;
    let path = std::env::temp_dir().join(format!("weft_huge_{}.toml", std::process::id()));
    std::fs::write(
        &path,
        "version = 1\nscenario = \"basic\"\nseed = 1\nticks = 100000000\ndump_every = 1\n",
    )
    .unwrap();
    let e = engine_cli::Game::engine()
        .replay_op(ReplayRequest {
            recording: path,
            assets_dir: None,
        })
        .unwrap_err();
    assert_eq!(e.code, "REPLAY_TOO_LARGE");
    let context = e.context;
    assert_eq!(context["snapshots"], 100_000_000u64);
    assert!(context["entities"].as_u64().unwrap() > 0);
}
