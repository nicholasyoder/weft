//! Occlusion maps (ADR-0043), proven through the real scene text format →
//! `engine import` → `engine render`/`inspect` path. A cube lit only by the
//! sky darkens where its occlusion map is dark, a cube lit only by a direct
//! light doesn't change, and bad values fail loudly with a stable code.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;

const SIZE: u32 = 128;
const TEXTURE_SIZE: u32 = 64;

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "engine-cli-occlusion-test-{}-{n}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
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

/// Imports an ORM texture (R occlusion, G roughness, B metallic) that is
/// fully occluded in its left half and open in its right half, fully rough
/// and dielectric throughout, returning its content hash.
fn import_half_occluded_orm(dir: &Path, assets_dir: &Path) -> String {
    let image = image::RgbaImage::from_fn(TEXTURE_SIZE, TEXTURE_SIZE, |x, _| {
        let occlusion = if x < TEXTURE_SIZE / 2 { 0 } else { 255 };
        image::Rgba([occlusion, 255, 0, 255])
    });
    let png = dir.join("orm.png");
    image.save(&png).unwrap();
    let json = import_json(&png, assets_dir);
    let fragment = json["fragment"].as_str().unwrap();
    let start = fragment.find("texture = \"").unwrap() + "texture = \"".len();
    fragment[start..start + 64].to_string()
}

const CAMERA: &str = "[[entity]]\nname = \"camera\"\n\n\
     [entity.components.Transform]\nposition = [0.0, 0.0, 2.0]\n\n\
     [entity.components.Camera]\ntarget = [0.0, 0.0, 0.0]\nfov_y_degrees = 45.0\n\n";

