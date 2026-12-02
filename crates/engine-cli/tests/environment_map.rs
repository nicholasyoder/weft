//! HDR environment maps (ADR-0025): `.hdr`/`.exr` import, and the sky the
//! renderer draws from them. The golden image lives in `render.rs`; these
//! check the behavior a golden can't pin down on its own (orientation,
//! rotation sign, intensity, structured errors).

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;

const ASSETS_DIR: &str = "tests/fixtures/assets";
const SKY_HDR: &str = "tests/fixtures/hdr/test_sky.hdr";
/// `tests/fixtures/hdr/test_sky.hdr`, already imported into `ASSETS_DIR`.
const SKY_HASH: &str = "fb265f059bc1b2c95cf5f7232dbfedfdbd0ea884d5a92019f9b05c24316863a4";
/// A plain PNG texture in `ASSETS_DIR` (the Cesium logo).
const PNG_TEXTURE_HASH: &str = "2ee1a0310d92cfcca69dcb3c0380e9612828f47172f8cb3b394ea0ddfb9f11e0";

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("engine-cli-envmap-test-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A scene with just a camera at the origin looking along `forward`, and
/// the given `[environment]` table body.
fn sky_scene(environment: &str, forward: [f32; 3]) -> String {
    format!(
        "[environment]\n{environment}\n\n\
         [[entity]]\nname = \"camera\"\n\n\
         [entity.components.Transform]\nposition = [0.0, 0.0, 0.0]\n\n\
         [entity.components.Camera]\ntarget = [{}, {}, {}]\nfov_y_degrees = 30.0\n",
        forward[0], forward[1], forward[2]
    )
}

fn render_command(scene_text: &str) -> (Command, PathBuf) {
    let dir = scratch_dir();
    let scene = dir.join("scene.toml");
    std::fs::write(&scene, scene_text).unwrap();
    let out = dir.join("out.png");
    let mut cmd = Command::cargo_bin("engine").unwrap();
    cmd.env_remove("DISPLAY").args([
        "render",
        scene.to_str().unwrap(),
        "--to",
        out.to_str().unwrap(),
        "--assets-dir",
        ASSETS_DIR,
        "--width",
        "32",
        "--height",
        "32",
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

fn center(image: &image::RgbaImage) -> [u8; 4] {
    image.get_pixel(16, 16).0
}

fn mean_luma(image: &image::RgbaImage) -> f64 {
    let sum: f64 = image
        .pixels()
        .map(|p| 0.2126 * p[0] as f64 + 0.7152 * p[1] as f64 + 0.0722 * p[2] as f64)
        .sum();
    sum / (image.width() * image.height()) as f64
}

/// Toward the fixture's sun: +X, 25 degrees up.
const TOWARD_SUN: [f32; 3] = [1.0, 0.4663, 0.0];

/// The fixture map with its sun (radiance 50) left in the sky: a lighting
/// clamp above it means it isn't taken out as the map's sun (ADR-0042),
/// so these tests can use it to find the map's orientation.
fn map_with_visible_sun() -> String {
    format!("map = \"{SKY_HASH}\"\nmap_lighting_clamp = 100.0")
}

fn is_sun(pixel: [u8; 4]) -> bool {
    pixel[0] > 240 && pixel[1] > 240 && pixel[2] > 230
}

#[test]
fn the_sky_fills_the_background_with_sky_above_and_ground_below() {
    let image = render(&sky_scene(
        &format!("map = \"{SKY_HASH}\""),
        [0.0, 0.0, -1.0],
    ));
    let top = image.get_pixel(16, 1).0;
    let bottom = image.get_pixel(16, 30).0;
    assert!(
        top[2] > top[0],
        "upper half should be blue sky, got {top:?}"
    );
    assert!(
        bottom[0] > bottom[2],
        "lower half should be brown ground, got {bottom:?}"
    );

    let no_map = render(&sky_scene("", [0.0, 0.0, -1.0]));
    assert_ne!(image, no_map, "a map must replace the flat clear color");
}

#[test]
fn the_equirect_center_faces_plus_x() {
    let toward = render(&sky_scene(&map_with_visible_sun(), TOWARD_SUN));
    assert!(
        is_sun(center(&toward)),
        "sun expected at +X: {:?}",
        center(&toward)
    );

    let away = render(&sky_scene(&map_with_visible_sun(), [-1.0, 0.4663, 0.0]));
    assert!(!is_sun(center(&away)), "no sun at -X: {:?}", center(&away));
}

#[test]
fn map_rotation_turns_the_sky_counter_clockwise_seen_from_above() {
    // +X rotated 90 degrees counter-clockwise (seen from above) lands on -Z.
    let toward_minus_z = [0.0, 0.4663, -1.0];
    let rotated = render(&sky_scene(
        &format!("{}\nmap_rotation = 90.0", map_with_visible_sun()),
        toward_minus_z,
    ));
    assert!(
        is_sun(center(&rotated)),
        "sun expected at -Z after +90: {:?}",
        center(&rotated)
    );

    let opposite = render(&sky_scene(
        &format!("{}\nmap_rotation = -90.0", map_with_visible_sun()),
        toward_minus_z,
    ));
    assert!(!is_sun(center(&opposite)));
}

#[test]
fn map_intensity_scales_sky_brightness() {
    let at = |intensity: f32| {
        mean_luma(&render(&sky_scene(
            &format!("map = \"{SKY_HASH}\"\nmap_intensity = {intensity:?}"),
            [0.0, 0.0, -1.0],
        )))
    };
    let (dark, normal, bright) = (at(0.0), at(1.0), at(4.0));
    assert!(
        dark < 1.0,
        "zero intensity should be black, mean luma {dark}"
    );
    assert!(
        dark < normal && normal < bright,
        "{dark} < {normal} < {bright}"
    );
}

#[test]
fn a_negative_map_intensity_is_a_structured_error() {
    let (mut cmd, _) = render_command(&sky_scene(
        &format!("map = \"{SKY_HASH}\"\nmap_intensity = -1.0"),
        [0.0, 0.0, -1.0],
    ));
    cmd.assert()
        .failure()
        .stderr(predicates::str::contains("RENDER_INVALID_ENVIRONMENT"))
        .stderr(predicates::str::contains("map_intensity"));
}

#[test]
fn a_texture_hash_used_as_a_map_is_a_structured_error() {
    let (mut cmd, _) = render_command(&sky_scene(
        &format!("map = \"{PNG_TEXTURE_HASH}\""),
        [0.0, 0.0, -1.0],
    ));
    cmd.assert()
        .failure()
        .stderr(predicates::str::contains("RENDER_ASSET_ERROR"))
        .stderr(predicates::str::contains("not an environment map"));
}

#[test]
fn an_unknown_map_hash_is_a_structured_error() {
    let missing = "00".repeat(32);
    let (mut cmd, _) = render_command(&sky_scene(
        &format!("map = \"{missing}\""),
        [0.0, 0.0, -1.0],
    ));
    cmd.assert()
        .failure()
        .stderr(predicates::str::contains("RENDER_ASSET_ERROR"));
}

#[test]
fn a_misspelled_environment_key_fails_instead_of_being_ignored() {
    let (mut cmd, _) = render_command(&sky_scene(
        &format!("mapp = \"{SKY_HASH}\""),
        [0.0, 0.0, -1.0],
    ));
    cmd.assert()
        .failure()
        .stderr(predicates::str::contains("SCENE_PARSE_ERROR"))
        .stderr(predicates::str::contains("mapp"));
}

fn import_json(input: &std::path::Path, assets_dir: &std::path::Path) -> serde_json::Value {
    let output = Command::cargo_bin("engine")
        .unwrap()
        .args([
            "import",
            input.to_str().unwrap(),
            "--assets-dir",
            assets_dir.to_str().unwrap(),
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn importing_an_hdr_file_emits_an_environment_map_fragment() {
    let assets = scratch_dir();
    let json = import_json(SKY_HDR.as_ref(), &assets);
    let fragment = json["fragment"].as_str().unwrap();
    assert!(
        fragment.contains("[environment]"),
        "fragment should say where to paste: {fragment}"
    );
    assert!(
        fragment.contains(&format!("map = \"{SKY_HASH}\"")),
        "{fragment}"
    );

    // Deterministic: a second import yields the identical hash.
    let again = import_json(SKY_HDR.as_ref(), &assets);
    assert_eq!(json["fragment"], again["fragment"]);
}

#[test]
fn importing_an_exr_keeps_radiance_above_one() {
    let dir = scratch_dir();
    let exr = dir.join("sky.exr");
    let mut pixels = image::Rgb32FImage::new(4, 2);
    pixels.put_pixel(0, 0, image::Rgb([20.0, 2.0, 0.5]));
    pixels.put_pixel(3, 1, image::Rgb([0.25, 0.5, 1.0]));
    image::DynamicImage::ImageRgb32F(pixels).save(&exr).unwrap();

    let assets = dir.join("assets");
    let json = import_json(&exr, &assets);
    let fragment = json["fragment"].as_str().unwrap();
    let hash = fragment
        .split("map = \"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap();

    let blob = engine_assets::AssetStore::new(&assets).get(hash).unwrap();
    let map = engine_assets::environment_map::decode(&blob).unwrap();
    assert_eq!((map.width, map.height), (4, 2));
    let first = engine_assets::environment_map::decode_rgb9e5(map.texels[0]);
    assert!((first[0] - 20.0).abs() < 0.1, "{first:?}");
    let last = engine_assets::environment_map::decode_rgb9e5(map.texels[7]);
    assert_eq!(last, [0.25, 0.5, 1.0]);
}

#[test]
fn importing_an_oversized_environment_map_is_a_structured_error() {
    let dir = scratch_dir();
    let exr = dir.join("wide.exr");
    let width = engine_assets::environment_map::MAX_DIMENSION + 1;
    image::DynamicImage::ImageRgb32F(image::Rgb32FImage::new(width, 1))
        .save(&exr)
        .unwrap();
    Command::cargo_bin("engine")
        .unwrap()
        .args([
            "import",
            exr.to_str().unwrap(),
            "--assets-dir",
            dir.join("assets").to_str().unwrap(),
            "--format",
            "json",
        ])
        .assert()
        .failure()
        .stderr(predicates::str::contains("ASSET_ENVIRONMENT_MAP_ERROR"));
}
