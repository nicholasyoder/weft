//! Multisample anti-aliasing (ADR-0032), proven through the real scene text
//! format → `engine render` path. A bright square tilted 30° against the
//! dark clear color must get intermediate pixel values along its edges with
//! `Camera.msaa = 4` (the default) and none at all with `msaa = 1`, and bad
//! sample counts must fail loudly with stable codes.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;

const SIZE: u32 = 128;

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("engine-cli-msaa-test-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A unit cube rolled 30° about the view axis, its +Z face square-on to a
/// camera 2 units away and lit head-on, so the face is a flat, bright,
/// tilted square on the dark clear color. `camera_extra` is appended
/// verbatim to the `Camera` table.
fn write_scene(dir: &Path, name: &str, camera_extra: &str) -> PathBuf {
    let scene = dir.join(format!("{name}.toml"));
    std::fs::write(
        &scene,
        format!(
            "[[entity]]\nname = \"camera\"\n\n\
             [entity.components.Transform]\nposition = [0.0, 0.0, 2.0]\n\n\
             [entity.components.Camera]\ntarget = [0.0, 0.0, 0.0]\nfov_y_degrees = 45.0\n\
             {camera_extra}\n\n\
             [[entity]]\nname = \"sun\"\n\n\
             [entity.components.Transform]\n\n\
             [entity.components.Light]\ntype = \"directional\"\ndirection = [0.0, 0.0, -1.0]\n\
             color = [1.0, 1.0, 1.0]\nintensity = 3.0\n\n\
             [[entity]]\nname = \"square\"\n\n\
             [entity.components.Transform]\nposition = [0.0, 0.0, 0.0]\n\
             rotation = [0.0, 0.0, 0.258819, 0.965926]\n\n\
             [entity.components.MeshRef]\nmesh = \"cube\"\n\n\
             [entity.components.Material]\ncolor = [1.0, 1.0, 1.0]\nroughness = 1.0\n"
        ),
    )
    .unwrap();
    scene
}

/// Renders `scene` through `engine render --format json`: the image on
/// success, the parsed `error` object on failure.
fn render(scene: &Path) -> Result<image::RgbaImage, serde_json::Value> {
    let out = scene.with_extension("png");
    let output = Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            scene.to_str().unwrap(),
            "--to",
            out.to_str().unwrap(),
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
        // The JSON envelope is stderr's last line; a driver may print its
        // own warnings first.
        let stderr = String::from_utf8_lossy(&output.stderr);
        let json: serde_json::Value = serde_json::from_str(stderr.lines().last().unwrap())
            .unwrap_or_else(|_| panic!("{stderr}"));
        return Err(json["error"].clone());
    }
    Ok(image::open(&out).unwrap().into_rgba8())
}

fn luma(p: &image::Rgba<u8>) -> f32 {
    0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32
}

/// How many pixels sit clearly between the background (the corner pixel)
/// and the lit face (the center pixel): more than 20% and less than 80% of
/// the way from one to the other. Only partial coverage of a silhouette
/// edge can produce such a value here, since the face itself is flat.
fn intermediate_pixels(image: &image::RgbaImage) -> usize {
    let background = luma(image.get_pixel(0, 0));
    let face = luma(image.get_pixel(SIZE / 2, SIZE / 2));
    assert!(
        face - background > 100.0,
        "the face ({face}) must stand out from the background ({background})"
    );
    image
        .pixels()
        .filter(|p| {
            let t = (luma(p) - background) / (face - background);
            t > 0.2 && t < 0.8
        })
        .count()
}

#[test]
fn msaa_smooths_silhouette_edges_and_msaa_1_leaves_them_hard() {
    let dir = scratch_dir();
    let smooth = render(&write_scene(&dir, "msaa4", "msaa = 4")).unwrap();
    let hard = render(&write_scene(&dir, "msaa1", "msaa = 1")).unwrap();

    // The tilted face's outline crosses ~400 pixels. With 4 samples, those
    // a quarter to three quarters covered land in the band once tone
    // mapping and sRGB encoding bend the ramp: 100 on radv and lavapipe.
    let smooth_count = intermediate_pixels(&smooth);
    assert!(
        smooth_count > 60,
        "only {smooth_count} intermediate edge pixels with msaa = 4"
    );
    // One sample per pixel: every pixel is either face or background.
    assert_eq!(intermediate_pixels(&hard), 0);

    // MSAA only touches edges: the face's interior and the background are
    // the same color either way.
    for (x, y) in [(SIZE / 2, SIZE / 2), (0, 0), (SIZE - 1, SIZE - 1)] {
        assert_eq!(
            smooth.get_pixel(x, y),
            hard.get_pixel(x, y),
            "at ({x}, {y})"
        );
    }
}

#[test]
fn msaa_defaults_to_4() {
    let dir = scratch_dir();
    let default = render(&write_scene(&dir, "default", "")).unwrap();
    let explicit = render(&write_scene(&dir, "explicit", "msaa = 4")).unwrap();
    assert_eq!(default, explicit);
}

#[test]
fn a_sample_count_that_is_not_a_power_of_two_up_to_16_is_render_invalid_msaa() {
    let dir = scratch_dir();
    for value in [0, 3, 6, 32] {
        let scene = write_scene(&dir, &format!("invalid{value}"), &format!("msaa = {value}"));
        let error = render(&scene).unwrap_err();
        assert_eq!(error["code"], "RENDER_INVALID_MSAA", "msaa = {value}");
        assert_eq!(error["context"]["requested"], value);
    }
}

#[test]
fn a_negative_or_non_integer_sample_count_is_a_scene_error() {
    let dir = scratch_dir();
    for value in ["-4", "4.5", "\"4\""] {
        let scene = write_scene(&dir, "malformed", &format!("msaa = {value}"));
        let error = render(&scene).unwrap_err();
        assert_eq!(error["code"], "SCENE_COMPONENT_ERROR", "msaa = {value}");
    }
}

/// 16 samples is a valid count that no adapter this project has run on
/// supports for `Rgba16Float` + `Depth32Float` (radv offers 1/2/4/8, lavapipe
/// 1/4/8). Where it's unsupported it must fail loudly, naming what the
/// adapter can do — never fall back to another count.
#[test]
fn an_unsupported_sample_count_is_render_msaa_unsupported_with_the_supported_list() {
    let dir = scratch_dir();
    match render(&write_scene(&dir, "msaa16", "msaa = 16")) {
        Ok(image) => assert!(intermediate_pixels(&image) > 60),
        Err(error) => {
            assert_eq!(error["code"], "RENDER_MSAA_UNSUPPORTED");
            assert_eq!(error["context"]["requested"], 16);
            let supported: Vec<u64> = error["context"]["supported"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap())
                .collect();
            assert!(supported.contains(&1) && supported.contains(&4));
            assert!(!supported.contains(&16));
        }
    }
}
