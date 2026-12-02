//! Bloom (ADR-0038), proven through the real scene text format → `engine
//! render`/`inspect`/`test` path. `Camera.bloom` mixes a wide blur of the
//! HDR frame back in before tone mapping, so hot emitters glow into the
//! dark around them; it's off (and an exact no-op) at the default 0, works
//! at any frame size, and bad strengths fail loudly with a stable code.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;

const BLOOM_SCENE: &str = "tests/fixtures/scenes/render_bloom.toml";
const BLOOM_OFF_SCENE: &str = "tests/fixtures/scenes/render_bloom_off.toml";
const SIZE: u32 = 128;

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("engine-cli-bloom-test-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn render_sized(
    scene: &Path,
    dir: &Path,
    width: u32,
    height: u32,
    ticks: u32,
) -> Result<image::RgbaImage, String> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let out = dir.join(format!("render-{n}.png"));
    let output = Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            scene.to_str().unwrap(),
            "--to",
            out.to_str().unwrap(),
            "--width",
            &width.to_string(),
            "--height",
            &height.to_string(),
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

fn render(scene: &Path, dir: &Path) -> image::RgbaImage {
    render_sized(scene, dir, SIZE, SIZE, 1).unwrap()
}

/// `render_bloom.toml` with its `bloom = 0.08` line replaced by `line`
/// (empty to omit the key), written into `dir`.
fn bloom_variant(dir: &Path, name: &str, line: &str) -> PathBuf {
    let text = std::fs::read_to_string(BLOOM_SCENE).unwrap();
    assert!(text.contains("\nbloom = 0.08\n"));
    let scene = dir.join(format!("{name}.toml"));
    std::fs::write(
        &scene,
        text.replace("\nbloom = 0.08\n", &format!("\n{line}\n")),
    )
    .unwrap();
    scene
}

fn luma(image: &image::RgbaImage, x: u32, y: u32) -> f32 {
    let p = image.get_pixel(x, y).0;
    0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32
}

fn max_channel_diff(a: &image::RgbaImage, b: &image::RgbaImage, x: u32, y: u32) -> i16 {
    let (pa, pb) = (a.get_pixel(x, y).0, b.get_pixel(x, y).0);
    (0..3)
        .map(|c| (pa[c] as i16 - pb[c] as i16).abs())
        .max()
        .unwrap()
}

