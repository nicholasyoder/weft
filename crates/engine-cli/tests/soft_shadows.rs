//! Soft shadows (ADR-0033), proven through the real scene text format →
//! `engine render` path. A shadow edge on flat ground must fade from shadow
//! to light over several pixels (a penumbra), not step, and the wider PCF
//! kernel must not self-shadow a flat ground under a grazing sun.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;

const SIZE: u32 = 128;

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "engine-cli-soft-shadow-test-{}-{n}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A flat grey ground, a directional sun `elevation_degrees` above the
/// horizon travelling toward +X, and `extra` entities appended verbatim.
/// The camera looks almost straight down at `target` from `view.0` m up,
/// with a `view.1`° field of view (`OVERHEAD`: about 0.8 cm of ground per
/// pixel at 128²). MSAA is off so that no pixel is blended by geometric
/// coverage: every intermediate value on the ground comes from shadow
/// filtering alone.
#[allow(clippy::too_many_arguments)]
fn write_scene(
    dir: &Path,
    name: &str,
    view: (f32, f32),
    target: [f32; 3],
    elevation_degrees: f32,
    casts_shadow: bool,
    extra: &str,
) -> PathBuf {
    let e = elevation_degrees.to_radians();
    let [tx, ty, tz] = target;
    let scene = dir.join(format!("{name}.toml"));
    std::fs::write(
        &scene,
        format!(
            "[[entity]]\nname = \"camera\"\n\n\
             [entity.components.Transform]\nposition = [{tx}, {height}, {cz}]\n\n\
             [entity.components.Camera]\ntarget = [{tx}, {ty}, {tz}]\nfov_y_degrees = {fov}\n\
             msaa = 1\n\n\
             [[entity]]\nname = \"sun\"\n\n\
             [entity.components.Transform]\n\n\
             [entity.components.Light]\ntype = \"directional\"\n\
             direction = [{dx}, {dy}, 0.0]\ncolor = [1.0, 1.0, 1.0]\nintensity = 3.0\n\
             casts_shadow = {casts_shadow}\n\n\
             [[entity]]\nname = \"ground\"\n\n\
             [entity.components.Transform]\nscale = [10.0, 1.0, 10.0]\n\n\
             [entity.components.MeshRef]\nmesh = \"plane\"\n\n\
             [entity.components.Material]\ncolor = [0.7, 0.7, 0.7]\nroughness = 1.0\n\n\
             {extra}",
            cz = tz + 0.1,
            height = view.0,
            fov = view.1,
            dx = e.cos(),
            dy = -e.sin(),
        ),
    )
    .unwrap();
    scene
}

/// A 1×3×1 m pillar standing at the origin. Lit from -X at 45°, it casts a
/// 3 m shadow toward +X whose long side edges run along X at z = ±0.5.
const PILLAR: &str = "[[entity]]\nname = \"pillar\"\n\n\
     [entity.components.Transform]\nposition = [0.0, 1.5, 0.0]\nscale = [1.0, 3.0, 1.0]\n\n\
     [entity.components.MeshRef]\nmesh = \"cube\"\n\n\
     [entity.components.Material]\ncolor = [0.7, 0.7, 0.7]\nroughness = 1.0\n";

/// 6 m up with a 10° field of view.
const OVERHEAD: (f32, f32) = (6.0, 10.0);

fn render(scene: &Path) -> image::RgbaImage {
    render_sized(scene, SIZE)
}

fn render_sized(scene: &Path, size: u32) -> image::RgbaImage {
    let out = scene.with_extension("png");
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            scene.to_str().unwrap(),
            "--to",
            out.to_str().unwrap(),
            "--width",
            &size.to_string(),
            "--height",
            &size.to_string(),
        ])
        .assert()
        .success();
    image::open(&out).unwrap().into_rgba8()
}

fn luma(p: &image::Rgba<u8>) -> f32 {
    0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32
}

