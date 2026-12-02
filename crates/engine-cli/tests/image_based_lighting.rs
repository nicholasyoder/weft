//! Image-based lighting (ADR-0031), through `engine render`: an imported
//! environment map lights surfaces, by roughness, in the map's own
//! orientation, with its sun clamped out of the lighting. The goldens in
//! `render.rs` pin the look; these pin the behavior.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;

const ASSETS_DIR: &str = "tests/fixtures/assets";
/// `tests/fixtures/hdr/test_sky.hdr`: blue sky, brown ground, and a
/// radiance-50 sun at +X, 25 degrees up.
const SKY_HASH: &str = "fb265f059bc1b2c95cf5f7232dbfedfdbd0ea884d5a92019f9b05c24316863a4";

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("engine-cli-ibl-test-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// One shape of `material` at the origin, a camera at `camera` looking at
/// it, the given `[environment]` body, and a zero-intensity `Light`, so
/// every lit pixel comes from the environment.
fn scene(environment: &str, camera: [f32; 3], mesh: &str, material: &str) -> String {
    format!(
        "[environment]\n{environment}\n\n\
         [[entity]]\nname = \"camera\"\n\
         [entity.components.Transform]\nposition = [{}, {}, {}]\n\
         [entity.components.Camera]\ntarget = [0.0, 0.0, 0.0]\nfov_y_degrees = 30.0\n\n\
         [[entity]]\nname = \"shape\"\n\
         [entity.components.Transform]\n\
         [entity.components.MeshRef]\nmesh = \"{mesh}\"\n\
         [entity.components.Material]\n{material}\n\n\
         [[entity]]\nname = \"no_sun\"\n\
         [entity.components.Transform]\n\
         [entity.components.Light]\ntype = \"directional\"\ndirection = [0.0, -1.0, 0.0]\n\
         color = [1.0, 1.0, 1.0]\nintensity = 0.0\n",
        camera[0], camera[1], camera[2]
    )
}

fn render_command(scene_text: &str, assets_dir: &str) -> (Command, PathBuf) {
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
        assets_dir,
        "--width",
        "48",
        "--height",
        "48",
        "--format",
        "json",
    ]);
    (cmd, out)
}

fn render(scene_text: &str) -> image::RgbaImage {
    let (mut cmd, out) = render_command(scene_text, ASSETS_DIR);
    cmd.assert().success();
    image::open(&out).unwrap().into_rgba8()
}

fn luma(p: &image::Rgba<u8>) -> f64 {
    0.2126 * p[0] as f64 + 0.7152 * p[1] as f64 + 0.0722 * p[2] as f64
}

/// Brightest luma in the central `2r x 2r` block.
fn center_peak(image: &image::RgbaImage, r: u32) -> f64 {
    let c = image.width() / 2;
    let mut peak: f64 = 0.0;
    for y in c - r..c + r {
        for x in c - r..c + r {
            peak = peak.max(luma(image.get_pixel(x, y)));
        }
    }
    peak
}

fn mean_luma(image: &image::RgbaImage) -> f64 {
    image.pixels().map(luma).sum::<f64>() / (image.width() * image.height()) as f64
}

const MIRROR: &str = "color = [0.95, 0.95, 0.95]\nmetallic = 1.0\nroughness = 0.0";

/// Seen from +X, a mirror sphere's center reflects +X, where the map's sun
/// is: a bright highlight just above center. Rotating the map 180 degrees
/// moves the sun behind the camera's view of the sphere, and the highlight
/// goes. Pins the prefiltered cube's orientation and `map_rotation`'s
/// sign to the visible sky's (ADR-0025's convention).
#[test]
fn a_mirror_sphere_reflects_the_maps_sun_where_the_sky_shows_it() {
    let at = |rotation: f32| {
        render(&scene(
            &format!("map = \"{SKY_HASH}\"\nmap_rotation = {rotation:?}"),
            [3.0, 0.0, 0.0],
            "sphere",
            MIRROR,
        ))
    };
    let facing = center_peak(&at(0.0), 6);
    let turned = center_peak(&at(180.0), 6);
    // The turned sphere's center mirrors the bright white horizon instead
    // (luma ~200), so the sun is what pushes past it.
    assert!(facing > 235.0, "sun highlight expected, peak luma {facing}");
    assert!(
        turned < facing - 30.0,
        "no sun after a 180-degree turn: {turned} vs {facing}"
    );
}

/// Roughness picks the prefiltered mip: the same sun highlight spreads and
/// dims on a rough metal sphere, but the sphere is still lit.
#[test]
fn rougher_spheres_blur_the_maps_sun() {
    let at = |roughness: f32| {
        render(&scene(
            &format!("map = \"{SKY_HASH}\""),
            [3.0, 0.0, 0.0],
            "sphere",
            &format!("color = [0.95, 0.95, 0.95]\nmetallic = 1.0\nroughness = {roughness:?}"),
        ))
    };
    let smooth = center_peak(&at(0.05), 6);
    let rough = center_peak(&at(0.7), 6);
    assert!(
        smooth > rough + 30.0,
        "roughness should blur the highlight: {smooth} vs {rough}"
    );
    assert!(
        rough > 40.0,
        "a rough metal is still lit by the sky: {rough}"
    );
}

