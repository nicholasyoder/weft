//! A JPEG texture is stored as itself (ADR-0066), through the real
//! `engine import` → `engine render` path: the store holds the source's
//! bytes, and the frame is pixel-identical to one rendered from the PNG an
//! older store holds for the same JPEG.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("engine-cli-jpeg-test-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A noisy gradient, so a decoder difference would show.
fn source_jpeg() -> Vec<u8> {
    let rgb = image::RgbImage::from_fn(64, 64, |x, y| {
        image::Rgb([(x * 4) as u8, (y * 4) as u8, ((x * 7 + y * 13) % 256) as u8])
    });
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 80)
        .encode_image(&rgb)
        .unwrap();
    bytes
}

fn import(file: &Path, assets_dir: &Path) -> String {
    let output = Command::cargo_bin("engine")
        .unwrap()
        .args([
            "import",
            file.to_str().unwrap(),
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
    json["texture_hash"].as_str().unwrap().to_string()
}

/// A textured cube filling most of a 48×48 frame.
fn render(texture: &str, dir: &Path, assets_dir: &Path) -> image::RgbaImage {
    let scene = dir.join(format!("{texture}.toml"));
    std::fs::write(
        &scene,
        format!(
            "[[entity]]\nname = \"camera\"\n\n\
             [entity.components.Transform]\nposition = [1.2, 1.0, 1.8]\n\n\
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
            "48",
            "--height",
            "48",
        ])
        .assert()
        .success();
    image::open(&out).unwrap().into_rgba8()
}

#[test]
fn a_jpeg_texture_is_stored_as_itself_and_renders_like_its_old_png() {
    let dir = scratch_dir();
    let assets_dir = dir.join("assets");
    let jpeg = source_jpeg();
    std::fs::write(dir.join("noise.jpg"), &jpeg).unwrap();

    let jpeg_hash = import(&dir.join("noise.jpg"), &assets_dir);
    let stored = std::fs::read(assets_dir.join(&jpeg_hash[..2]).join(&jpeg_hash)).unwrap();
    assert_eq!(stored, jpeg, "the store should hold the JPEG's own bytes");

    // What an older store holds for the same file: its decoded pixels as a
    // PNG. A PNG source still goes through import that way, so importing
    // that PNG writes exactly the old blob.
    image::load_from_memory(&jpeg)
        .unwrap()
        .to_rgba8()
        .save(dir.join("noise.png"))
        .unwrap();
    let png_hash = import(&dir.join("noise.png"), &assets_dir);
    assert_ne!(png_hash, jpeg_hash);

    let from_jpeg = render(&jpeg_hash, &dir, &assets_dir);
    let from_png = render(&png_hash, &dir, &assets_dir);
    let lit = from_jpeg.pixels().filter(|p| p[0] > 0 || p[1] > 0).count();
    assert!(
        lit > 48 * 48 / 4,
        "the cube should fill the frame: {lit} lit"
    );
    assert!(
        from_jpeg == from_png,
        "a JPEG blob and its PNG re-encoding should render the same frame"
    );
    std::fs::remove_dir_all(&dir).ok();
}