/// The view straddles the pillar shadow's side edge (z = 0.5) a metre and a
/// half from the pillar, so the frame holds only flat ground: shadow on one
/// side of the edge, sunlight on the other, and nothing else.
///
/// Since cascades (ADR-0052) the kernel's ramp, still about 4 texels, is in
/// the nearest cascade's texels, which are finer than the old single
/// volume's 2.5 cm, and a cascade's texel size follows the camera's view,
/// so the ramp's width in pixels depends on the output's resolution and
/// not on the camera: about 9 pixels here, a 3 m view down at 720², the
/// height the games render at. (At 128² it's under a pixel at any camera:
/// a 2048² map's texel is smaller than a 128² frame's pixel.)
#[test]
fn a_shadow_edge_fades_over_a_penumbra_instead_of_stepping() {
    let dir = scratch_dir();
    let size = 720;
    let image = render_sized(
        &write_scene(
            &dir,
            "edge",
            (3.0, 20.0),
            [1.5, 0.0, 0.5],
            45.0,
            true,
            PILLAR,
        ),
        size,
    );

    let lumas: Vec<f32> = image.pixels().map(luma).collect();
    let shadow = lumas.iter().cloned().fold(f32::INFINITY, f32::min);
    let lit = lumas.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
    assert!(
        lit - shadow > 40.0,
        "the shadow ({shadow}) must be clearly darker than the sunlit ground ({lit})"
    );

    // The edge crosses the frame once along its length (720 pixels). The
    // 3×3 kernel's ramp is about 4 shadow-map texels (~1.4 cm, ~9 pixels
    // here) wide, so about 5 pixels per line fall in the middle 60% of it.
    // A single bilinear comparison tap ramps over one texel and gives
    // about 1 per line.
    let intermediate = lumas
        .iter()
        .filter(|&&l| {
            let t = (l - shadow) / (lit - shadow);
            t > 0.2 && t < 0.8
        })
        .count();
    assert!(
        intermediate > 3 * size as usize,
        "only {intermediate} penumbra pixels; the shadow edge is too hard"
    );

    // Along any line across the edge the ramp is monotonic: shadow, a
    // smooth fade, light. No ringing, no banding back and forth.
    let x = size / 2;
    let column: Vec<f32> = (0..size).map(|y| luma(image.get_pixel(x, y))).collect();
    let rising = column[size as usize - 1] > column[0];
    for pair in column.windows(2) {
        let step = if rising {
            pair[1] - pair[0]
        } else {
            pair[0] - pair[1]
        };
        assert!(step > -1.0, "the penumbra is not monotonic: {column:?}");
    }
}

/// The kernel's outer taps reach two texels from the receiver, where a
/// surface tilted away from the light is deeper in the shadow map than the
/// reference depth. Without the normal-offset bias, flat ground under a 10°
/// sun darkened across the whole frame (by up to 14 levels, and the old
/// single tap by 13 at 5°). With it, a
/// shadow-casting sun lights open ground exactly as a non-casting one does.
#[test]
fn a_grazing_sun_does_not_self_shadow_flat_ground() {
    let dir = scratch_dir();
    for elevation in [5.0, 10.0, 20.0] {
        let casting = render(&write_scene(
            &dir,
            &format!("casting{elevation}"),
            OVERHEAD,
            [0.0, 0.0, 0.0],
            elevation,
            true,
            "",
        ));
        let plain = render(&write_scene(
            &dir,
            &format!("plain{elevation}"),
            OVERHEAD,
            [0.0, 0.0, 0.0],
            elevation,
            false,
            "",
        ));
        let darkest = casting
            .pixels()
            .zip(plain.pixels())
            .map(|(c, p)| luma(p) - luma(c))
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(
            darkest <= 2.0,
            "a {elevation}° sun darkens open ground by {darkest} (shadow acne)"
        );
    }
}

/// A camera 2 m up looking toward the horizon over a 400 m ground, the way
/// the sun travels. Under the old single volume (a fixed box ±26 m around
/// the camera target) most of the visible ground lay outside it, and
/// downwind ground was deeper in light space than anything in the box (it
/// was this side that went dark). Since cascades (ADR-0052) the ground out
/// to `shadow_distance` (100 m) is inside them and the rest past it.
fn write_horizon_scene(dir: &Path, name: &str, casts_shadow: bool) -> PathBuf {
    let scene = dir.join(format!("{name}.toml"));
    std::fs::write(
        &scene,
        format!(
            "[[entity]]\nname = \"camera\"\n\n\
             [entity.components.Transform]\nposition = [0.0, 2.0, 0.0]\n\n\
             [entity.components.Camera]\ntarget = [3.5, 1.8, 3.5]\nfov_y_degrees = 60.0\n\
             far = 300.0\n\n\
             [[entity]]\nname = \"sun\"\n\n\
             [entity.components.Transform]\n\n\
             [entity.components.Light]\ntype = \"directional\"\n\
             direction = [0.6, -0.5, 0.6]\ncolor = [1.0, 1.0, 1.0]\nintensity = 3.0\n\
             casts_shadow = {casts_shadow}\n\n\
             [[entity]]\nname = \"ground\"\n\n\
             [entity.components.Transform]\nscale = [100.0, 1.0, 100.0]\n\n\
             [entity.components.MeshRef]\nmesh = \"plane\"\n\n\
             [entity.components.Material]\ncolor = [0.7, 0.7, 0.7]\nroughness = 1.0\n"
        ),
    )
    .unwrap();
    scene
}

/// Nothing outside the shadow volume was rendered into the shadow map, so
/// nothing there may be shadowed. Before this was checked, a clamp-to-edge
/// lookup or a reference depth past the volume's far plane darkened distant
/// ground (the campsite's horizon, once its ground grew past the box). Now
/// the same holds past the last cascade, and no cascade darkens open ground
/// in between.
#[test]
fn ground_outside_the_shadow_volume_is_lit() {
    let dir = scratch_dir();
    let casting = render(&write_horizon_scene(&dir, "casting", true));
    let plain = render(&write_horizon_scene(&dir, "plain", false));
    let darkest = casting
        .pixels()
        .zip(plain.pixels())
        .map(|(c, p)| luma(p) - luma(c))
        .fold(f32::NEG_INFINITY, f32::max);
    assert!(
        darkest <= 2.0,
        "ground outside the shadow volume is darkened by {darkest}"
    );
}
