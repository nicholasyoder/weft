//! Emissive materials (ADR-0037), proven through the real scene text format
//! → `engine import` → `engine render` path. A black cube in a scene with
//! every light and the environment turned off is black, except for what its
//! `Material.emissive` (times `emissive_texture`) adds after lighting, and
//! bad values fail loudly with a stable code.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;

const SIZE: u32 = 128;
const TEXTURE_SIZE: u32 = 64;

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "engine-cli-emissive-test-{}-{n}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Imports a texture that is black in its left half and white in its
/// right half, returning its content hash.
fn import_half_texture(dir: &Path, assets_dir: &Path) -> String {
    let image = image::RgbaImage::from_fn(TEXTURE_SIZE, TEXTURE_SIZE, |x, _| {
        let v = if x < TEXTURE_SIZE / 2 { 0 } else { 255 };
        image::Rgba([v, v, v, 255])
    });
    let png = dir.join("half.png");
    image.save(&png).unwrap();
    let json = import_json(&png, assets_dir);
    let fragment = json["fragment"].as_str().unwrap();
    let start = fragment.find("texture = \"").unwrap() + "texture = \"".len();
    fragment[start..start + 64].to_string()
}

fn import_json(input: &Path, assets_dir: &Path) -> serde_json::Value {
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
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    serde_json::from_slice(&output).unwrap()
}

/// No ambient light and one zero-intensity light (zero lights would bring
/// back the fallback sun): anything but emission renders black.
const DARK: &str = "[environment]\nsky_color = [0.0, 0.0, 0.0]\nground_color = [0.0, 0.0, 0.0]\n\
     intensity = 0.0\n\n\
     [[entity]]\nname = \"camera\"\n\n\
     [entity.components.Transform]\nposition = [0.0, 0.0, 2.0]\n\n\
     [entity.components.Camera]\ntarget = [0.0, 0.0, 0.0]\nfov_y_degrees = 45.0\n\n\
     [[entity]]\nname = \"off\"\n\n\
     [entity.components.Transform]\n\n\
     [entity.components.Light]\ntype = \"directional\"\ndirection = [0.0, 0.0, -1.0]\n\
     color = [1.0, 1.0, 1.0]\nintensity = 0.0\n\n";

/// A black unit cube whose +Z face is square-on to the camera.
/// `material_extra` is appended verbatim to its `Material` table, and
/// `entity_extra` after it (e.g. a `Script`).
fn write_scene(dir: &Path, name: &str, material_extra: &str, entity_extra: &str) -> PathBuf {
    let scene = dir.join(format!("{name}.toml"));
    std::fs::write(
        &scene,
        format!(
            "{DARK}[[entity]]\nname = \"cube\"\n\n\
             [entity.components.Transform]\nposition = [0.0, 0.0, 0.0]\n\n\
             [entity.components.MeshRef]\nmesh = \"cube\"\n\n\
             [entity.components.Material]\ncolor = [0.0, 0.0, 0.0]\n{material_extra}\n\n\
             {entity_extra}"
        ),
    )
    .unwrap();
    scene
}

