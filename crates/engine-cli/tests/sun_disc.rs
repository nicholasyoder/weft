//! The sun disc at the directional light (ADR-0042): each environment
//! map's own sun is taken out of the visible sky, and one disc is drawn
//! where the shadow-casting `Light` comes from. The golden image is in
//! `render.rs`; these check what a golden can't pin down on its own (the
//! disc following the light, one sun mid-crossfade, the settings, and
//! structured errors).

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;

const ASSETS_DIR: &str = "tests/fixtures/assets";
/// `tests/fixtures/hdr/test_sky.hdr`: a sun of radiance 50 at +X, 25° up.
const DAY_HASH: &str = "fb265f059bc1b2c95cf5f7232dbfedfdbd0ea884d5a92019f9b05c24316863a4";
/// `tests/fixtures/hdr/test_dusk.hdr`: a sun of radiance 40 at +Z, 8° up.
const DUSK_HASH: &str = "f3175792e14d98c801e79c4bff041ee16541825d9557518960accddf642a0ea6";

/// Toward the day map's sun: +X, 25° up.
const TOWARD_DAY_SUN: [f32; 3] = [1.0, 0.4663, 0.0];
/// Toward the dusk map's sun: +Z, 8° up.
const TOWARD_DUSK_SUN: [f32; 3] = [0.0, 0.1405, 1.0];
/// Somewhere neither map has a sun: −Z, 40° up.
const ELSEWHERE: [f32; 3] = [0.0, 0.8391, -1.0];

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "engine-cli-sun-disc-test-{}-{n}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A light whose sun is toward `toward`, casting shadows or not.
fn sun_light(toward: [f32; 3], casts_shadow: bool) -> String {
    format!(
        "[[entity]]\nname = \"sun\"\n\n[entity.components.Transform]\n\n\
         [entity.components.Light]\ntype = \"directional\"\n\
         direction = [{}, {}, {}]\ncolor = [1.0, 0.95, 0.9]\nintensity = 3.0\n\
         casts_shadow = {casts_shadow}\n",
        -toward[0], -toward[1], -toward[2]
    )
}

/// A camera at the origin looking along `forward`, the `[environment]`
/// body, and any extra entities.
fn scene(environment: &str, forward: [f32; 3], extra: &str) -> String {
    format!(
        "[environment]\n{environment}\n\n\
         [[entity]]\nname = \"camera\"\n\n\
         [entity.components.Transform]\nposition = [0.0, 0.0, 0.0]\n\n\
         [entity.components.Camera]\ntarget = [{}, {}, {}]\nfov_y_degrees = 30.0\n\n{extra}",
        forward[0], forward[1], forward[2]
    )
}

