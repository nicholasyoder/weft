//! Material UV transform (ADR-0028), proven through the real scene text
//! format → `engine import` → `engine render` path. A square-on cube face
//! textured with a 2×2 black/white quadrant pattern must show exactly the
//! tiling `uv * uv_scale + uv_offset` predicts at every sample point, and
//! bad values must fail loudly with a stable code. `uv_rotation` and
//! glTF's `KHR_texture_transform` (ADR-0049) are proven the same way: an
//! asymmetric texture lands where the extension's reference renderer puts
//! it, the normal map's tangent frame turns with it, and import carries a
//! glTF transform into a fragment that renders.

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
        "uv_scale = [10.0, 2.5]\nuv_offset = [0.25, -0.5]\nuv_rotation = 0.5",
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
    assert_eq!(material["uv_rotation"], serde_json::json!(0.5));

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
        ("nan_rotation", "uv_rotation = nan", "SCENE_COMPONENT_ERROR"),
        (
            "string_rotation",
            "uv_rotation = \"90deg\"",
            "SCENE_COMPONENT_ERROR",
        ),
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

/// One quadrant of an image: white where `x` and `y` are both in the
/// first half (the top-left, `y` down), black elsewhere. Unlike the 2×2
/// checker, every quarter turn of it is distinct.
fn corner_is_white(x: u32, y: u32) -> bool {
    x < TEXTURE_SIZE / 2 && y < TEXTURE_SIZE / 2
}