fn render(
    scene: &Path,
    dir: &Path,
    assets_dir: &Path,
    ticks: u32,
) -> Result<image::RgbaImage, String> {
    let out = dir.join(format!(
        "{}-{ticks}.png",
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
            "--ticks",
            &ticks.to_string(),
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

/// The pixel at face coordinate `(fu, fv)` of the cube's +Z face (`fu`
/// left→right, `fv` bottom→top), 1.5 units from a 45° camera.
fn face_pixel(image: &image::RgbaImage, fu: f32, fv: f32) -> [u8; 3] {
    let half_extent = 1.5 * 22.5f32.to_radians().tan();
    let px = ((fu - 0.5) / half_extent + 1.0) * 0.5 * SIZE as f32;
    let py = (1.0 - (fv - 0.5) / half_extent) * 0.5 * SIZE as f32;
    let p = image.get_pixel(px as u32, py as u32).0;
    [p[0], p[1], p[2]]
}

fn center(image: &image::RgbaImage) -> [u8; 3] {
    face_pixel(image, 0.5, 0.5)
}

/// Emission shows on an otherwise black, unlit surface, keeps its hue,
/// and isn't clipped before tone mapping: 4× the radiance is visibly
/// brighter than 1×, which flat clipping at 1 would make identical.
#[test]
fn emissive_lights_an_unlit_black_surface_and_carries_hdr_energy() {
    let dir = scratch_dir();
    let assets = dir.join("assets");

    let none = render(&write_scene(&dir, "none", "", ""), &dir, &assets, 1).unwrap();
    assert_eq!(center(&none), [0, 0, 0], "the dark scene isn't dark");

    let warm = write_scene(&dir, "warm", "emissive = [1.0, 0.4, 0.1]", "");
    let [r, g, b] = center(&render(&warm, &dir, &assets, 1).unwrap());
    assert!(
        r > g && g > b && r > 100,
        "warm emissive rendered [{r}, {g}, {b}]"
    );

    let one = write_scene(&dir, "one", "emissive = [1.0, 1.0, 1.0]", "");
    let four = write_scene(&dir, "four", "emissive = [4.0, 4.0, 4.0]", "");
    let one = center(&render(&one, &dir, &assets, 1).unwrap());
    let four = center(&render(&four, &dir, &assets, 1).unwrap());
    assert!(
        four[0] > one[0].saturating_add(20),
        "emissive 4 ({four:?}) should be clearly brighter than emissive 1 ({one:?})"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// `emissive_texture` multiplies `emissive` per-pixel: the black half of
/// the texture emits nothing, the white half emits the full factor.
#[test]
fn emissive_texture_masks_the_emission() {
    let dir = scratch_dir();
    let assets = dir.join("assets");
    let texture = import_half_texture(&dir, &assets);

    let scene = write_scene(
        &dir,
        "masked",
        &format!("emissive = [2.0, 2.0, 2.0]\nemissive_texture = \"{texture}\""),
        "",
    );
    let image = render(&scene, &dir, &assets, 1).unwrap();
    for fv in [0.25, 0.5, 0.75] {
        assert_eq!(
            face_pixel(&image, 0.25, fv),
            [0, 0, 0],
            "left half, fv {fv}"
        );
        assert!(face_pixel(&image, 0.75, fv)[0] > 150, "right half, fv {fv}");
    }

    std::fs::remove_dir_all(&dir).ok();
}

/// Leaving the fields out must render byte-identically to spelling out the
/// defaults: zero emission is an exact no-op, not an approximate one.
#[test]
fn omitted_emissive_renders_identically_to_explicit_zero() {
    let dir = scratch_dir();
    let assets = dir.join("assets");
    let lit = "roughness = 0.5\n";
    let omitted = write_scene(&dir, "omitted", lit, "");
    let explicit = write_scene(
        &dir,
        "explicit",
        &format!("{lit}emissive = [0.0, 0.0, 0.0]"),
        "",
    );
    let a = render(&omitted, &dir, &assets, 1).unwrap();
    let b = render(&explicit, &dir, &assets, 1).unwrap();
    assert!(a == b, "an explicit zero emissive changed the render");

    std::fs::remove_dir_all(&dir).ok();
}

/// The factor is re-read every frame, so a system can animate it: a script
/// that ramps `emissive` with the tick brightens the render as `--ticks`
/// grows, and the same tick count reproduces the same image.
#[test]
fn a_script_animates_emissive_between_ticks() {
    let dir = scratch_dir();
    let assets = dir.join("assets");
    let script = dir.join("glow.lua");
    std::fs::write(
        &script,
        "function on_tick(components, tick, dt)\n\
         \x20   local m = components.Material\n\
         \x20   m.emissive = { tick * 0.05, tick * 0.02, 0.0 }\n\
         \x20   return { Material = m }\n\
         end\n",
    )
    .unwrap();
    let scene = write_scene(
        &dir,
        "scripted",
        "",
        &format!(
            "[entity.components.Script]\npath = \"{}\"\nfunction = \"on_tick\"\n",
            script.display()
        ),
    );

    let early = center(&render(&scene, &dir, &assets, 5).unwrap());
    let late = center(&render(&scene, &dir, &assets, 40).unwrap());
    let late_again = center(&render(&scene, &dir, &assets, 40).unwrap());
    assert!(
        late[0] > early[0].saturating_add(40) && late[0] > late[2],
        "emissive should ramp up with ticks: tick 5 {early:?}, tick 40 {late:?}"
    );
    assert_eq!(late, late_again);

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn emissive_fields_round_trip_through_inspect() {
    let dir = scratch_dir();
    let scene = write_scene(
        &dir,
        "inspect",
        "emissive = [6.0, 1.5, 0.25]\nemissive_texture = \"unused\"",
        "",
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
    assert_eq!(material["emissive"], serde_json::json!([6.0, 1.5, 0.25]));
    assert_eq!(material["emissive_texture"], "unused");

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn bad_emissive_values_fail_loudly_with_stable_codes() {
    let dir = scratch_dir();
    let assets = dir.join("assets");
    let cases = [
        // Parse-level: wrong shape, a misspelled key, TOML nan.
        (
            "two_components",
            "emissive = [1.0, 1.0]",
            "SCENE_COMPONENT_ERROR",
        ),
        (
            "misspelled",
            "emisive = [1.0, 1.0, 1.0]",
            "SCENE_COMPONENT_ERROR",
        ),
        (
            "nan",
            "emissive = [nan, 0.0, 0.0]",
            "SCENE_COMPONENT_ERROR",
        ),
        // Value-level: light can't be negative.
        (
            "negative",
            "emissive = [1.0, -0.5, 0.0]",
            "RENDER_INVALID_MATERIAL",
        ),
        (
            "slightly_negative",
            "emissive = [-0.001, 0.0, 0.0]",
            "RENDER_INVALID_MATERIAL",
        ),
        // A texture hash that isn't in the store.
        (
            "unknown_texture",
            "emissive = [1.0, 1.0, 1.0]\nemissive_texture = \"0000000000000000000000000000000000000000000000000000000000000000\"",
            "RENDER_ASSET_ERROR",
        ),
    ];
    for (name, extra, code) in cases {
        let scene = write_scene(&dir, name, extra, "");
        let stderr = render(&scene, &dir, &assets, 1)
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

/// glTF's `emissiveFactor` × `KHR_materials_emissive_strength` lands in the
/// pasteable fragment as one HDR factor, with the emissive texture, and the
/// pasted fragment renders. A non-emissive import's fragment gains no
/// emissive lines.
#[test]
fn import_carries_gltf_emission_into_a_renderable_fragment() {
    let dir = scratch_dir();
    let assets = dir.join("assets");

    let json = import_json(
        Path::new("../engine-assets/tests/fixtures/box_emissive.gltf"),
        &assets,
    );
    let fragment = json["fragment"].as_str().unwrap();
    assert!(
        fragment.contains("emissive = [4.000000, 2.000000, 1.000000]\n"),
        "{fragment}"
    );
    assert!(fragment.contains("emissive_texture = \""), "{fragment}");

    // In the dark scene the box shows only its emission, so the pasted
    // fragment renders brighter than the same fragment without its
    // emissive lines.
    let lit = dir.join("imported.toml");
    std::fs::write(&lit, format!("{DARK}{fragment}")).unwrap();
    let unlit = dir.join("imported_unlit.toml");
    let stripped: String = fragment
        .lines()
        .filter(|l| !l.starts_with("emissive"))
        .map(|l| format!("{l}\n"))
        .collect();
    std::fs::write(&unlit, format!("{DARK}{stripped}")).unwrap();
    let total = |image: image::RgbaImage| -> u64 {
        image
            .pixels()
            .map(|p| p.0[..3].iter().map(|&c| c as u64).sum::<u64>())
            .sum()
    };
    let unlit = total(render(&unlit, &dir, &assets, 1).unwrap());
    let lit = total(render(&lit, &dir, &assets, 1).unwrap());
    assert!(
        lit > unlit + 100_000,
        "emission added too little: {lit} vs {unlit}"
    );

    let plain = import_json(
        Path::new("../engine-assets/tests/fixtures/box_textured_mr.gltf"),
        &assets,
    );
    assert!(
        !plain["fragment"].as_str().unwrap().contains("emissive"),
        "{plain}"
    );

    std::fs::remove_dir_all(&dir).ok();
}