/// The hot emitters glow into the dark beside them, the dim blue emitter
/// and the far sky barely change, and the ember's own center isn't made
/// brighter (energy-conserving: the blur replaces part of the frame, it
/// doesn't add to it).
#[test]
fn bloom_glows_around_hot_emitters_and_leaves_the_rest_alone() {
    let dir = scratch_dir();
    let on = render(Path::new(BLOOM_SCENE), &dir);
    let off = render(Path::new(BLOOM_OFF_SCENE), &dir);

    // Coordinates at 128²: the ember sphere is centered near (64, 60),
    // radius ~13; the white-hot cube's top face is near (64, 92); the
    // blue cube's face near (100, 58).
    let s = SIZE as f32 / 128.0;
    let at = |x: f32, y: f32| ((x * s) as u32, (y * s) as u32);

    // Just above the ember, in the dark: a clearly warmer glow.
    let (x, y) = at(64.0, 44.0);
    let (lit, unlit) = (on.get_pixel(x, y).0, off.get_pixel(x, y).0);
    assert!(
        lit[0] as i16 > unlit[0] as i16 + 10 && lit[0] > lit[2],
        "no warm glow above the ember: on {lit:?}, off {unlit:?}"
    );
    // Beside the white-hot cube, on the dark ground.
    let (x, y) = at(78.0, 98.0);
    assert!(
        luma(&on, x, y) > luma(&off, x, y) + 6.0,
        "no glow beside the white-hot cube: on {:?}, off {:?}",
        on.get_pixel(x, y).0,
        off.get_pixel(x, y).0
    );
    // Far away (the top corners of the sky) nothing visibly moves.
    for (x, y) in [at(4.0, 4.0), at(123.0, 4.0)] {
        assert!(
            max_channel_diff(&on, &off, x, y) <= 3,
            "bloom hazed the far sky at ({x}, {y}): on {:?}, off {:?}",
            on.get_pixel(x, y).0,
            off.get_pixel(x, y).0
        );
    }
    // The ember's center loses a little to its surroundings, never gains.
    let (x, y) = at(64.0, 60.0);
    assert!(
        luma(&on, x, y) <= luma(&off, x, y) + 1.0,
        "bloom brightened the ember's own center: on {:?}, off {:?}",
        on.get_pixel(x, y).0,
        off.get_pixel(x, y).0
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// Leaving `bloom` out renders byte-identically to `bloom = 0.0`: off is
/// an exact no-op (the passes are skipped), which is what keeps every
/// pre-bloom golden unchanged.
#[test]
fn omitted_bloom_renders_identically_to_explicit_zero() {
    let dir = scratch_dir();
    let omitted = render(&bloom_variant(&dir, "omitted", ""), &dir);
    let zero = render(Path::new(BLOOM_OFF_SCENE), &dir);
    assert!(omitted == zero, "an explicit bloom = 0 changed the render");
    std::fs::remove_dir_all(&dir).ok();
}

/// More strength spreads more light: the glow above the ember grows
/// monotonically from 0 to 0.08 to 0.3.
#[test]
fn bloom_strength_scales_the_glow() {
    let dir = scratch_dir();
    let (x, y) = (64, 44);
    let glow = |line: &str, name: &str| {
        let image = render(&bloom_variant(&dir, name, line), &dir);
        image.get_pixel(x, y).0[0]
    };
    let (none, some, lots) = (
        glow("bloom = 0.0", "none"),
        glow("bloom = 0.08", "some"),
        glow("bloom = 0.3", "lots"),
    );
    assert!(
        none < some && some < lots,
        "glow above the ember should grow with strength: {none} < {some} < {lots}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// The chain clamps its level count to the frame, so tiny, thin and odd
/// sizes render (with and without MSAA) instead of panicking or failing
/// wgpu validation.
#[test]
fn bloom_renders_at_tiny_thin_and_odd_sizes() {
    let dir = scratch_dir();
    let no_msaa = bloom_variant(&dir, "no_msaa", "bloom = 0.08\nmsaa = 1");
    for scene in [Path::new(BLOOM_SCENE), no_msaa.as_path()] {
        for (w, h) in [(1, 1), (2, 1), (3, 2), (1, 300), (257, 131), (8, 8)] {
            let image = render_sized(scene, &dir, w, h, 1)
                .unwrap_or_else(|e| panic!("{w}x{h} of {} failed: {e}", scene.display()));
            assert_eq!(image.dimensions(), (w, h));
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// Rendering is a pure function of the scene: the same bloom scene renders
/// byte-identically twice, and `engine test` (the sim determinism check)
/// passes on it.
#[test]
fn bloom_render_is_deterministic() {
    let dir = scratch_dir();
    let a = render(Path::new(BLOOM_SCENE), &dir);
    let b = render(Path::new(BLOOM_SCENE), &dir);
    assert!(a == b, "two renders of the bloom scene differ");
    Command::cargo_bin("engine")
        .unwrap()
        .args(["test", "--scene", BLOOM_SCENE, "--format", "json"])
        .assert()
        .success()
        .stdout(predicates::str::contains("\"status\":\"pass\""));
    std::fs::remove_dir_all(&dir).ok();
}

/// `Camera.bloom` is re-read every frame, so a script can drive it: one
/// that ramps it with the tick glows more at `--ticks 40` than at 1.
#[test]
fn a_script_animates_bloom_between_ticks() {
    let dir = scratch_dir();
    let script = dir.join("bloom.lua");
    std::fs::write(
        &script,
        "function on_tick(components, tick, dt)\n\
         \x20   local c = components.Camera\n\
         \x20   c.bloom = math.min(tick * 0.005, 0.3)\n\
         \x20   return { Camera = c }\n\
         end\n",
    )
    .unwrap();
    let text = std::fs::read_to_string(BLOOM_SCENE).unwrap().replace(
        "\nbloom = 0.08\n",
        &format!(
            "\nbloom = 0.0\n\n[entity.components.Script]\npath = \"{}\"\nfunction = \"on_tick\"\n",
            script.display()
        ),
    );
    let scene = dir.join("scripted.toml");
    std::fs::write(&scene, text).unwrap();

    let glow = |ticks| render_sized(&scene, &dir, SIZE, SIZE, ticks).unwrap();
    let (early, late) = (glow(1), glow(40));
    let off = render(Path::new(BLOOM_OFF_SCENE), &dir);
    let (x, y) = (64, 44);
    let (e, l, o) = (
        early.get_pixel(x, y).0[0],
        late.get_pixel(x, y).0[0],
        off.get_pixel(x, y).0[0],
    );
    assert!(
        l > e + 10 && e.abs_diff(o) <= 3,
        "bloom should ramp with ticks: off {o}, tick 1 {e}, tick 40 {l}"
    );
    assert!(late == glow(40), "the same tick rendered differently");

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn bloom_round_trips_through_inspect() {
    let output = Command::cargo_bin("engine")
        .unwrap()
        .args([
            "inspect",
            "--scene",
            BLOOM_SCENE,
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
    let camera = json["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|e| e["components"].get("Camera"))
        .expect("the Camera should be in the dump");
    assert!((camera["bloom"].as_f64().unwrap() - 0.08).abs() < 1e-6);
}

#[test]
fn bad_bloom_values_fail_loudly_with_stable_codes() {
    let dir = scratch_dir();
    let cases = [
        // Value-level, checked at render time.
        ("negative", "bloom = -0.1", "RENDER_INVALID_BLOOM"),
        ("above_one", "bloom = 1.5", "RENDER_INVALID_BLOOM"),
        // Parse-level: not a number, or TOML nan/inf (no JSON form, so a
        // non-finite strength can only come from Rust; see engine-render's
        // `an_invalid_bloom_is_a_structured_error`).
        ("string", "bloom = \"lots\"", "SCENE_COMPONENT_ERROR"),
        ("nan", "bloom = nan", "SCENE_COMPONENT_ERROR"),
        ("infinite", "bloom = inf", "SCENE_COMPONENT_ERROR"),
    ];
    for (name, line, code) in cases {
        let scene = bloom_variant(&dir, name, line);
        let stderr = render_sized(&scene, &dir, 16, 16, 1)
            .err()
            .unwrap_or_else(|| panic!("{name}: `{line}` should fail to render"));
        // The last line: some Vulkan drivers print warnings to stderr first.
        let last = stderr.trim().lines().last().unwrap_or_default();
        let json: serde_json::Value = serde_json::from_str(last)
            .unwrap_or_else(|e| panic!("{name}: stderr isn't JSON ({e}): {stderr}"));
        assert_eq!(json["error"]["code"], code, "{name}: {stderr}");
        if code == "RENDER_INVALID_BLOOM" {
            assert!(
                json["error"]["context"]["bloom"].is_number(),
                "{name}: context should name the bad value: {stderr}"
            );
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}
