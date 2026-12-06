//! Distance haze through the CLI (ADR-0071): `[environment.haze]` loads,
//! with or without a map, shows in the world dump with every field, hazes
//! far surfaces in `engine render` but not near ones, and fails with
//! stable codes: a malformed table at load, a bad value at render.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;

const ASSETS_DIR: &str = "tests/fixtures/assets";
/// The day test sky (sun at +X).
const DAY_SKY: &str = "fb265f059bc1b2c95cf5f7232dbfedfdbd0ea884d5a92019f9b05c24316863a4";
const SIZE: u32 = 48;

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("engine-cli-haze-test-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A near cube on the left (4 m away) and a far one on the right (150 m),
/// under `environment`, the `[environment]` body (haze table included).
fn scene(environment: &str) -> String {
    format!(
        "[environment]\n{environment}\n\n\
         [[entity]]\nname = \"camera\"\n\n\
         [entity.components.Transform]\nposition = [0.0, 1.0, 0.0]\n\n\
         [entity.components.Camera]\ntarget = [0.0, 1.0, -10.0]\nfov_y_degrees = 60.0\nfar = 500.0\n\n\
         [[entity]]\nname = \"near\"\n\n\
         [entity.components.Transform]\nposition = [-1.5, 1.0, -4.0]\n\n\
         [entity.components.MeshRef]\nmesh = \"cube\"\n\n\
         [entity.components.Material]\ncolor = [0.8, 0.3, 0.2]\n\n\
         [[entity]]\nname = \"far\"\n\n\
         [entity.components.Transform]\nposition = [60.0, 1.0, -150.0]\nscale = [60.0, 60.0, 1.0]\n\n\
         [entity.components.MeshRef]\nmesh = \"cube\"\n\n\
         [entity.components.Material]\ncolor = [0.8, 0.3, 0.2]\n"
    )
}

fn write_scene(scene_text: &str) -> PathBuf {
    let path = scratch_dir().join("scene.toml");
    std::fs::write(&path, scene_text).unwrap();
    path
}

fn render_command(scene_text: &str) -> (Command, PathBuf) {
    let scene = write_scene(scene_text);
    let out = scene.with_file_name("out.png");
    let size = SIZE.to_string();
    let mut cmd = Command::cargo_bin("engine").unwrap();
    cmd.env_remove("DISPLAY").args([
        "render",
        scene.to_str().unwrap(),
        "--to",
        out.to_str().unwrap(),
        "--assets-dir",
        ASSETS_DIR,
        "--width",
        &size,
        "--height",
        &size,
        "--format",
        "json",
    ]);
    (cmd, out)
}

fn render(scene_text: &str) -> image::RgbaImage {
    let (mut cmd, out) = render_command(scene_text);
    cmd.assert().success();
    image::open(&out).unwrap().into_rgba8()
}

/// The mean color of a block of pixels.
fn mean(image: &image::RgbaImage, xs: std::ops::Range<u32>, ys: std::ops::Range<u32>) -> [f64; 3] {
    let mut sum = [0.0; 3];
    let mut n = 0.0;
    for y in ys {
        for x in xs.clone() {
            let p = image.get_pixel(x, y).0;
            for c in 0..3 {
                sum[c] += f64::from(p[c]);
            }
            n += 1.0;
        }
    }
    sum.map(|s| s / n)
}

/// Blue haze starting at 10 m turns the far cube blue and leaves the near
/// one exactly as it was, with a map or with the fallback environment.
#[test]
fn haze_fades_far_surfaces_and_leaves_near_ones() {
    let haze = "[environment.haze]\ndensity = 0.05\nstart_distance = 10.0\ncolor = [0.0, 0.0, 2.0]";
    for base in [format!("map = \"{DAY_SKY}\""), String::new()] {
        let clear = render(&scene(&base));
        let hazed = render(&scene(&format!("{base}\n\n{haze}")));
        let near = (4..14, 18..30);
        let far = (36..46, 18..30);
        assert_eq!(
            mean(&clear, near.0.clone(), near.1.clone()),
            mean(&hazed, near.0.clone(), near.1.clone()),
            "the near cube is untouched ({base})"
        );
        let before = mean(&clear, far.0.clone(), far.1.clone());
        let after = mean(&hazed, far.0, far.1);
        assert!(before[0] > before[2], "far cube is red: {before:?}");
        assert!(after[2] > after[0] + 80.0, "hazed blue: {after:?}");
    }
}

fn inspect_environment(scene_text: &str) -> serde_json::Value {
    let output = Command::cargo_bin("engine")
        .unwrap()
        .args([
            "inspect",
            "--scene",
            write_scene(scene_text).to_str().unwrap(),
            "--ticks",
            "1",
            "--format",
            "json",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let json: serde_json::Value = serde_json::from_slice(&output).unwrap();
    json["environment"].clone()
}

/// The world dump (ADR-0041) carries the haze whole: off and in full
/// without a table, the authored fields over the defaults with one.
#[test]
fn inspect_shows_the_haze_in_full() {
    let off = inspect_environment(&scene(""))["haze"].clone();
    assert_eq!(off["density"], 0.0);
    assert_eq!(off["color"], "sky");
    assert_eq!(off.as_object().unwrap().len(), 7, "{off}");
    let on = inspect_environment(&scene(
        "[environment.haze]\ndensity = 0.5\nbase_height = -3.0\ncolor = [0.5, 0.25, 1.0]",
    ))["haze"]
        .clone();
    assert_eq!(on["density"], 0.5);
    assert_eq!(on["base_height"], -3.0);
    assert_eq!(on["color"], serde_json::json!([0.5, 0.25, 1.0]));
    assert_eq!(on["height_falloff"], 0.0);
    assert_eq!(on["sun_scatter"], 0.0);
}

/// Bad haze fails loudly, naming the key: at render for a value out of
/// range, since a system can write one too, and at load for a malformed
/// table.
#[test]
fn bad_haze_settings_fail_with_stable_codes() {
    let cases = [
        (
            "density = -0.01",
            "RENDER_INVALID_ENVIRONMENT",
            "haze.density",
        ),
        (
            "density = 0.01\nheight_falloff = nan",
            "RENDER_INVALID_ENVIRONMENT",
            "haze.height_falloff",
        ),
        (
            "density = 0.01\nstart_distance = -1.0",
            "RENDER_INVALID_ENVIRONMENT",
            "haze.start_distance",
        ),
        (
            "density = 0.01\nsun_anisotropy = 1.0",
            "RENDER_INVALID_ENVIRONMENT",
            "haze.sun_anisotropy",
        ),
        (
            "density = 0.01\ncolor = [1.0, -1.0, 1.0]",
            "RENDER_INVALID_ENVIRONMENT",
            "haze.color",
        ),
        (
            "density = 0.01\ncolor = \"fog\"",
            "SCENE_PARSE_ERROR",
            "color",
        ),
        (
            "density = 0.01\ncolor = [1.0, 1.0]",
            "SCENE_PARSE_ERROR",
            "color",
        ),
        ("densty = 0.01", "SCENE_PARSE_ERROR", "densty"),
    ];
    for (table, code, needle) in cases {
        let scene_text = scene(&format!("[environment.haze]\n{table}"));
        let (mut cmd, _) = render_command(&scene_text);
        let output = cmd.assert().failure().get_output().stderr.clone();
        let stderr = String::from_utf8_lossy(&output);
        let json: serde_json::Value = serde_json::from_str(
            stderr
                .lines()
                .find(|l| l.starts_with('{'))
                .unwrap_or_else(|| panic!("no JSON error for {table}: {stderr}")),
        )
        .unwrap();
        assert_eq!(json["error"]["code"], code, "{table}: {stderr}");
        assert!(
            json["error"]["message"].as_str().unwrap().contains(needle),
            "{table}: {stderr}"
        );
    }
}
