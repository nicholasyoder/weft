//! Material UV transform (ADR-0028), proven through the real scene text
//! format → `engine import` → `engine render` path. A square-on cube face
//! textured with a 2×2 black/white quadrant pattern must show exactly the
//! tiling `uv * uv_scale + uv_offset` predicts at every sample point, and
//! bad values must fail loudly with a stable code.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;

const SIZE: u32 = 128;
const TEXTURE_SIZE: u32 = 64;

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "engine-cli-uv-transform-test-{}-{n}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The texture: black in the top-left and bottom-right quadrants, white in
/// the other two. `(x, y)` are texel coordinates, `y` down (image rows).
fn quadrant_is_white(x: u32, y: u32) -> bool {
    (x < TEXTURE_SIZE / 2) != (y < TEXTURE_SIZE / 2)
}

fn import_quadrant_texture(dir: &Path, assets_dir: &Path) -> String {
    let image = image::RgbaImage::from_fn(TEXTURE_SIZE, TEXTURE_SIZE, |x, y| {
        let v = if quadrant_is_white(x, y) { 255 } else { 0 };
        image::Rgba([v, v, v, 255])
    });
    let png = dir.join("quadrants.png");
    image.save(&png).unwrap();
    let output = Command::cargo_bin("engine")
        .unwrap()
        .args([
            "import",
            png.to_str().unwrap(),
            "--assets-dir",
            assets_dir.to_str().unwrap(),
            "--format",
            "json",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let json: serde_json::Value = serde_json::from_slice(&output).unwrap();
    let fragment = json["fragment"].as_str().unwrap();
    let start = fragment.find("texture = \"").unwrap() + "texture = \"".len();
    fragment[start..start + 64].to_string()
}

/// A unit cube with its +Z face square-on to a camera 1.5 units in front of
/// it. `material_extra` is appended verbatim to the `Material` table.
fn write_scene(dir: &Path, name: &str, texture: &str, material_extra: &str) -> PathBuf {
    let scene = dir.join(format!("{name}.toml"));
    std::fs::write(
        &scene,
        format!(
            "[[entity]]\nname = \"camera\"\n\n\
             [entity.components.Transform]\nposition = [0.0, 0.0, 2.0]\n\n\
             [entity.components.Camera]\ntarget = [0.0, 0.0, 0.0]\nfov_y_degrees = 45.0\n\n\
             [[entity]]\nname = \"cube\"\n\n\
             [entity.components.Transform]\nposition = [0.0, 0.0, 0.0]\n\n\
             [entity.components.MeshRef]\nmesh = \"cube\"\n\n\
             [entity.components.Material]\ncolor = [1.0, 1.0, 1.0]\nroughness = 1.0\n\
             texture = \"{texture}\"\n{material_extra}\n"
        ),
    )
    .unwrap();
    scene
}

fn render(scene: &Path, dir: &Path, assets_dir: &Path) -> Result<image::RgbaImage, String> {
    let out = dir.join(format!(
        "{}.png",
        scene.file_stem().unwrap().to_str().unwrap()
    ));
    let output = Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            scene.to_str().unwrap(),
            "--to",
            out.to_str().unwrap(),
            "--assets-dir",
            assets_dir.to_str().unwrap(),
            "--width",
            &SIZE.to_string(),
            "--height",
            &SIZE.to_string(),
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    Ok(image::open(&out).unwrap().into_rgba8())
}

/// Screen pixel of face coordinate `(fu, fv)` on the cube's +Z face, where
/// `fu` runs left→right and `fv` bottom→top (the built-in cube's own UV
/// layout). The face sits 1.5 units from a 45° camera, so it's parallel to
/// the image plane and the projection is exactly linear.
fn face_to_pixel(fu: f32, fv: f32) -> (u32, u32) {
    let half_extent = 1.5 * 22.5f32.to_radians().tan();
    let ndc_x = (fu - 0.5) / half_extent;
    let ndc_y = (fv - 0.5) / half_extent;
    let px = (ndc_x + 1.0) * 0.5 * SIZE as f32;
    let py = (1.0 - ndc_y) * 0.5 * SIZE as f32;
    (px as u32, py as u32)
}

/// What the quadrant texture shows at face coordinate `(fu, fv)` under the
/// transform: the mesh UV is `(fu, fv)`, the shader samples at
/// `uv * scale + offset`, and the sampler repeats.
fn expected_white(fu: f32, fv: f32, scale: [f32; 2], offset: [f32; 2]) -> bool {
    let u = (fu * scale[0] + offset[0]).rem_euclid(1.0);
    let v = (fv * scale[1] + offset[1]).rem_euclid(1.0);
    quadrant_is_white(
        (u * TEXTURE_SIZE as f32) as u32,
        (v * TEXTURE_SIZE as f32) as u32,
    )
}

/// Checks an 8×8 grid of samples at odd sixteenths of the face. Every
/// transform below puts its quadrant edges on multiples of 1/8, so each
/// sample is ≥ 1/16 of the face (~6 px) away from any edge.
fn assert_tiling(image: &image::RgbaImage, scale: [f32; 2], offset: [f32; 2]) {
    let mut black_max = 0u8;
    let mut white_min = 255u8;
    for i in 0..8 {
        for j in 0..8 {
            let fu = (2 * i + 1) as f32 / 16.0;
            let fv = (2 * j + 1) as f32 / 16.0;
            let (px, py) = face_to_pixel(fu, fv);
            let red = image.get_pixel(px, py).0[0];
            if expected_white(fu, fv, scale, offset) {
                white_min = white_min.min(red);
            } else {
                black_max = black_max.max(red);
            }
        }
    }
    assert!(
        white_min > black_max.saturating_add(60),
        "uv_scale {scale:?}, uv_offset {offset:?}: samples expected white (min red {white_min}) \
         aren't clearly brighter than samples expected black (max red {black_max})"
    );
}

#[test]
fn uv_scale_and_offset_tile_the_texture_as_predicted() {
    let dir = scratch_dir();
    let assets_dir = dir.join("assets");
    let texture = import_quadrant_texture(&dir, &assets_dir);

    let cases: [([f32; 2], [f32; 2]); 6] = [
        ([1.0, 1.0], [0.0, 0.0]),
        ([2.0, 1.0], [0.0, 0.0]),
        ([1.0, 4.0], [0.0, 0.0]),
        ([1.0, 1.0], [0.25, 0.0]),
        ([2.0, 2.0], [0.25, -0.75]),
        ([4.0, 4.0], [3.5, 0.0]),
    ];
    for (n, (scale, offset)) in cases.into_iter().enumerate() {
        let extra = format!("uv_scale = {scale:?}\nuv_offset = {offset:?}");
        let scene = write_scene(&dir, &format!("case{n}"), &texture, &extra);
        let image = render(&scene, &dir, &assets_dir).unwrap();
        assert_tiling(&image, scale, offset);
    }

    std::fs::remove_dir_all(&dir).ok();
}

/// Leaving both fields out must render byte-identically to spelling out
/// the defaults: the transform is an exact no-op, not an approximate one.
#[test]
fn omitted_uv_fields_render_identically_to_explicit_defaults() {
    let dir = scratch_dir();
    let assets_dir = dir.join("assets");
    let texture = import_quadrant_texture(&dir, &assets_dir);

    let omitted = write_scene(&dir, "omitted", &texture, "");
    let explicit = write_scene(
        &dir,
        "explicit",
        &texture,
        "uv_scale = [1.0, 1.0]\nuv_offset = [0.0, 0.0]",
    );
    let a = render(&omitted, &dir, &assets_dir).unwrap();
    let b = render(&explicit, &dir, &assets_dir).unwrap();
    assert!(a == b, "explicit default UV transform changed the render");

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn uv_fields_round_trip_through_inspect() {
    let dir = scratch_dir();
    let scene = write_scene(
        &dir,
        "inspect",
        "unused",
        "uv_scale = [10.0, 2.5]\nuv_offset = [0.25, -0.5]",
    );
    let output = Command::cargo_bin("engine")
        .unwrap()
        .args([
            "inspect",
            "--scene",
            scene.to_str().unwrap(),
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
    let material = json["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|e| e["components"].get("Material"))
        .expect("the cube's Material should be in the dump");
    assert_eq!(material["uv_scale"], serde_json::json!([10.0, 2.5]));
    assert_eq!(material["uv_offset"], serde_json::json!([0.25, -0.5]));

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn bad_uv_values_fail_loudly_with_stable_codes() {
    let dir = scratch_dir();
    let assets_dir = dir.join("assets");
    let texture = import_quadrant_texture(&dir, &assets_dir);

    let cases = [
        // Parse-level: wrong shape, a misspelled key, TOML nan.
        ("one_component", "uv_scale = [2.0]", "SCENE_COMPONENT_ERROR"),
        (
            "misspelled",
            "uv_scael = [2.0, 2.0]",
            "SCENE_COMPONENT_ERROR",
        ),
        (
            "nan_offset",
            "uv_offset = [nan, 0.0]",
            "SCENE_COMPONENT_ERROR",
        ),
        // Value-level: tiling needs a positive scale.
        (
            "zero_scale",
            "uv_scale = [0.0, 1.0]",
            "RENDER_INVALID_MATERIAL",
        ),
        (
            "negative_scale",
            "uv_scale = [1.0, -1.0]",
            "RENDER_INVALID_MATERIAL",
        ),
    ];
    for (name, extra, code) in cases {
        let scene = write_scene(&dir, name, &texture, extra);
        let stderr = render(&scene, &dir, &assets_dir)
            .err()
            .unwrap_or_else(|| panic!("{name}: `{extra}` should fail to render"));
        // The last line: some Vulkan drivers print warnings to stderr first.
        let line = stderr.trim().lines().last().unwrap_or_default();
        let json: serde_json::Value = serde_json::from_str(line)
            .unwrap_or_else(|e| panic!("{name}: stderr isn't JSON ({e}): {stderr}"));
        assert_eq!(json["error"]["code"], code, "{name}: {stderr}");
    }

    std::fs::remove_dir_all(&dir).ok();
}
