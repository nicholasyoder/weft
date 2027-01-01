//! What the water's tests share.
#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;
use serde_json::Value;

const ASSETS_DIR: &str = "tests/fixtures/assets";

pub fn scratch(name: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("engine-cli-water-test-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

/// `scene` with `from` replaced by `to`, in a scratch file.
pub fn variant(scene: &str, from: &str, to: &str) -> String {
    let text = std::fs::read_to_string(scene).unwrap();
    assert!(text.contains(from), "{from}");
    let path = scratch("scene.toml");
    std::fs::write(&path, text.replace(from, to)).unwrap();
    path.to_str().unwrap().to_string()
}

pub fn command(args: &[&str]) -> Command {
    let mut cmd = Command::cargo_bin("engine").unwrap();
    cmd.env_remove("DISPLAY")
        .args(args)
        .args(["--assets-dir", ASSETS_DIR, "--format", "json"]);
    cmd
}

pub fn error(args: &[&str]) -> Value {
    let stderr = command(args).assert().failure().get_output().stderr.clone();
    let stderr = String::from_utf8_lossy(&stderr);
    let line = stderr.lines().find(|l| l.starts_with('{'));
    let line = line.unwrap_or_else(|| panic!("no JSON error: {stderr}"));
    serde_json::from_str::<Value>(line).unwrap()["error"].clone()
}

pub fn dump(scene: &str, ticks: u32) -> Value {
    let args = ["inspect", "--scene", scene, "--ticks", &ticks.to_string()];
    let out = command(&args)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    serde_json::from_slice(&out).unwrap()
}

pub fn render(scene: &str, ticks: u32, size: [u32; 2]) -> image::RgbaImage {
    let out = scratch("out.png");
    command(&[
        "render",
        scene,
        "--to",
        out.to_str().unwrap(),
        "--ticks",
        &ticks.to_string(),
        "--width",
        &size[0].to_string(),
        "--height",
        &size[1].to_string(),
        "--no-gpu-times",
    ])
    .assert()
    .success();
    image::open(&out).unwrap().into_rgba8()
}

/// Every entity's `component`, with its name if it has one.
pub fn all<'a>(dump: &'a Value, component: &str) -> Vec<(Option<&'a str>, &'a Value)> {
    let entities = dump["entities"].as_array().unwrap();
    let with = entities.iter().filter_map(|e| {
        let c = &e["components"];
        Some((c["SceneName"].as_str(), c.get(component)?))
    });
    with.collect()
}

/// `name`'s `component`.
pub fn of(dump: &Value, name: &str, component: &str) -> Value {
    let found = all(dump, component);
    let (_, value) = found.iter().find(|(n, _)| *n == Some(name)).unwrap();
    (*value).clone()
}

pub fn height(dump: &Value, name: &str) -> f64 {
    of(dump, name, "Transform")["position"][1].as_f64().unwrap()
}

/// How far apart two frames are, on average, over `area` (x, y, w, h as
/// shares of them).
pub fn apart(a: &image::RgbaImage, b: &image::RgbaImage, area: [f32; 4]) -> f32 {
    let (w, h) = (a.width() as f32, a.height() as f32);
    let mut sum = 0.0;
    let mut n = 0.0;
    for y in (area[1] * h) as u32..((area[1] + area[3]) * h) as u32 {
        for x in (area[0] * w) as u32..((area[0] + area[2]) * w) as u32 {
            for c in 0..3 {
                sum += f32::from(a.get_pixel(x, y)[c].abs_diff(b.get_pixel(x, y)[c]));
                n += 1.0;
            }
        }
    }
    sum / n
}

pub const ALL: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
pub const SMALL: [u32; 2] = [192, 108];
