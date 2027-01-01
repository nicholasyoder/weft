//! `render`'s frame times (ADR-0075): `stats.timing`'s shape, `--frames`
//! and `--moving`, and that timing a frame changes nothing it draws.

use std::path::{Path, PathBuf};

use assert_cmd::Command;
use serde_json::Value;

const SHADOW_SCENE: &str = "tests/fixtures/scenes/render_shadow.toml";
const TEXT_SCENE: &str = "tests/fixtures/scenes/render_text.toml";
const BLOOM_SCENE: &str = "tests/fixtures/scenes/render_bloom.toml";
const ASSETS_DIR: &str = "tests/fixtures/assets";

fn scratch_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "engine-cli-frame-time-{name}-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// `engine render <scene> --format json` with `extra`, its output's
/// `stats` and the PNG's bytes.
fn render(scene: &str, to: &Path, extra: &[&str]) -> (Value, Vec<u8>) {
    let output = Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args(["render", scene, "--to", to.to_str().unwrap()])
        .args([
            "--assets-dir",
            ASSETS_DIR,
            "--width",
            "64",
            "--height",
            "64",
        ])
        .args(["--format", "json"])
        .args(extra)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "render failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    (json["stats"].clone(), std::fs::read(to).unwrap())
}

fn keys(value: &Value) -> Vec<&str> {
    let mut keys: Vec<&str> = value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort();
    keys
}

