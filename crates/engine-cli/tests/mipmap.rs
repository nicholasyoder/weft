//! Texture mip chains (ADR-0026), proven through the real `engine import` →
//! `engine render` path. A 1-texel black/white checker seen from far enough
//! away must minify to an even grey: no aliasing noise, and the grey that
//! averaging in *linear light* gives (sRGB 188), not the byte average (128).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("engine-cli-mipmap-test-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Writes `image` as a PNG, imports it into `assets_dir`, and returns the
/// texture hash from the emitted fragment.
fn import_texture(image: &image::RgbaImage, dir: &Path, assets_dir: &Path, name: &str) -> String {
    let png = dir.join(name);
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

/// A unit cube 3 units in front of the camera with its +Z face square-on,
/// so every pixel of that face samples at the same (heavily minified) LOD.
fn render_textured_cube(texture: &str, dir: &Path, assets_dir: &Path) -> image::RgbaImage {
    let scene = dir.join(format!("{texture}.toml"));
    std::fs::write(
        &scene,
        format!(
            "[[entity]]\nname = \"camera\"\n\n\
             [entity.components.Transform]\nposition = [0.0, 0.0, 3.0]\n\n\
             [entity.components.Camera]\ntarget = [0.0, 0.0, 0.0]\nfov_y_degrees = 45.0\n\n\
             [[entity]]\nname = \"cube\"\n\n\
             [entity.components.Transform]\nposition = [0.0, 0.0, 0.0]\n\n\
             [entity.components.MeshRef]\nmesh = \"cube\"\n\n\
             [entity.components.Material]\ncolor = [1.0, 1.0, 1.0]\nroughness = 1.0\n\
             texture = \"{texture}\"\n"
        ),
    )
    .unwrap();
    let out = dir.join(format!("{texture}.png"));
    Command::cargo_bin("engine")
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
            "32",
            "--height",
            "32",
        ])
        .assert()
        .success();
    image::open(&out).unwrap().into_rgba8()
}

/// The 5×5 block at the image center — well inside the ~13-pixel-wide face.
fn center_block(image: &image::RgbaImage) -> Vec<[u8; 4]> {
    let mut texels = Vec::new();
    for y in 14..19 {
        for x in 14..19 {
            texels.push(image.get_pixel(x, y).0);
        }
    }
    texels
}

#[test]
fn a_minified_checker_renders_as_even_linear_light_grey() {
    let dir = scratch_dir();
    let assets_dir = dir.join("assets");
    let checker = image::RgbaImage::from_fn(256, 256, |x, y| {
        let v = if (x + y) % 2 == 0 { 255 } else { 0 };
        image::Rgba([v, v, v, 255])
    });
    let flat = |v: u8| image::RgbaImage::from_pixel(4, 4, image::Rgba([v, v, v, 255]));

    let checker_hash = import_texture(&checker, &dir, &assets_dir, "checker.png");
    let grey_188_hash = import_texture(&flat(188), &dir, &assets_dir, "grey188.png");
    let grey_128_hash = import_texture(&flat(128), &dir, &assets_dir, "grey128.png");

    let checker_block = center_block(&render_textured_cube(&checker_hash, &dir, &assets_dir));
    let grey_188 = render_textured_cube(&grey_188_hash, &dir, &assets_dir)
        .get_pixel(16, 16)
        .0;
    let grey_128 = render_textured_cube(&grey_128_hash, &dir, &assets_dir)
        .get_pixel(16, 16)
        .0;

    // No aliasing: without mips, point samples of a 1-texel checker land
    // on black or white more or less at random.
    let red: Vec<u8> = checker_block.iter().map(|p| p[0]).collect();
    let spread = red.iter().max().unwrap() - red.iter().min().unwrap();
    assert!(
        spread <= 4,
        "minified checker isn't even: red channel {red:?}"
    );

    // Linear-light averaging: indistinguishable from flat sRGB 188...
    let center = checker_block[12];
    for c in 0..3 {
        assert!(
            (center[c] as i16 - grey_188[c] as i16).abs() <= 4,
            "checker {center:?} vs flat sRGB 188 {grey_188:?}"
        );
    }
    // ...and clearly brighter than the naive byte average.
    assert!(
        center[0] as i16 - grey_128[0] as i16 > 20,
        "checker {center:?} should be well above flat sRGB 128 {grey_128:?}"
    );

    std::fs::remove_dir_all(&dir).ok();
}
