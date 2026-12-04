//! Spatial audio (ADR-0062), through the stock `engine` binary: a placed
//! source passing the listener pans from the left channel to the right in
//! `mix`, one receding fades out while staying centred, a placed one-shot
//! plays from its side, `inspect` shows how each is heard (`AudioHeard`),
//! and the mix is byte-for-byte deterministic.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;
use serde_json::Value;

const ASSETS_DIR: &str = "tests/fixtures/assets";
const PASS: &str = "tests/fixtures/scenes/spatial_pass.toml";
const RECEDE: &str = "tests/fixtures/scenes/spatial_recede.toml";
const ONE_SHOT: &str = "tests/fixtures/scenes/spatial_one_shot.toml";

fn scratch(ext: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "engine-cli-spatial-audio-{}-{n}.{ext}",
        std::process::id()
    ))
}

/// The 16-bit stereo frames `engine mix` writes for `scene`, 60 ticks at
/// 8000 Hz (8000 frames).
fn mix(scene: &str) -> Vec<(f64, f64)> {
    let out = scratch("wav");
    Command::cargo_bin("engine")
        .unwrap()
        .args(["mix", scene, "--to", out.to_str().unwrap()])
        .args(["--assets-dir", ASSETS_DIR, "--ticks", "60"])
        .args(["--sample-rate", "8000"])
        .assert()
        .success();
    let frames = frames(&out);
    std::fs::remove_file(&out).ok();
    frames
}

fn frames(path: &Path) -> Vec<(f64, f64)> {
    let bytes = std::fs::read(path).unwrap();
    bytes[44..]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| {
            let l = i16::from_le_bytes([c[0], c[1]]) as f64;
            let r = i16::from_le_bytes([c[2], c[3]]) as f64;
            (l, r)
        })
        .collect()
}

/// Left and right energy (sum of squares) over `range` of the frames.
fn energy(frames: &[(f64, f64)], range: std::ops::Range<usize>) -> (f64, f64) {
    frames[range]
        .iter()
        .fold((0.0, 0.0), |(l, r), (fl, fr)| (l + fl * fl, r + fr * fr))
}

fn inspect(args: &[&str]) -> Value {
    let output = Command::cargo_bin("engine")
        .unwrap()
        .arg("inspect")
        .args(args)
        .args(["--format", "json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

/// The `tone` entity's `AudioHeard` at `ticks`.
fn heard(scene: &str, ticks: u64) -> Value {
    let world = inspect(&["--scene", scene, "--ticks", &ticks.to_string()]);
    world["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["components"]["SceneName"] == "tone")
        .unwrap()["components"]["AudioHeard"]
        .clone()
}

#[test]
fn a_source_passing_left_to_right_pans_across_the_channels() {
    let frames = mix(PASS);
    assert_eq!(frames.len(), 8000);
    let (start_l, start_r) = energy(&frames, 0..1600);
    let (end_l, end_r) = energy(&frames, 6400..8000);
    assert!(start_l > 0.0 && end_r > 0.0, "the tone should be audible");
    assert!(
        start_l > 10.0 * start_r,
        "starting on the left, the left channel should dominate: {start_l} vs {start_r}"
    );
    assert!(
        end_r > 10.0 * end_l,
        "ending on the right, the right channel should dominate: {end_l} vs {end_r}"
    );
    // Passing 2 m in front, it's loudest in the middle of its pass.
    let (mid_l, mid_r) = energy(&frames, 3200..4800);
    assert!(mid_l + mid_r > 4.0 * (start_l + start_r));
}

#[test]
fn a_receding_source_fades_out_and_stays_centred() {
    let frames = mix(RECEDE);
    let (near_l, near_r) = energy(&frames, 0..1600);
    let (far_l, far_r) = energy(&frames, 6400..8000);
    assert!(near_l > 0.0);
    assert_eq!(near_l, near_r, "a source straight ahead is centred");
    assert_eq!(far_l, far_r);
    assert!(
        near_l > 20.0 * far_l,
        "1 m away should be far louder than ~17 m: {near_l} vs {far_l}"
    );
}

#[test]
fn a_placed_one_shot_plays_from_its_side() {
    let frames = mix(ONE_SHOT);
    assert!(frames.iter().all(|(l, _)| *l == 0.0), "nothing on the left");
    assert!(
        frames.iter().any(|(_, r)| *r != 0.0),
        "the bell on the right"
    );
}

#[test]
fn spatial_mixes_are_byte_identical_across_runs() {
    for scene in [PASS, RECEDE, ONE_SHOT] {
        assert_eq!(mix(scene), mix(scene), "{scene}");
    }
}

#[test]
fn inspect_shows_how_a_placed_source_is_heard() {
    let start = heard(PASS, 1);
    assert!(start["pan"].as_f64().unwrap() < -0.9, "{start}");
    let end = heard(PASS, 60);
    assert!(end["pan"].as_f64().unwrap() > 0.9, "{end}");

    let near = heard(RECEDE, 1);
    assert_eq!(near["gain"], 1.0);
    assert_eq!(near["pan"], 0.0);
    let far = heard(RECEDE, 60);
    // Linear rolloff from 1 m to 20 m; the dump lags the script by a tick.
    let d = far["distance"].as_f64().unwrap();
    assert!((18.0..=19.0).contains(&d), "{far}");
    let expected = (20.0 - d) / 19.0;
    assert!(
        (far["gain"].as_f64().unwrap() - expected).abs() < 1e-5,
        "{far}"
    );
}

/// Writes `toml` to a scratch scene file and returns `engine inspect`'s
/// stderr JSON error.
fn inspect_error(toml: &str) -> Value {
    let path = scratch("toml");
    std::fs::write(&path, toml).unwrap();
    let output = Command::cargo_bin("engine")
        .unwrap()
        .args(["inspect", "--scene", path.to_str().unwrap(), "--ticks", "2"])
        .args(["--format", "json"])
        .output()
        .unwrap();
    std::fs::remove_file(&path).ok();
    assert!(!output.status.success());
    serde_json::from_slice::<Value>(&output.stderr).unwrap()["error"].clone()
}

const PLACED_TONE: &str = r#"
[[entity]]
name = "tone"
[entity.components.Transform]
[entity.components.AudioSource]
clip = "8177c945026317eac5e844ce58204a1e81037b48f8d709a5f3c4ab94cd01b917"
[entity.components.AudioSpatial]

[[system]]
name = "audio"
"#;

#[test]
fn a_placed_source_without_a_camera_fails_loudly() {
    let error = inspect_error(PLACED_TONE);
    assert_eq!(error["code"], "AUDIO_NO_LISTENER", "{error}");
}

#[test]
fn a_bad_distance_range_fails_the_load() {
    let error = inspect_error(
        r#"
[[entity]]
name = "tone"
[entity.components.AudioSpatial]
min_distance = 5.0
max_distance = 2.0
"#,
    );
    assert_eq!(error["code"], "SCENE_COMPONENT_ERROR", "{error}");
}