#[test]
fn stats_carry_the_frames_cpu_and_gpu_times() {
    let dir = scratch_dir("shape");
    // With --no-gpu-times, nothing is timed on the GPU.
    let (untimed, _) = render(SHADOW_SCENE, &dir.join("untimed.png"), &["--no-gpu-times"]);
    let untimed = &untimed["timing"];
    assert!(untimed["gpu_timestamps"].is_null(), "{untimed}");
    assert!(untimed["gpu_ms"].is_null(), "{untimed}");
    assert!(untimed["first_frame_ms"]["gpu"].is_null(), "{untimed}");

    let (stats, _) = render(SHADOW_SCENE, &dir.join("one.png"), &[]);
    let timing = &stats["timing"];
    assert_eq!(
        keys(timing),
        [
            "cpu_ms",
            "first_frame_ms",
            "frames",
            "gpu_ms",
            "gpu_timestamps",
            "measured",
            "min_frame_ms",
            "moving"
        ]
    );
    assert_eq!(
        (&timing["frames"], &timing["measured"]),
        (&1.into(), &1.into())
    );
    assert_eq!(timing["moving"], false);
    let cpu = &timing["cpu_ms"];
    assert_eq!(
        keys(cpu),
        [
            "acquire", "cull", "extract", "main", "post", "prepare", "probes", "readback",
            "shadow", "submit", "total", "ui", "upload"
        ]
    );
    // Offscreen: a readback, no surface to acquire.
    assert!(cpu["acquire"].is_null());
    assert!(cpu["readback"].as_f64().unwrap() > 0.0);
    assert!(cpu["total"].as_f64().unwrap() > 0.0);
    assert_eq!(timing["first_frame_ms"]["cpu"], cpu["total"]);

    // GPU times when the adapter has timestamp queries, null otherwise.
    match timing["gpu_timestamps"].as_str() {
        None => {
            assert!(timing["gpu_ms"].is_null(), "{timing}");
            assert!(timing["first_frame_ms"]["gpu"].is_null(), "{timing}");
        }
        Some(source) => {
            assert!(["passes", "sections"].contains(&source), "{source}");
            let gpu = &timing["gpu_ms"];
            assert_eq!(
                keys(gpu),
                [
                    "ambient_occlusion",
                    "bloom",
                    "clusters",
                    "cull",
                    "frame",
                    "main",
                    "main_sections",
                    "see_through",
                    "shadow",
                    "shadow_views",
                    "tonemap",
                    "ui"
                ]
            );
            // The sun's four cascades, all drawn on the first frame.
            let views = gpu["shadow_views"].as_array().unwrap();
            assert_eq!(
                views.len(),
                stats["shadow"]["views"].as_u64().unwrap() as usize
            );
            assert!(views.iter().all(Value::is_f64), "{gpu}");
            assert!(gpu["frame"].as_f64().unwrap() >= gpu["main"].as_f64().unwrap());
            // No ambient occlusion, bloom, text or anything see-through.
            for off in [
                "ambient_occlusion",
                "bloom",
                "clusters",
                "see_through",
                "ui",
            ] {
                assert!(gpu[off].is_null(), "{gpu}");
            }
            assert_eq!(gpu["main_sections"].is_object(), source == "sections");
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn later_frames_draw_the_same_image_and_moving_ones_redraw_their_shadows() {
    let dir = scratch_dir("frames");
    let (one, image) = render(SHADOW_SCENE, &dir.join("one.png"), &[]);
    let (still, still_image) = render(SHADOW_SCENE, &dir.join("still.png"), &["--frames", "4"]);
    let (moving, moving_image) = render(
        SHADOW_SCENE,
        &dir.join("moving.png"),
        &["--frames", "3", "--moving"],
    );
    assert_eq!(still_image, image);
    assert_eq!(moving_image, image);
    let without_timing = |mut stats: Value| {
        stats.as_object_mut().unwrap().remove("timing");
        stats
    };
    assert_eq!(without_timing(still.clone()), without_timing(one.clone()));
    assert_eq!(without_timing(moving.clone()), without_timing(one));

    let (still, moving) = (&still["timing"], &moving["timing"]);
    assert_eq!(
        (&still["frames"], &still["measured"]),
        (&4.into(), &3.into())
    );
    assert_eq!(
        (&moving["frames"], &moving["measured"]),
        (&3.into(), &2.into())
    );
    assert_eq!(moving["moving"], true);
    if still["gpu_timestamps"].is_string() {
        // Standing still, the shadow layers keep their depth; moving, each
        // frame draws every cascade again.
        let views = |t: &Value| t["gpu_ms"]["shadow_views"].as_array().unwrap().clone();
        assert!(views(still).iter().all(Value::is_null), "{still}");
        assert!(views(moving).iter().all(Value::is_f64), "{moving}");
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn bloom_and_text_are_timed_when_drawn() {
    let dir = scratch_dir("passes");
    let (bloom, _) = render(BLOOM_SCENE, &dir.join("bloom.png"), &[]);
    let (text, _) = render(TEXT_SCENE, &dir.join("text.png"), &[]);
    if bloom["timing"]["gpu_timestamps"].is_string() {
        assert!(bloom["timing"]["gpu_ms"]["bloom"].is_f64(), "{bloom}");
        assert!(text["timing"]["gpu_ms"]["ui"].is_f64(), "{text}");
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn frames_must_be_from_1_to_1000() {
    for frames in ["0", "1001"] {
        let output = Command::cargo_bin("engine")
            .unwrap()
            .env_remove("DISPLAY")
            .args([
                "render",
                SHADOW_SCENE,
                "--to",
                "never.png",
                "--frames",
                frames,
            ])
            .args(["--format", "json"])
            .output()
            .unwrap();
        assert!(!output.status.success());
        let error: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(error["error"]["code"], "INVALID_FRAMES", "{error}");
        assert_eq!(error["error"]["context"]["max"], 1000);
        assert_eq!(
            error["error"]["context"]["frames"],
            frames.parse::<u32>().unwrap()
        );
    }
}

#[test]
fn the_human_format_reports_the_frame_time() {
    let dir = scratch_dir("human");
    let to = dir.join("human.png");
    let output = Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args(["render", SHADOW_SCENE, "--to", to.to_str().unwrap()])
        .args(["--width", "32", "--height", "32", "--frames", "2"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains("frame time over 1 of 2 frames: cpu "),
        "{stdout}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// `play`'s readout (ADR-0075): a line a second on stderr with
/// `--frame-times`, and the session's summary in the exit report. Ignored
/// by default like the games' play tests: it needs a window (`xvfb-run
/// cargo test -p engine-cli --test frame_time -- --ignored`).
#[test]
#[ignore]
fn play_reports_its_frame_times() {
    let output = Command::cargo_bin("engine")
        .unwrap()
        .args(["play", SHADOW_SCENE, "--max-ticks", "150", "--frame-times"])
        .args(["--width", "320", "--height", "240", "--format", "json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("frame-times: "), "{stderr}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let times = &report["frame_times"];
    assert!(times["frames"].as_u64().unwrap() > 1, "{times}");
    assert!(times["fps"].as_f64().unwrap() > 0.0, "{times}");
    assert_eq!(keys(&times["frame_ms"]), ["max", "median", "p95"]);
    let cpu = &times["cpu_ms"];
    assert!(
        cpu["acquire"].is_f64() && cpu["readback"].is_null(),
        "{cpu}"
    );
    assert_eq!(times["gpu_ms"].is_null(), times["gpu_timestamps"].is_null());
}