/// A grey unit cube whose +Z face is square-on to the camera, lit either by
/// an even white sky alone (`sky`) or by a light straight along the view
/// alone. `material_extra` is appended verbatim to its `Material` table,
/// and `entity_extra` after it (e.g. a `Script`).
fn write_scene(
    dir: &Path,
    name: &str,
    sky: bool,
    material_extra: &str,
    entity_extra: &str,
) -> PathBuf {
    let (environment, light) = if sky {
        ("[1.0, 1.0, 1.0]", 0.0)
    } else {
        ("[0.0, 0.0, 0.0]", 3.0)
    };
    let scene = dir.join(format!("{name}.toml"));
    std::fs::write(
        &scene,
        format!(
            "[environment]\nsky_color = {environment}\nground_color = {environment}\n\n\
             {CAMERA}[[entity]]\nname = \"light\"\n\n\
             [entity.components.Transform]\n\n\
             [entity.components.Light]\ntype = \"directional\"\ndirection = [0.0, 0.0, -1.0]\n\
             color = [1.0, 1.0, 1.0]\nintensity = {light}\n\n\
             [[entity]]\nname = \"cube\"\n\n\
             [entity.components.Transform]\nposition = [0.0, 0.0, 0.0]\n\n\
             [entity.components.MeshRef]\nmesh = \"cube\"\n\n\
             [entity.components.Material]\ncolor = [0.6, 0.6, 0.6]\n{material_extra}\n\n\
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

/// The red channel at face coordinate `(fu, fv)` of the cube's +Z face
/// (`fu` left→right, `fv` bottom→top), 1.5 units from a 45° camera.
fn face_red(image: &image::RgbaImage, fu: f32, fv: f32) -> u8 {
    let half_extent = 1.5 * 22.5f32.to_radians().tan();
    let px = ((fu - 0.5) / half_extent + 1.0) * 0.5 * SIZE as f32;
    let py = (1.0 - (fv - 0.5) / half_extent) * 0.5 * SIZE as f32;
    image.get_pixel(px as u32, py as u32).0[0]
}

/// Under the sky alone, the map's occluded half goes black and its open
/// half matches the unoccluded cube; half strength lands in between.
/// Under a direct light alone the map changes nothing (glTF: occlusion is
/// for indirect light only). The ORM texture is the metallic-roughness
/// map as well, as Poly Haven's ARM maps are used.
#[test]
fn an_occlusion_map_darkens_sky_light_but_not_direct_light() {
    let dir = scratch_dir();
    let assets = dir.join("assets");
    let orm = import_half_occluded_orm(&dir, &assets);
    let mr = format!("metallic_roughness_texture = \"{orm}\"\n");
    let occluded = format!("{mr}occlusion_texture = \"{orm}\"");

    let sky = render(&write_scene(&dir, "sky", true, &mr, ""), &dir, &assets, 1).unwrap();
    let sky_occluded = render(
        &write_scene(&dir, "sky_occluded", true, &occluded, ""),
        &dir,
        &assets,
        1,
    )
    .unwrap();
    let sky_half = render(
        &write_scene(
            &dir,
            "sky_half",
            true,
            &format!("{occluded}\nocclusion_strength = 0.5"),
            "",
        ),
        &dir,
        &assets,
        1,
    )
    .unwrap();
    let (open, dark, half) = (
        face_red(&sky, 0.25, 0.5),
        face_red(&sky_occluded, 0.25, 0.5),
        face_red(&sky_half, 0.25, 0.5),
    );
    assert!(open > 80, "the sky-lit cube is too dark to compare: {open}");
    assert_eq!(dark, 0, "full occlusion should black out the sky's light");
    assert!(
        half > dark + 20 && half + 20 < open,
        "half strength: open {open}, half {half}, full {dark}"
    );
    assert_eq!(
        face_red(&sky_occluded, 0.75, 0.5),
        face_red(&sky, 0.75, 0.5),
        "the map's open half should be untouched"
    );

    let direct = render(
        &write_scene(&dir, "direct", false, &mr, ""),
        &dir,
        &assets,
        1,
    )
    .unwrap();
    let direct_occluded = render(
        &write_scene(&dir, "direct_occluded", false, &occluded, ""),
        &dir,
        &assets,
        1,
    )
    .unwrap();
    assert!(face_red(&direct, 0.25, 0.5) > 80);
    assert!(
        direct == direct_occluded,
        "occlusion changed a directly-lit render"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// Without a texture, `occlusion_strength` does nothing: the default render
/// is byte-identical to one that spells out any valid strength.
#[test]
fn occlusion_strength_without_a_texture_is_an_exact_no_op() {
    let dir = scratch_dir();
    let assets = dir.join("assets");
    let a = render(
        &write_scene(&dir, "omitted", true, "roughness = 0.4", ""),
        &dir,
        &assets,
        1,
    )
    .unwrap();
    let b = render(
        &write_scene(
            &dir,
            "explicit",
            true,
            "roughness = 0.4\nocclusion_strength = 0.25",
            "",
        ),
        &dir,
        &assets,
        1,
    )
    .unwrap();
    assert!(a == b, "a strength without a texture changed the render");

    std::fs::remove_dir_all(&dir).ok();
}

/// The strength is re-read every frame, so a script can change it: ramping
/// it from 0 with the tick darkens the occluded half as `--ticks` grows.
#[test]
fn a_script_changes_occlusion_strength_between_ticks() {
    let dir = scratch_dir();
    let assets = dir.join("assets");
    let orm = import_half_occluded_orm(&dir, &assets);
    let script = dir.join("ao.lua");
    std::fs::write(
        &script,
        "function on_tick(components, tick, dt)\n\
         \x20   local m = components.Material\n\
         \x20   m.occlusion_strength = math.min(tick * 0.02, 1.0)\n\
         \x20   return { Material = m }\n\
         end\n",
    )
    .unwrap();
    let scene = write_scene(
        &dir,
        "scripted",
        true,
        &format!("metallic_roughness_texture = \"{orm}\"\nocclusion_texture = \"{orm}\""),
        &format!(
            "[entity.components.Script]\npath = \"{}\"\nfunction = \"on_tick\"\n",
            script.display()
        ),
    );
    let early = face_red(&render(&scene, &dir, &assets, 5).unwrap(), 0.25, 0.5);
    let late = face_red(&render(&scene, &dir, &assets, 40).unwrap(), 0.25, 0.5);
    assert!(
        late + 30 < early,
        "occlusion should deepen with ticks: tick 5 {early}, tick 40 {late}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn occlusion_fields_round_trip_through_inspect() {
    let dir = scratch_dir();
    let scene = write_scene(
        &dir,
        "inspect",
        true,
        "occlusion_texture = \"unused\"\nocclusion_strength = 0.75",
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
    assert_eq!(material["occlusion_texture"], "unused");
    assert_eq!(material["occlusion_strength"], 0.75);

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn bad_occlusion_values_fail_loudly_with_stable_codes() {
    let dir = scratch_dir();
    let assets = dir.join("assets");
    let cases = [
        // Parse-level: a misspelled key, the wrong type, TOML nan.
        ("misspelled", "occlusion = \"abc\"", "SCENE_COMPONENT_ERROR"),
        (
            "wrong_type",
            "occlusion_strength = \"full\"",
            "SCENE_COMPONENT_ERROR",
        ),
        ("nan", "occlusion_strength = nan", "SCENE_COMPONENT_ERROR"),
        // Value-level: glTF's strength is a 0..1 blend.
        (
            "above_one",
            "occlusion_strength = 1.5",
            "RENDER_INVALID_MATERIAL",
        ),
        (
            "negative",
            "occlusion_strength = -0.1",
            "RENDER_INVALID_MATERIAL",
        ),
        // A texture hash that isn't in the store.
        (
            "unknown_texture",
            "occlusion_texture = \"0000000000000000000000000000000000000000000000000000000000000000\"",
            "RENDER_ASSET_ERROR",
        ),
    ];
    for (name, extra, code) in cases {
        let scene = write_scene(&dir, name, true, extra, "");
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

/// glTF's `occlusionTexture` lands in the pasteable fragment with its
/// strength; in `box_orm.gltf` it's the metallic-roughness texture too, so
/// both lines name one hash. A material without one gains no occlusion
/// lines, and the pasted ORM fragment renders.
#[test]
fn import_carries_a_gltf_occlusion_texture_into_a_renderable_fragment() {
    let dir = scratch_dir();
    let assets = dir.join("assets");

    let json = import_json(
        Path::new("../engine-assets/tests/fixtures/box_orm.gltf"),
        &assets,
    );
    let fragment = json["fragment"].as_str().unwrap();
    let hash_after = |key: &str| {
        let start = fragment
            .find(key)
            .unwrap_or_else(|| panic!("no {key} in {fragment}"))
            + key.len();
        fragment[start..start + 64].to_string()
    };
    assert_eq!(
        hash_after("occlusion_texture = \""),
        hash_after("metallic_roughness_texture = \"")
    );
    assert!(
        fragment.contains("occlusion_strength = 0.500000\n"),
        "{fragment}"
    );
    let scene = dir.join("imported.toml");
    std::fs::write(
        &scene,
        format!("[environment]\nintensity = 1.0\n\n{CAMERA}{fragment}"),
    )
    .unwrap();
    render(&scene, &dir, &assets, 1).unwrap();

    let plain = import_json(
        Path::new("../engine-assets/tests/fixtures/box_textured_mr.gltf"),
        &assets,
    );
    assert!(
        !plain["fragment"].as_str().unwrap().contains("occlusion"),
        "{plain}"
    );

    std::fs::remove_dir_all(&dir).ok();
}
