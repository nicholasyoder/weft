//! Ambient occlusion through the CLI (ADR-0105):
//! `[environment.ambient_occlusion]` loads, shows in the world dump with
//! every field, only ever darkens what `engine render` draws, whatever
//! kinds of thing the scene holds, is timed on its own, and fails with
//! stable codes: a malformed table at load, a bad value at render.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;
use serde_json::Value;

const SCENES: &str = "tests/fixtures/scenes";

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("engine-cli-ao-test-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A cube on a floor, under `[environment.ambient_occlusion]` `table`.
fn scene(table: &str) -> String {
    format!(
        "[environment.ambient_occlusion]\n{table}\n\n\
         [[entity]]\nname = \"camera\"\n\
         components.Transform = {{ position = [0.0, 2.0, 4.0] }}\n\
         components.Camera = {{ target = [0.0, 0.3, 0.0] }}\n\n\
         [[entity]]\nname = \"floor\"\n\
         components.Transform = {{ position = [0.0, -0.5, 0.0], scale = [20.0, 1.0, 20.0] }}\n\
         components.MeshRef = {{ mesh = \"cube\" }}\ncomponents.Material = {{ color = [0.8, 0.8, 0.8] }}\n\n\
         [[entity]]\nname = \"cube\"\n\
         components.Transform = {{ position = [0.0, 0.5, 0.0] }}\n\
         components.MeshRef = {{ mesh = \"cube\" }}\ncomponents.Material = {{ color = [0.8, 0.8, 0.8] }}\n"
    )
}

/// `engine <command>` on a scene of `text`, with `extra` arguments: its
/// JSON, or its error's.
fn engine(command: &str, text: &str, extra: &[&str]) -> Result<Value, Value> {
    let path = scratch_dir().join("scene.toml");
    std::fs::write(&path, text).unwrap();
    let output = Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .arg(command)
        // `render` takes its scene by position.
        .args((command != "render").then_some("--scene"))
        .arg(&path)
        .args(["--assets-dir", "tests/fixtures/assets", "--format", "json"])
        .args(extra)
        .output()
        .unwrap();
    match output.status.success() {
        true => Ok(serde_json::from_slice(&output.stdout).unwrap()),
        false => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let json = stderr.lines().find(|l| l.starts_with('{'));
            let json = json.unwrap_or_else(|| panic!("no JSON error: {stderr}"));
            Err(serde_json::from_str(json).unwrap())
        }
    }
}

fn render(text: &str) -> (image::RgbaImage, Value) {
    let to = scratch_dir().join("out.png");
    let size = ["--width", "128", "--height", "96", "--ticks", "3"];
    let args = [&["--to", to.to_str().unwrap()], &size[..]].concat();
    let json = engine("render", text, &args).unwrap_or_else(|e| panic!("{e}"));
    (image::open(&to).unwrap().into_rgba8(), json)
}

#[test]
fn inspect_shows_every_field() {
    let dump = |table| {
        let json = engine("inspect", &scene(table), &["--ticks", "1"]).unwrap();
        json["environment"]["ambient_occlusion"].clone()
    };
    assert_eq!(
        dump(""),
        serde_json::json!({ "strength": 0.0, "radius": 0.5, "quality": "medium" })
    );
    assert_eq!(
        dump("strength = 2.0\nradius = 0.25\nquality = \"high\""),
        serde_json::json!({ "strength": 2.0, "radius": 0.25, "quality": "high" })
    );
}

/// Every kind of thing that draws in the main pass draws with it on, and
/// no pixel is ever brighter for it.
#[test]
fn it_only_darkens_whatever_is_drawn() {
    let fixture = |name: &str| std::fs::read_to_string(Path::new(SCENES).join(name)).unwrap();
    for (name, text) in [
        ("a cube", scene("")),
        ("skinned", fixture("animation_crossfade.toml")),
        ("particles", fixture("render_particles.toml")),
        ("wind", fixture("wind.toml")),
    ] {
        let table = "[environment.ambient_occlusion]\n";
        let bare = text.replace(table, "");
        let on = format!("{bare}\n{table}strength = 2.0\n");
        let ((off, off_json), (ao, json)) = (render(&bare), render(&on));
        let brighter = off
            .pixels()
            .zip(ao.pixels())
            .filter(|(a, b)| (0..3).any(|c| i32::from(b.0[c]) > i32::from(a.0[c]) + 1));
        assert_eq!(brighter.count(), 0, "{name}");
        if name == "a cube" {
            assert!(off != ao);
            // The same is drawn; it has a time of its own.
            assert_eq!(off_json["stats"]["main"], json["stats"]["main"]);
            let gpu = &json["stats"]["timing"]["gpu_ms"];
            assert!(gpu.is_null() || gpu["ambient_occlusion"].is_f64(), "{gpu}");
        }
    }
}

#[test]
fn bad_settings_fail_with_stable_codes() {
    for (table, code, needle) in [
        (
            "strength = 5.0",
            "RENDER_INVALID_ENVIRONMENT",
            "ambient_occlusion.strength",
        ),
        (
            "radius = 0.0",
            "RENDER_INVALID_ENVIRONMENT",
            "ambient_occlusion.radius",
        ),
        ("quality = \"ultra\"", "SCENE_PARSE_ERROR", "ultra"),
        ("intensity = 1.0", "SCENE_PARSE_ERROR", "intensity"),
    ] {
        let to = scratch_dir().join("out.png");
        let error = engine("render", &scene(table), &["--to", to.to_str().unwrap()]).unwrap_err();
        assert_eq!(error["error"]["code"], code, "{table}: {error}");
        let message = error["error"]["message"].as_str().unwrap();
        assert!(message.contains(needle), "{table}: {message}");
    }
}
