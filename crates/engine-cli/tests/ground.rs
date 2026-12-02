//! The ground-occluded lower hemisphere (ADR-0045): with `[environment]
//! ground_albedo`, image-based lighting sees a lit ground below the
//! horizon instead of the map's own lower half. The golden image is in
//! `render.rs`; these check what a golden can't pin down on its own (the
//! ground's color and what it follows, the untouched sky, the dump, and
//! structured errors).

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;

const ASSETS_DIR: &str = "tests/fixtures/assets";
/// `tests/fixtures/hdr/test_puresky.hdr`: the day test sky with no ground,
/// its blue gradient mirrored below the horizon, and a sun of radiance 50
/// at +X, 25° up.
const PURESKY_HASH: &str = "f50b1e8caba5ddf1a7eae37e7056d71cd17e4d5c4177da064e207237f787e373";
const BROWN: &str = "ground_albedo = [0.4, 0.2, 0.05]";
const SIZE: u32 = 48;

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("engine-cli-ground-test-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A rough white sphere at the origin seen from −X, its whole visible
/// lower half turned away from a light that comes from the map's sun (+X,
/// 25° up) at `sun_intensity`. Nothing hides the sky, above or below the
/// horizon. `environment` is the `[environment]` body after `map`.
fn scene(environment: &str, sun_intensity: f32) -> String {
    format!(
        "[environment]\nmap = \"{PURESKY_HASH}\"\n{environment}\n\n\
         [[entity]]\nname = \"camera\"\n\n\
         [entity.components.Transform]\nposition = [-3.0, 0.0, 0.0]\n\n\
         [entity.components.Camera]\ntarget = [0.0, 0.0, 0.0]\nfov_y_degrees = 30.0\n\n\
         [[entity]]\nname = \"ball\"\n\n\
         [entity.components.Transform]\n\n\
         [entity.components.MeshRef]\nmesh = \"sphere\"\n\n\
         [entity.components.Material]\ncolor = [0.8, 0.8, 0.8]\nroughness = 0.9\n\n\
         [[entity]]\nname = \"sun\"\n\n\
         [entity.components.Transform]\n\n\
         [entity.components.Light]\ntype = \"directional\"\n\
         direction = [-0.9063, -0.4226, 0.0]\ncolor = [1.0, 1.0, 1.0]\n\
         intensity = {sun_intensity:?}\n"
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

/// The mean color of the sphere's lower half, toward the camera: rows 68–
/// 78% of the way down (the sphere ends at 81%), the middle fifth of the
/// columns. Every normal there faces away from the light and mostly down,
/// so it's lit by the environment alone, most of it from below.
fn underside(image: &image::RgbaImage) -> [f32; 3] {
    let (w, h) = (image.width(), image.height());
    let mut sum = [0.0f32; 3];
    let mut n = 0.0;
    for y in h * 68 / 100..h * 78 / 100 {
        for x in w * 2 / 5..w * 3 / 5 {
            let p = image.get_pixel(x, y).0;
            for (s, c) in sum.iter_mut().zip(p) {
                *s += f32::from(c);
            }
            n += 1.0;
        }
    }
    sum.map(|s| s / n)
}

/// The rows the sphere doesn't reach: four at the top (sky above the
/// horizon) and four at the bottom (the map's sky below it).
fn background_rows(image: &image::RgbaImage) -> Vec<u8> {
    let row = (image.width() * 4) as usize;
    let raw = image.as_raw();
    let mut rows = raw[..4 * row].to_vec();
    rows.extend_from_slice(&raw[raw.len() - 4 * row..]);
    rows
}

/// The P37 case: lit from below by a ground-free map, a shadowed underside
/// is sky-blue. With a brown ground standing in below the horizon it's
/// warm, and darker, since the sunlit ground is dimmer than the sky.
#[test]
fn a_ground_lights_undersides_warm_instead_of_sky_blue() {
    let open = underside(&render(&scene("", 3.0)));
    let ground = underside(&render(&scene(BROWN, 3.0)));
    assert!(open[2] > open[0] + 10.0, "without a ground: {open:?}");
    assert!(ground[0] > ground[2] + 10.0, "with a ground: {ground:?}");
    assert!(ground.iter().sum::<f32>() < open.iter().sum::<f32>());
}

/// The ground replaces the map below the horizon in the lighting only:
/// the visible sky, above and below the horizon, is byte-identical.
#[test]
fn the_visible_sky_is_unchanged() {
    let open = render(&scene("", 3.0));
    let ground = render(&scene(BROWN, 3.0));
    assert_eq!(background_rows(&open), background_rows(&ground));
    assert_ne!(open, ground);
}

/// The ground is lit by the sun, so it dims as the sun does (a day cycle's
/// dusk), even on faces the sun itself doesn't reach. Without a ground,
/// those faces don't change at all.
#[test]
fn the_ground_follows_the_sun() {
    let (bright, dim) = (scene(BROWN, 3.0), scene(BROWN, 0.3));
    let (bright, dim) = (underside(&render(&bright)), underside(&render(&dim)));
    assert!(bright[0] > dim[0] + 5.0, "{bright:?} vs {dim:?}");
    assert_eq!(
        underside(&render(&scene("", 3.0))),
        underside(&render(&scene("", 0.3)))
    );
}

/// The ground is added after the crossfade, with its own radiance: faded
/// all the way to a second map of intensity 0, the sky lights nothing, but
/// the sunlit ground still lights the underside, in its own color.
#[test]
fn the_ground_survives_a_crossfade_to_a_black_sky() {
    let black = format!("map_b = \"{PURESKY_HASH}\"\nmap_b_intensity = 0.0\nmap_blend = 1.0");
    let open = underside(&render(&scene(&black, 3.0)));
    assert_eq!(open, [0.0; 3], "no sky and no direct light");
    let ground = underside(&render(&scene(&format!("{black}\n{BROWN}"), 3.0)));
    assert!(
        ground[0] > ground[1] && ground[1] > ground[2] && ground[2] > 0.0,
        "{ground:?}"
    );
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

/// The world dump (ADR-0041) carries the setting: `null` when there's no
/// ground, the albedo (widened to f64) when there is.
#[test]
fn inspect_shows_the_ground_albedo() {
    assert!(inspect_environment(&scene("", 3.0))["ground_albedo"].is_null());
    let albedo = &inspect_environment(&scene(BROWN, 3.0))["ground_albedo"];
    let albedo: Vec<f64> = albedo
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    for (got, want) in albedo.iter().zip([0.4, 0.2, 0.05]) {
        assert!((got - want).abs() < 1e-6, "{albedo:?}");
    }
}

/// Bad values fail loudly, naming the key: at render for a value out of
/// range, since a system can write one too, and at load for a malformed
/// one or a ground with no map to stand in for.
#[test]
fn bad_ground_settings_fail_with_stable_codes() {
    let no_map = "[environment]\nground_albedo = [0.3, 0.2, 0.1]\n\n\
                  [[entity]]\nname = \"camera\"\n\n\
                  [entity.components.Transform]\n\n\
                  [entity.components.Camera]\ntarget = [1.0, 0.0, 0.0]\n"
        .to_string();
    let cases: Vec<(String, &str, &str)> = vec![
        (
            scene("ground_albedo = [1.5, 0.2, 0.1]", 3.0),
            "RENDER_INVALID_ENVIRONMENT",
            "ground_albedo",
        ),
        (
            scene("ground_albedo = [0.3, -0.1, 0.1]", 3.0),
            "RENDER_INVALID_ENVIRONMENT",
            "ground_albedo",
        ),
        (
            scene("ground_albedo = [0.3, 0.2, nan]", 3.0),
            "RENDER_INVALID_ENVIRONMENT",
            "ground_albedo",
        ),
        (
            scene("ground_albedo = [0.3, 0.2]", 3.0),
            "SCENE_PARSE_ERROR",
            "ground_albedo",
        ),
        (
            scene("ground_albedo = \"brown\"", 3.0),
            "SCENE_PARSE_ERROR",
            "ground_albedo",
        ),
        (no_map, "SCENE_PARSE_ERROR", "ground_albedo"),
    ];
    for (scene_text, code, needle) in cases {
        let (mut cmd, _) = render_command(&scene_text);
        let output = cmd.assert().failure().get_output().stderr.clone();
        let stderr = String::from_utf8_lossy(&output);
        let json: serde_json::Value = serde_json::from_str(
            stderr
                .lines()
                .find(|l| l.starts_with('{'))
                .unwrap_or_else(|| panic!("no JSON error for {scene_text}: {stderr}")),
        )
        .unwrap();
        assert_eq!(json["error"]["code"], code, "{scene_text}: {stderr}");
        assert!(
            json["error"]["message"].as_str().unwrap().contains(needle),
            "{scene_text}: {stderr}"
        );
    }
}
