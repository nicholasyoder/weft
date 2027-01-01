//! Alpha modes (ADR-0048), proven through the real scene text format →
//! `engine import` → `engine render`/`inspect` path: a cutout's holes show
//! what's behind them and let light through in the shadow map, a blended
//! surface is drawn over what's behind it (ADR-0107), glTF's alpha fields land in the
//! import fragment, and bad values fail loudly with stable codes.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;

const SIZE: u32 = 96;

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("engine-cli-alpha-test-{}-{n}", std::process::id()));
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

/// Imports a texture that is fully transparent in its left half and
/// opaque grey in its right half, returning its content hash.
fn import_half_texture(dir: &Path, assets_dir: &Path) -> String {
    let image = image::RgbaImage::from_fn(64, 64, |x, _| {
        image::Rgba([170, 170, 170, if x < 32 { 0 } else { 255 }])
    });
    let png = dir.join("half.png");
    image.save(&png).unwrap();
    let json = import_json(&png, assets_dir);
    let fragment = json["fragment"].as_str().unwrap();
    let start = fragment.find("texture = \"").unwrap() + "texture = \"".len();
    fragment[start..start + 64].to_string()
}

/// A 1 m card (the built-in plane, facing up) 1 m above a ground plane,
/// under a sun travelling along +X and down at 45°, so the card's shadow
/// lands 1 m to its +X side. `card` is appended verbatim to the card's
/// `Material` (`None` leaves the card out). `view` is `"shadow"` (looking
/// down at the shadow, the card itself out of frame) or `"card"` (looking
/// down at the card, the sun casting no shadow).
fn write_card_scene(dir: &Path, name: &str, view: &str, card: Option<&str>) -> PathBuf {
    let (camera, target, shadow) = match view {
        "shadow" => ("[1.0, 3.0, 1.5]", "[1.0, 0.0, 0.0]", true),
        _ => ("[0.0, 3.0, 1.2]", "[0.0, 1.0, 0.0]", false),
    };
    let card = match card {
        Some(material) => format!(
            "[[entity]]\nname = \"card\"\n\n\
             [entity.components.Transform]\nposition = [0.0, 1.0, 0.0]\nscale = [0.25, 1.0, 0.25]\n\n\
             [entity.components.MeshRef]\nmesh = \"plane\"\n\n\
             [entity.components.Material]\ncolor = [1.0, 1.0, 1.0]\n{material}\n\n"
        ),
        None => String::new(),
    };
    let scene = dir.join(format!("{name}.toml"));
    std::fs::write(
        &scene,
        format!(
            "[environment]\nintensity = 0.3\n\n\
             [[entity]]\nname = \"camera\"\n\n\
             [entity.components.Transform]\nposition = {camera}\n\n\
             [entity.components.Camera]\ntarget = {target}\nfov_y_degrees = 30.0\n\n\
             [[entity]]\nname = \"sun\"\n\n\
             [entity.components.Transform]\n\n\
             [entity.components.Light]\ntype = \"directional\"\n\
             direction = [0.7071, -0.7071, 0.0]\ncolor = [1.0, 1.0, 1.0]\nintensity = 3.0\n\
             casts_shadow = {shadow}\n\n\
             [[entity]]\nname = \"ground\"\n\n\
             [entity.components.Transform]\n\n\
             [entity.components.MeshRef]\nmesh = \"plane\"\n\n\
             [entity.components.Material]\ncolor = [0.5, 0.5, 0.5]\n\n\
             {card}"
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

/// The pixels where `a` and `b` differ, by index.
fn differing(a: &image::RgbaImage, b: &image::RgbaImage) -> Vec<usize> {
    a.pixels()
        .zip(b.pixels())
        .enumerate()
        .filter(|(_, (p, q))| p != q)
        .map(|(i, _)| i)
        .collect()
}

/// Renders the card scene `view` with no card, the half-transparent card
/// drawn opaque, and the same card as a cutout, and checks that the
/// cutout changes about half of what the opaque card changes, and nothing
/// the opaque card doesn't.
fn half_of_the_card_is_cut_out(view: &str) {
    let dir = scratch_dir();
    let assets = dir.join("assets");
    let half = import_half_texture(&dir, &assets);
    let texture = format!("texture = \"{half}\"");
    let render_card = |name: &str, card: Option<&str>| {
        render(&write_card_scene(&dir, name, view, card), &dir, &assets, 1).unwrap()
    };
    let none = render_card("none", None);
    let opaque = render_card("opaque", Some(&texture));
    let mask = render_card("mask", Some(&format!("{texture}\nalpha_mode = \"mask\"")));
    let by_opaque = differing(&none, &opaque);
    let by_mask = differing(&none, &mask);
    assert!(
        by_opaque.len() > 200,
        "{view}: the opaque card should show: {} pixels",
        by_opaque.len()
    );
    let share = by_mask.len() as f64 / by_opaque.len() as f64;
    assert!(
        (0.3..0.7).contains(&share),
        "{view}: the cutout should change about half as much as the opaque card: {share}"
    );
    // MSAA edges can differ in shade, but never where the opaque card
    // changed nothing.
    let opaque_set: std::collections::HashSet<_> = by_opaque.into_iter().collect();
    assert!(
        by_mask.iter().all(|i| opaque_set.contains(i)),
        "{view}: the cutout changed pixels the opaque card didn't"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// The cutout's holes show the ground under the card.
#[test]
fn a_cutouts_holes_show_what_is_behind_them() {
    half_of_the_card_is_cut_out("card");
}

/// The regression the shadow pass needs: the cutout's holes let the sun
/// through, so only the opaque half of the card shadows the ground.
#[test]
fn a_cutout_casts_the_shadow_of_its_opaque_texels_only() {
    half_of_the_card_is_cut_out("shadow");
}

/// A blended card is drawn over what's behind it (ADR-0107): at alpha 0
/// the ground shows as if it weren't there, at 1 it's the opaque card, and
/// in between both show.
#[test]
fn a_blend_card_is_drawn_over_the_ground() {
    let dir = scratch_dir();
    let assets = dir.join("assets");
    let render_card = |name: &str, card: Option<&str>| {
        render(
            &write_card_scene(&dir, name, "card", card),
            &dir,
            &assets,
            1,
        )
        .unwrap()
    };
    let none = render_card("none", None);
    let center = |image: &image::RgbaImage| i32::from(image.get_pixel(SIZE / 2, SIZE / 2).0[0]);
    let blend = |name: &str, alpha: f32| {
        let material = format!("alpha = {alpha:?}\nalpha_mode = \"blend\"");
        render_card(name, Some(&material))
    };
    assert!(differing(&none, &blend("clear", 0.0)).is_empty());
    let (ground, half) = (center(&none), center(&blend("half", 0.5)));
    let opaque = center(&render_card("opaque", Some("")));
    assert!((center(&blend("full", 1.0)) - opaque).abs() <= 1);
    assert!(
        ground + 10 < half && half + 10 < opaque,
        "ground {ground}, half {half}, opaque {opaque}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// The alpha fields are re-read every frame, so a script can change them:
/// a card that a script switches to a cutout at tick 10, with an alpha
/// under its cutoff, disappears.
#[test]
fn a_script_changes_the_alpha_mode_between_ticks() {
    let dir = scratch_dir();
    let assets = dir.join("assets");
    let script = dir.join("vanish.lua");
    std::fs::write(
        &script,
        "function on_tick(components, tick, dt)\n\
         \x20   local m = components.Material\n\
         \x20   if tick >= 10 then\n\
         \x20       m.alpha_mode = \"mask\"\n\
         \x20       m.alpha = 0.2\n\
         \x20   end\n\
         \x20   return { Material = m }\n\
         end\n",
    )
    .unwrap();
    let card = format!(
        "\n[entity.components.Script]\npath = \"{}\"\nfunction = \"on_tick\"",
        script.display()
    );
    let scripted = write_card_scene(&dir, "scripted", "card", Some(&card));
    let none = render(
        &write_card_scene(&dir, "none", "card", None),
        &dir,
        &assets,
        1,
    )
    .unwrap();
    let early = render(&scripted, &dir, &assets, 5).unwrap();
    let late = render(&scripted, &dir, &assets, 20).unwrap();
    assert!(
        differing(&none, &early).len() > 200,
        "the card shows at tick 5"
    );
    assert!(differing(&none, &late).is_empty(), "and is gone at tick 20");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn alpha_fields_round_trip_through_inspect() {
    let dir = scratch_dir();
    let scene = write_card_scene(
        &dir,
        "inspect",
        "card",
        Some("alpha_mode = \"mask\"\nalpha = 0.75\nalpha_cutoff = 0.25"),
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
    let materials: Vec<_> = json["entities"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["components"].get("Material"))
        .collect();
    // The ground: every field at its default, the mode spelled out.
    assert_eq!(materials[0]["alpha_mode"], "opaque");
    assert_eq!(materials[0]["alpha"], 1.0);
    assert_eq!(materials[0]["alpha_cutoff"], 0.5);
    assert_eq!(materials[1]["alpha_mode"], "mask");
    assert_eq!(materials[1]["alpha"], 0.75);
    assert_eq!(materials[1]["alpha_cutoff"], 0.25);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn bad_alpha_values_fail_loudly_with_stable_codes() {
    let dir = scratch_dir();
    let assets = dir.join("assets");
    let cases = [
        // Parse-level: an unknown mode (glTF's upper case included), the
        // wrong type, TOML nan.
        (
            "unknown_mode",
            "alpha_mode = \"cutout\"",
            "SCENE_COMPONENT_ERROR",
        ),
        (
            "upper_case",
            "alpha_mode = \"MASK\"",
            "SCENE_COMPONENT_ERROR",
        ),
        ("wrong_type", "alpha = \"half\"", "SCENE_COMPONENT_ERROR"),
        ("nan", "alpha_cutoff = nan", "SCENE_COMPONENT_ERROR"),
        // Value-level: both are glTF's 0..1, checked in any mode.
        ("alpha_above_one", "alpha = 1.5", "RENDER_INVALID_MATERIAL"),
        (
            "negative_cutoff",
            "alpha_mode = \"mask\"\nalpha_cutoff = -0.1",
            "RENDER_INVALID_MATERIAL",
        ),
        (
            "cutoff_opaque",
            "alpha_cutoff = 2.0",
            "RENDER_INVALID_MATERIAL",
        ),
        // What a see-through material lets through (ADR-0107), and the
        // same on one that isn't.
        (
            "ior_below_one",
            "alpha_mode = \"blend\"\nior = 0.5",
            "RENDER_INVALID_MATERIAL",
        ),
        (
            "absorption_above_white",
            "alpha_mode = \"blend\"\nabsorption_color = [1.0, 2.0, 1.0]",
            "RENDER_INVALID_MATERIAL",
        ),
        (
            "opaque_transmission",
            "transmission = 0.5",
            "RENDER_INVALID_MATERIAL",
        ),
    ];
    for (name, extra, code) in cases {
        let scene = write_card_scene(&dir, name, "card", Some(extra));
        let stderr = render(&scene, &dir, &assets, 1)
            .err()
            .unwrap_or_else(|| panic!("{name}: `{extra}` should fail to render"));
        // The last line: some Vulkan drivers print warnings to stderr first.
        let line = stderr.trim().lines().last().unwrap_or_default();
        let json: serde_json::Value = serde_json::from_str(line)
            .unwrap_or_else(|e| panic!("{name}: stderr isn't JSON ({e}): {stderr}"));
        assert_eq!(json["error"]["code"], code, "{name}: {stderr}");
        if code == "RENDER_INVALID_MATERIAL" {
            let field = extra.lines().last().unwrap().split(' ').next().unwrap();
            assert!(
                json["error"]["message"].as_str().unwrap().contains(field),
                "{name}: the message should name {field}: {stderr}"
            );
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// glTF's `alphaMode`, `alphaCutoff` and `baseColorFactor` alpha land in the
/// pasteable fragment, which renders; an opaque material's fragment has no
/// alpha lines, and a blend's only its mode.
#[test]
fn import_carries_gltf_alpha_into_a_renderable_fragment() {
    let dir = scratch_dir();
    let assets = dir.join("assets");
    let fixtures = Path::new("../engine-assets/tests/fixtures");

    let mask = import_json(&fixtures.join("box_alpha_mask.gltf"), &assets);
    let fragment = mask["fragment"].as_str().unwrap();
    for line in [
        "alpha_mode = \"mask\"\n",
        "alpha = 0.750000\n",
        "alpha_cutoff = 0.300000\n",
    ] {
        assert!(fragment.contains(line), "no {line:?} in {fragment}");
    }
    let scene = dir.join("imported.toml");
    std::fs::write(
        &scene,
        format!(
            "[[entity]]\nname = \"camera\"\n\n\
             [entity.components.Transform]\nposition = [0.0, 0.0, 3.0]\n\n\
             [entity.components.Camera]\ntarget = [0.0, 0.0, 0.0]\n\n{fragment}"
        ),
    )
    .unwrap();
    render(&scene, &dir, &assets, 1).unwrap();

    let blend = import_json(&fixtures.join("box_alpha_blend.gltf"), &assets);
    let fragment = blend["fragment"].as_str().unwrap();
    assert!(fragment.contains("alpha_mode = \"blend\"\n"), "{fragment}");
    assert!(!fragment.contains("alpha_cutoff") && !fragment.contains("alpha = "));

    let opaque = import_json(&fixtures.join("box_textured.gltf"), &assets);
    assert!(
        !opaque["fragment"].as_str().unwrap().contains("alpha"),
        "{opaque}"
    );
    std::fs::remove_dir_all(&dir).ok();
}