/// A white floor seen from above, lit only by the map.
fn floor_under_the_sky(environment: &str) -> f64 {
    mean_luma(&render(&scene(
        &format!("map = \"{SKY_HASH}\"\n{environment}"),
        [0.0, 3.0, 0.01],
        "plane",
        "color = [0.8, 0.8, 0.8]",
    )))
}

/// `map_lighting_clamp` (default 16) keeps the radiance-50 sun out of the
/// lighting, so it can't light surfaces the sun `Light`'s shadow covers.
/// Raising it lets the sun back in.
#[test]
fn the_maps_sun_lights_surfaces_only_when_the_clamp_allows() {
    let clamped = floor_under_the_sky("");
    let unclamped = floor_under_the_sky("map_lighting_clamp = 1000.0");
    assert!(
        unclamped > clamped + 5.0,
        "the sun should add light once unclamped: {unclamped} vs {clamped}"
    );
}

/// `map_intensity` scales the lighting as well as the sky.
#[test]
fn map_intensity_scales_the_lighting() {
    let off = floor_under_the_sky("map_intensity = 0.0");
    let normal = floor_under_the_sky("");
    let bright = floor_under_the_sky("map_intensity = 2.0");
    assert!(off < 1.0, "no environment, no light: {off}");
    assert!(
        off < normal && normal < bright,
        "{off} < {normal} < {bright}"
    );
}

/// The skinned pipeline shares the static one's fragment stage, IBL
/// included: switching environment lighting off darkens the skinned arm.
#[test]
fn skinned_meshes_are_lit_by_the_environment_too() {
    let demo = std::fs::read_to_string("tests/fixtures/scenes/animation_demo.toml").unwrap();
    let at = |intensity: f32| {
        let (mut cmd, out) = render_command(
            &format!("[environment]\nintensity = {intensity:?}\n\n{demo}"),
            "tests/fixtures/assets",
        );
        cmd.assert().success();
        // Over the arm's pixels only: it covers a small part of the frame.
        let image = image::open(&out).unwrap().into_rgba8();
        let background = *image.get_pixel(0, 0);
        let arm: Vec<f64> = image
            .pixels()
            .filter(|&&p| p != background)
            .map(luma)
            .collect();
        arm.iter().sum::<f64>() / arm.len() as f64
    };
    let (off, on) = (at(0.0), at(1.0));
    assert!(
        on > off + 5.0,
        "environment light on a skinned mesh: {on} vs {off}"
    );
}

#[test]
fn a_non_positive_lighting_clamp_is_a_structured_error() {
    let (mut cmd, _) = render_command(
        &scene(
            &format!("map = \"{SKY_HASH}\"\nmap_lighting_clamp = 0.0"),
            [3.0, 0.0, 0.0],
            "sphere",
            MIRROR,
        ),
        ASSETS_DIR,
    );
    cmd.assert()
        .failure()
        .stderr(predicates::str::contains("RENDER_INVALID_ENVIRONMENT"))
        .stderr(predicates::str::contains("map_lighting_clamp"));
}

/// With a map, the map is the environment, so a hemisphere field next to it
/// would silently do nothing. The scene fails to load instead.
#[test]
fn a_map_with_a_hemisphere_field_fails_to_load() {
    for field in [
        "sky_color = [0.5, 0.6, 0.8]",
        "ground_color = [0.3, 0.2, 0.1]",
        "intensity = 0.5",
    ] {
        let (mut cmd, _) = render_command(
            &scene(
                &format!("map = \"{SKY_HASH}\"\n{field}"),
                [3.0, 0.0, 0.0],
                "sphere",
                MIRROR,
            ),
            ASSETS_DIR,
        );
        let name = field.split(' ').next().unwrap();
        cmd.assert()
            .failure()
            .stderr(predicates::str::contains("SCENE_PARSE_ERROR"))
            .stderr(predicates::str::contains(name));
    }
}

/// Likewise, a map-only setting with no map to apply it to.
#[test]
fn a_map_setting_without_a_map_fails_to_load() {
    for field in [
        "map_intensity = 2.0",
        "map_rotation = 90.0",
        "map_lighting_clamp = 100.0",
    ] {
        let (mut cmd, _) =
            render_command(&scene(field, [3.0, 0.0, 0.0], "sphere", MIRROR), ASSETS_DIR);
        let name = field.split(' ').next().unwrap();
        cmd.assert()
            .failure()
            .stderr(predicates::str::contains("SCENE_PARSE_ERROR"))
            .stderr(predicates::str::contains(name));
    }
}
