//! Double-sided materials (ADR-0049), proven through the real scene text
//! format → `engine render`/`inspect` path. A card turned face-down shows
//! its back to the camera and the sun: single-sided, it's invisible and
//! casts no shadow; double-sided, it looks and shadows like the same card
//! face-up, because its back is lit with the normal reversed (the normal
//! map's too), and cutouts work from either side.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;

const SIZE: u32 = 96;

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "engine-cli-double-sided-test-{}-{n}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Imports a 64×64 image built by `texel`, returning its content hash.
fn import_image(
    dir: &Path,
    assets_dir: &Path,
    name: &str,
    texel: impl Fn(u32, u32) -> [u8; 4],
) -> String {
    let image = image::RgbaImage::from_fn(64, 64, |x, y| image::Rgba(texel(x, y)));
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

/// A card as `alpha.rs` has it: the built-in plane, 1 m across, 1 m above
/// a ground plane, under a sun travelling along +X and down at 45°.
/// `flipped` turns it face-down (half a turn about X), so the camera above
/// and the sun see its back. `view` is `"card"` (looking down at the card,
/// no shadows) or `"shadow"` (looking down at its shadow, the card out of
/// frame). `card` is appended to its `Material`; `None` leaves it out.
fn write_card_scene(
    dir: &Path,
    name: &str,
    view: &str,
    flipped: bool,
    card: Option<&str>,
) -> PathBuf {
    let (camera, target, shadow) = match view {
        "shadow" => ("[1.0, 3.0, 1.5]", "[1.0, 0.0, 0.0]", true),
        _ => ("[0.0, 3.0, 1.2]", "[0.0, 1.0, 0.0]", false),
    };
    let rotation = if flipped {
        "rotation = [1.0, 0.0, 0.0, 0.0]\n"
    } else {
        ""
    };
    let card = match card {
        Some(material) => format!(
            "[[entity]]\nname = \"card\"\n\n\
             [entity.components.Transform]\nposition = [0.0, 1.0, 0.0]\nscale = [0.25, 1.0, 0.25]\n{rotation}\n\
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

/// How many pixels differ by more than `tolerance` in some channel, and
/// the largest difference.
fn difference(a: &image::RgbaImage, b: &image::RgbaImage, tolerance: u8) -> (usize, u8) {
    let mut count = 0;
    let mut max = 0;
    for (p, q) in a.pixels().zip(b.pixels()) {
        let d =
            p.0.iter()
                .zip(q.0.iter())
                .map(|(x, y)| x.abs_diff(*y))
                .max()
                .unwrap();
        max = max.max(d);
        if d > tolerance {
            count += 1;
        }
    }
    (count, max)
}

fn render_card(
    dir: &Path,
    assets: &Path,
    name: &str,
    view: &str,
    flipped: bool,
    card: Option<&str>,
) -> image::RgbaImage {
    let scene = write_card_scene(dir, &format!("{name}-{view}"), view, flipped, card);
    render(&scene, dir, assets).unwrap()
}

/// The materials every test turns over: plain, and a cutout whose left
/// half (along the card's u, which the flip doesn't mirror) is clear.
fn materials(dir: &Path, assets: &Path) -> Vec<(&'static str, String)> {
    let half = import_image(dir, assets, "half", |x, _| {
        [170, 170, 170, if x < 32 { 0 } else { 255 }]
    });
    vec![
        ("plain", String::new()),
        (
            "cutout",
            format!("texture = \"{half}\"\nalpha_mode = \"mask\""),
        ),
    ]
}

/// Single-sided, as before ADR-0049: from behind the card isn't drawn,
/// and with its back to the sun it casts no shadow. Byte-identical to no
/// card at all. (A one-sided mesh can opt into casting from its back with
/// `MeshRef.two_sided_shadow`, ADR-0053; off by default, as here.)
#[test]
fn a_single_sided_card_is_invisible_from_behind_and_casts_no_shadow() {
    let dir = scratch_dir();
    let assets = dir.join("assets");
    for view in ["card", "shadow"] {
        let none = render_card(&dir, &assets, "none", view, false, None);
        for (name, material) in materials(&dir, &assets) {
            let flipped = render_card(&dir, &assets, name, view, true, Some(&material));
            assert!(
                none == flipped,
                "{view}, {name}: a face-down single-sided card should leave the frame untouched"
            );
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// Double-sided: the face-down card's back looks, and shadows the ground,
/// like the face-up card's front, cutout holes included. Without the
/// normal reversed its back would face away from the sun and be dark;
/// without the shadow pass's culling off it would cast nothing.
#[test]
fn a_double_sided_card_looks_and_shadows_the_same_from_behind() {
    let dir = scratch_dir();
    let assets = dir.join("assets");
    for view in ["card", "shadow"] {
        let none = render_card(&dir, &assets, "none", view, false, None);
        for (name, material) in materials(&dir, &assets) {
            let up = render_card(
                &dir,
                &assets,
                &format!("{name}-up"),
                view,
                false,
                Some(&material),
            );
            let down = render_card(
                &dir,
                &assets,
                &format!("{name}-down"),
                view,
                true,
                Some(&format!("{material}\ndouble_sided = true")),
            );
            let (shown, _) = difference(&none, &up, 0);
            assert!(
                shown > 150,
                "{view}, {name}: the card should show ({shown} pixels)"
            );
            let (count, max) = difference(&up, &down, 2);
            assert!(
                count == 0,
                "{view}, {name}: the double-sided card from behind should match it from the \
                 front: {count} pixels differ by more than 2 (max {max})"
            );
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// The back's normal map is reversed with the rest of the normal: on a
/// thin surface, what bulges toward the front dents the back. Turned over
/// (half a turn about X, which keeps the card's tangent along +X), a map
/// tilting normals toward +u lights like the face-up card with the map
/// tilting toward −u, and unlike the same map face-up. The sun travels
/// along +X, so tilts along u change the light a lot.
#[test]
fn a_double_sided_cards_back_reverses_its_normal_map() {
    let dir = scratch_dir();
    let assets = dir.join("assets");
    let plus_u = import_image(&dir, &assets, "plus_u", |_, _| [204, 128, 230, 255]);
    let minus_u = import_image(&dir, &assets, "minus_u", |_, _| [51, 128, 230, 255]);
    let card = |normal: &str| format!("normal_texture = \"{normal}\"\ndouble_sided = true");

    let up_minus = render_card(
        &dir,
        &assets,
        "up-minus",
        "card",
        false,
        Some(&card(&minus_u)),
    );
    let up_plus = render_card(
        &dir,
        &assets,
        "up-plus",
        "card",
        false,
        Some(&card(&plus_u)),
    );
    let down_plus = render_card(
        &dir,
        &assets,
        "down-plus",
        "card",
        true,
        Some(&card(&plus_u)),
    );
    let (tilts_differ, _) = difference(&up_minus, &up_plus, 8);
    assert!(
        tilts_differ > 150,
        "the setup should tell the tilts apart: {tilts_differ}"
    );
    let (count, max) = difference(&up_minus, &down_plus, 2);
    assert!(
        count == 0,
        "the turned-over +u card should light like the face-up −u card: {count} pixels differ \
         by more than 2 (max {max})"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// `double_sided` round-trips through `inspect`, defaults to false, and a
/// value that isn't a boolean fails at load.
#[test]
fn double_sided_round_trips_through_inspect_and_rejects_non_booleans() {
    let dir = scratch_dir();
    let inspect = |scene: &Path| {
        Command::cargo_bin("engine")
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
            .output()
            .unwrap()
    };
    let card_material = |output: &std::process::Output| {
        let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        json["entities"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["components"]["SceneName"] == "card")
            .unwrap()["components"]["Material"]
            .clone()
    };
    let set = write_card_scene(&dir, "set", "card", true, Some("double_sided = true"));
    assert_eq!(card_material(&inspect(&set))["double_sided"], true);
    let unset = write_card_scene(&dir, "unset", "card", true, Some(""));
    assert_eq!(card_material(&inspect(&unset))["double_sided"], false);

    let bad = write_card_scene(&dir, "bad", "card", true, Some("double_sided = 1"));
    let output = inspect(&bad);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    let json: serde_json::Value =
        serde_json::from_str(stderr.trim().lines().last().unwrap()).unwrap();
    assert_eq!(json["error"]["code"], "SCENE_COMPONENT_ERROR", "{stderr}");
    std::fs::remove_dir_all(&dir).ok();
}