fn render_command(scene_text: &str, size: u32) -> (Command, PathBuf) {
    let dir = scratch_dir();
    let scene = dir.join("scene.toml");
    std::fs::write(&scene, scene_text).unwrap();
    let out = dir.join("out.png");
    let size = size.to_string();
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

fn render(scene_text: &str, size: u32) -> image::RgbaImage {
    let (mut cmd, out) = render_command(scene_text, size);
    cmd.assert().success();
    image::open(&out).unwrap().into_rgba8()
}

fn center(image: &image::RgbaImage) -> [u8; 4] {
    image.get_pixel(image.width() / 2, image.height() / 2).0
}

/// Tone-mapped to white: a sun.
fn is_sun(pixel: [u8; 4]) -> bool {
    pixel[0] > 240 && pixel[1] > 240 && pixel[2] > 230
}

fn count_sun_pixels(image: &image::RgbaImage) -> usize {
    image.pixels().filter(|p| is_sun(p.0)).count()
}

fn day() -> String {
    format!("map = \"{DAY_HASH}\"")
}

#[test]
fn the_maps_own_sun_is_gone_from_the_sky() {
    // No shadow caster, so no disc: what's left where the map's sun was
    // is sky.
    let image = render(&scene(&day(), TOWARD_DAY_SUN, ""), 32);
    assert_eq!(count_sun_pixels(&image), 0, "center {:?}", center(&image));
    // Raising the clamp above it keeps it, as it does for the lighting.
    let kept = render(
        &scene(
            &format!("{}\nmap_lighting_clamp = 100.0", day()),
            TOWARD_DAY_SUN,
            "",
        ),
        32,
    );
    assert!(is_sun(center(&kept)), "{:?}", center(&kept));
}

#[test]
fn a_disc_is_drawn_where_the_shadow_casting_light_comes_from() {
    let light = sun_light(ELSEWHERE, true);
    let toward = render(&scene(&day(), ELSEWHERE, &light), 32);
    assert!(is_sun(center(&toward)), "{:?}", center(&toward));
    // Only there: at the default half degree it's a pixel or two.
    assert!(
        count_sun_pixels(&toward) <= 4,
        "{}",
        count_sun_pixels(&toward)
    );
    // And not where the map's sun was.
    let at_map_sun = render(&scene(&day(), TOWARD_DAY_SUN, &light), 32);
    assert_eq!(count_sun_pixels(&at_map_sun), 0);
}

#[test]
fn the_disc_follows_the_light() {
    for toward in [ELSEWHERE, TOWARD_DUSK_SUN, [-1.0, 0.3, 0.2]] {
        let image = render(&scene(&day(), toward, &sun_light(toward, true)), 32);
        assert!(is_sun(center(&image)), "{toward:?}: {:?}", center(&image));
    }
}

#[test]
fn only_the_shadow_casting_light_gets_a_disc() {
    let image = render(&scene(&day(), ELSEWHERE, &sun_light(ELSEWHERE, false)), 32);
    assert_eq!(count_sun_pixels(&image), 0, "{:?}", center(&image));
}

#[test]
fn sun_disc_size_sets_the_disc_and_zero_turns_it_off() {
    let light = sun_light(ELSEWHERE, true);
    let pixels = |size: f32| {
        count_sun_pixels(&render(
            &scene(
                &format!("{}\nsun_disc_size = {size:?}", day()),
                ELSEWHERE,
                &light,
            ),
            64,
        ))
    };
    let (none, small, large) = (pixels(0.0), pixels(2.0), pixels(8.0));
    assert_eq!(none, 0);
    assert!(0 < small && small < large, "{small} < {large}");
}

/// The disc carries the light's color: dimmed by `sun_disc_intensity`
/// so it doesn't tone-map to white, an orange light's disc is warmer than
/// a white light's, and both are brighter than the sky beside them.
#[test]
fn a_dimmed_disc_shows_the_lights_color() {
    let disc = |color: &str| {
        let light = sun_light(ELSEWHERE, true).replace("[1.0, 0.95, 0.9]", color);
        let image = render(
            &scene(
                &format!("{}\nsun_disc_size = 6.0\nsun_disc_intensity = 0.004", day()),
                ELSEWHERE,
                &light,
            ),
            64,
        );
        (center(&image), image.get_pixel(32, 4).0)
    };
    let warmth = |p: [u8; 4]| i16::from(p[0]) - i16::from(p[2]);
    let (orange, sky) = disc("[1.0, 0.5, 0.1]");
    let (white, _) = disc("[1.0, 1.0, 1.0]");
    assert!(
        warmth(orange) > warmth(white) + 20,
        "orange {orange:?} vs white {white:?}"
    );
    assert!(orange[0] > sky[0], "disc {orange:?} vs sky {sky:?}");
}

/// The P36 case: mid-crossfade, neither map's sun shows, and the light,
/// between them, is the one sun.
#[test]
fn mid_crossfade_the_light_is_the_only_sun() {
    let environment = format!(
        "map = \"{DAY_HASH}\"\nmap_b = \"{DUSK_HASH}\"\nmap_b_intensity = 1.5\nmap_blend = 0.5"
    );
    let between = [0.7, 0.2867, 0.7];
    let light = sun_light(between, true);
    for toward in [TOWARD_DAY_SUN, TOWARD_DUSK_SUN] {
        let image = render(&scene(&environment, toward, &light), 32);
        assert_eq!(
            count_sun_pixels(&image),
            0,
            "{toward:?}: {:?}",
            center(&image)
        );
    }
    let image = render(&scene(&environment, between, &light), 32);
    assert!(is_sun(center(&image)), "{:?}", center(&image));
}

#[test]
fn inspect_shows_the_sun_disc_settings() {
    let dir = scratch_dir();
    let path = dir.join("scene.toml");
    std::fs::write(
        &path,
        scene(&format!("{}\nsun_disc_size = 1.5", day()), ELSEWHERE, ""),
    )
    .unwrap();
    let output = Command::cargo_bin("engine")
        .unwrap()
        .args([
            "inspect",
            "--scene",
            path.to_str().unwrap(),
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
    assert_eq!(json["environment"]["sun_disc_size"], 1.5);
    assert_eq!(json["environment"]["sun_disc_intensity"], 1.0);
}

/// Bad values fail loudly, naming the key: at render, since a system can
/// write them too, and at load for a key with no map to draw a sky in.
#[test]
fn bad_sun_disc_settings_fail_with_stable_codes() {
    let cases: Vec<(String, &str, &str)> = vec![
        (
            format!("{}\nsun_disc_size = -1.0", day()),
            "RENDER_INVALID_ENVIRONMENT",
            "sun_disc_size",
        ),
        (
            format!("{}\nsun_disc_size = 91.0", day()),
            "RENDER_INVALID_ENVIRONMENT",
            "sun_disc_size",
        ),
        (
            format!("{}\nsun_disc_size = nan", day()),
            "RENDER_INVALID_ENVIRONMENT",
            "sun_disc_size",
        ),
        (
            format!("{}\nsun_disc_intensity = -0.5", day()),
            "RENDER_INVALID_ENVIRONMENT",
            "sun_disc_intensity",
        ),
        (
            format!("{}\nsun_disc_intensity = inf", day()),
            "RENDER_INVALID_ENVIRONMENT",
            "sun_disc_intensity",
        ),
        (
            "sun_disc_size = 1.0".to_string(),
            "SCENE_PARSE_ERROR",
            "sun_disc_size",
        ),
        (
            "sun_disc_intensity = 2.0".to_string(),
            "SCENE_PARSE_ERROR",
            "sun_disc_intensity",
        ),
    ];
    for (environment, code, needle) in cases {
        let (mut cmd, _) = render_command(
            &scene(&environment, ELSEWHERE, &sun_light(ELSEWHERE, true)),
            16,
        );
        let output = cmd.assert().failure().get_output().stderr.clone();
        let stderr = String::from_utf8_lossy(&output);
        let json: serde_json::Value = serde_json::from_str(
            stderr
                .lines()
                .find(|l| l.starts_with('{'))
                .unwrap_or_else(|| panic!("no JSON error for {environment}: {stderr}")),
        )
        .unwrap();
        assert_eq!(json["error"]["code"], code, "{environment}: {stderr}");
        assert!(
            json["error"]["message"].as_str().unwrap().contains(needle),
            "{environment}: {stderr}"
        );
    }
}