fn import_corner_texture(dir: &Path, assets_dir: &Path) -> String {
    let image = image::RgbaImage::from_fn(TEXTURE_SIZE, TEXTURE_SIZE, |x, y| {
        let v = if corner_is_white(x, y) { 255 } else { 0 };
        image::Rgba([v, v, v, 255])
    });
    let png = dir.join("corner.png");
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

/// KHR_texture_transform as the Khronos reference renderer evaluates it
/// (`translation * rotation * scale`, its rotation matrix column-major
/// `[c, -s, 0, s, c, 0, 0, 0, 1]`): u' = c·su·u + s·sv·v + ou and
/// v' = −s·su·u + c·sv·v + ov.
fn expected_corner_white(
    fu: f32,
    fv: f32,
    scale: [f32; 2],
    rotation: f32,
    offset: [f32; 2],
) -> bool {
    let (s, c) = (rotation as f64).sin_cos();
    let (su, sv) = (fu as f64 * scale[0] as f64, fv as f64 * scale[1] as f64);
    let u = (c * su + s * sv + offset[0] as f64).rem_euclid(1.0);
    let v = (-s * su + c * sv + offset[1] as f64).rem_euclid(1.0);
    corner_is_white(
        (u * TEXTURE_SIZE as f64) as u32,
        (v * TEXTURE_SIZE as f64) as u32,
    )
}

/// Quarter turns, alone and with a scale and offset, and the chain-link
/// fence's own transform (alley P4), each checked on the 8×8 grid of
/// samples. Each case's edges land on multiples of 1/8 of the face.
#[test]
fn uv_rotation_turns_the_texture_as_khr_texture_transform_does() {
    let dir = scratch_dir();
    let assets_dir = dir.join("assets");
    let texture = import_corner_texture(&dir, &assets_dir);
    let quarter = std::f32::consts::FRAC_PI_2;

    let cases: [([f32; 2], f32, [f32; 2]); 6] = [
        ([1.0, 1.0], 0.0, [0.0, 0.0]),
        ([1.0, 1.0], quarter, [0.0, 0.0]),
        ([1.0, 1.0], -quarter, [0.0, 0.0]),
        ([1.0, 1.0], 2.0 * quarter, [0.0, 0.0]),
        ([2.0, 1.0], quarter, [0.25, 0.5]),
        ([4.0, 4.0], quarter, [-4.0, 1.0]),
    ];
    for (n, (scale, rotation, offset)) in cases.into_iter().enumerate() {
        let extra =
            format!("uv_scale = {scale:?}\nuv_rotation = {rotation:?}\nuv_offset = {offset:?}");
        let scene = write_scene(&dir, &format!("rotated{n}"), &texture, &extra);
        let image = render(&scene, &dir, &assets_dir).unwrap();
        let mut black_max = 0u8;
        let mut white_min = 255u8;
        let mut whites = 0;
        for i in 0..8 {
            for j in 0..8 {
                let fu = (2 * i + 1) as f32 / 16.0;
                let fv = (2 * j + 1) as f32 / 16.0;
                let (px, py) = face_to_pixel(fu, fv);
                let red = image.get_pixel(px, py).0[0];
                if expected_corner_white(fu, fv, scale, rotation, offset) {
                    white_min = white_min.min(red);
                    whites += 1;
                } else {
                    black_max = black_max.max(red);
                }
            }
        }
        assert!(
            whites > 0 && whites < 64,
            "case {n}: degenerate expectation"
        );
        assert!(
            white_min > black_max.saturating_add(60),
            "case {n} ({extra}): samples expected white (min red {white_min}) aren't clearly \
             brighter than samples expected black (max red {black_max})"
        );
    }

    std::fs::remove_dir_all(&dir).ok();
}

/// Imports a constant tangent-space normal map tilted by `(x, y)`.
fn import_tilted_normal_map(dir: &Path, assets_dir: &Path, name: &str, rgb: [u8; 3]) -> String {
    let image = image::RgbaImage::from_pixel(8, 8, image::Rgba([rgb[0], rgb[1], rgb[2], 255]));
    let png = dir.join(format!("{name}.png"));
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

/// The normal map's tangent frame turns with the UVs (ADR-0049). With a
/// quarter turn, u' runs along the face's v, so a map tilting its normals
/// toward +u' must tilt them toward the face's +v (up): the same as an
/// unrotated map tilting toward +v, and unlike one tilting toward +u. A
/// light from above and in front makes up-tilted normals bright and
/// sideways-tilted ones dimmer than flat.
#[test]
fn a_rotated_normal_map_turns_its_tangent_frame_with_the_uvs() {
    let dir = scratch_dir();
    let assets_dir = dir.join("assets");
    let toward_u = import_tilted_normal_map(&dir, &assets_dir, "toward_u", [204, 128, 230]);
    let toward_v = import_tilted_normal_map(&dir, &assets_dir, "toward_v", [128, 204, 230]);
    let white = import_corner_texture(&dir, &assets_dir);

    let mean_red = |name: &str, normal: &str, rotation: f32| {
        let extra = format!(
            "normal_texture = \"{normal}\"\nuv_rotation = {rotation:?}\n\n\
             [[entity]]\nname = \"light\"\n\n[entity.components.Transform]\n\n\
             [entity.components.Light]\ntype = \"directional\"\n\
             direction = [0.0, -0.7071, -0.7071]\ncolor = [1.0, 1.0, 1.0]\nintensity = 0.8\n"
        );
        // Untextured: the corner texture is only there to give
        // `write_scene` a hash; drop it so the face is uniform white.
        let scene = write_scene(&dir, name, &white, &extra);
        let text = std::fs::read_to_string(&scene)
            .unwrap()
            .replace(&format!("texture = \"{white}\"\n"), "");
        std::fs::write(&scene, text).unwrap();
        let image = render(&scene, &dir, &assets_dir).unwrap();
        let mut sum = 0.0;
        let mut count = 0.0;
        for i in 2..14 {
            for j in 2..14 {
                let (px, py) = face_to_pixel(i as f32 / 16.0, j as f32 / 16.0);
                sum += image.get_pixel(px, py).0[0] as f64;
                count += 1.0;
            }
        }
        sum / count
    };

    let rotated_u = mean_red("rotated_u", &toward_u, std::f32::consts::FRAC_PI_2);
    let plain_v = mean_red("plain_v", &toward_v, 0.0);
    let plain_u = mean_red("plain_u", &toward_u, 0.0);
    assert!(
        plain_v > plain_u + 10.0,
        "the setup should tell the tilts apart: +v {plain_v}, +u {plain_u} (rotated +u {rotated_u})"
    );
    assert!(
        (rotated_u - plain_v).abs() < 3.0,
        "a quarter-turned +u tilt should light like a +v tilt ({plain_v}), got {rotated_u} \
         (an unturned +u tilt is {plain_u})"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// `box_texture_transform.gltf` (the engine-assets fixture) and the files
/// it references, copied to `dir`; `edit` changes its material first.
fn transform_gltf(dir: &Path, edit: impl FnOnce(&mut serde_json::Value)) -> PathBuf {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../engine-assets/tests/fixtures");
    for file in [
        "BoxTextured0.bin",
        "CesiumLogoFlat.png",
        "mr_checker.png",
        "normal_checker.png",
    ] {
        std::fs::copy(fixtures.join(file), dir.join(file)).unwrap();
    }
    let mut gltf: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fixtures.join("box_texture_transform.gltf")).unwrap(),
    )
    .unwrap();
    edit(&mut gltf["materials"][0]);
    let path = dir.join("transformed.gltf");
    std::fs::write(&path, serde_json::to_string(&gltf).unwrap()).unwrap();
    path
}

/// `engine import` of a glTF that requires KHR_texture_transform (alley
/// P4): the fragment carries the material's one transform and
/// `double_sided`, and renders. Textures that disagree fail with
/// `ASSET_GLTF_TEXTURE_TRANSFORM`, each texture's transform in `context`.
#[test]
fn import_carries_a_gltf_texture_transform_into_a_renderable_fragment() {
    let dir = scratch_dir();
    let assets_dir = dir.join("assets");
    let gltf = transform_gltf(&dir, |_| {});
    let output = Command::cargo_bin("engine")
        .unwrap()
        .args([
            "import",
            gltf.to_str().unwrap(),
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
    for line in [
        "uv_scale = [2.000000, 3.000000]\n",
        "uv_rotation = 0.500000\n",
        "uv_offset = [0.250000, -0.500000]\n",
        "double_sided = true\n",
    ] {
        assert!(fragment.contains(line), "missing `{line}` in:\n{fragment}");
    }
    let scene = dir.join("imported.toml");
    std::fs::write(
        &scene,
        format!(
            "[[entity]]\nname = \"camera\"\n\n[entity.components.Transform]\nposition = [1.5, 1.5, 3.0]\n\n\
             [entity.components.Camera]\ntarget = [0.0, 0.0, 0.0]\n\n{fragment}"
        ),
    )
    .unwrap();
    render(&scene, &dir, &assets_dir).unwrap();

    let differs = transform_gltf(&dir, |m| {
        m["normalTexture"]["extensions"]["KHR_texture_transform"]["offset"] =
            serde_json::json!([0.0, 0.0]);
    });
    let output = Command::cargo_bin("engine")
        .unwrap()
        .args([
            "import",
            differs.to_str().unwrap(),
            "--assets-dir",
            assets_dir.to_str().unwrap(),
            "--format",
            "json",
        ])
        .assert()
        .failure()
        .get_output()
        .stderr
        .clone();
    let stderr = String::from_utf8_lossy(&output);
    let json: serde_json::Value =
        serde_json::from_str(stderr.trim().lines().last().unwrap()).unwrap();
    let error = &json["error"];
    assert_eq!(error["code"], "ASSET_GLTF_TEXTURE_TRANSFORM", "{stderr}");
    assert_eq!(
        error["context"]["material"],
        "material 'Transformed' (index 0)"
    );
    assert_eq!(
        error["context"]["textures"]["normal"]["offset"],
        serde_json::json!([0.0, 0.0])
    );
    assert_eq!(
        error["context"]["textures"]["base_color"]["offset"],
        serde_json::json!([0.25, -0.5])
    );

    std::fs::remove_dir_all(&dir).ok();
}
