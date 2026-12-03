//! Cascaded shadow maps for the sun (ADR-0052), through the real scene
//! text format → `engine render`/`inspect` path: shadows reach past the
//! old fixed 26 m volume and end at `Camera.shadow_distance`; a camera move
//! smaller than a shadow texel doesn't make shadow edges shimmer; a shadow
//! crosses every cascade boundary without a seam; no cascade self-shadows
//! open ground under a grazing sun; and the new setting shows in `inspect`,
//! follows a script, and fails loudly on a bad value.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;

const SIZE: u32 = 256;

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "engine-cli-cascaded-shadows-test-{}-{n}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The direction a sun `elevation` degrees above the horizon travels, its
/// horizontal part `azimuth` degrees from +X toward +Z.
fn sun_direction(elevation: f32, azimuth: f32) -> [f32; 3] {
    let (e, a) = (elevation.to_radians(), azimuth.to_radians());
    [e.cos() * a.cos(), -e.sin(), e.cos() * a.sin()]
}

/// A scene: a camera at `camera` looking at `target` (60°, MSAA off, so
/// every intermediate level on the ground comes from shadow filtering, not
/// edge coverage), plus `camera_extra` lines in its `Camera`; a sun
/// travelling along `sun`; a flat grey 400 m ground; then `extra`.
#[allow(clippy::too_many_arguments)]
fn scene(
    dir: &Path,
    name: &str,
    camera: [f32; 3],
    target: [f32; 3],
    camera_extra: &str,
    sun: [f32; 3],
    casts_shadow: bool,
    extra: &str,
) -> PathBuf {
    let path = dir.join(format!("{name}.toml"));
    std::fs::write(
        &path,
        format!(
            "[[entity]]\nname = \"camera\"\n\n\
             [entity.components.Transform]\nposition = {camera:?}\n\n\
             [entity.components.Camera]\ntarget = {target:?}\nfov_y_degrees = 60.0\n\
             far = 300.0\nmsaa = 1\n{camera_extra}\n\n\
             [[entity]]\nname = \"sun\"\n\n\
             [entity.components.Transform]\n\n\
             [entity.components.Light]\ntype = \"directional\"\n\
             direction = {sun:?}\ncolor = [1.0, 1.0, 1.0]\nintensity = 3.0\n\
             casts_shadow = {casts_shadow}\n\n\
             [[entity]]\nname = \"ground\"\n\n\
             [entity.components.Transform]\nscale = [100.0, 1.0, 100.0]\n\n\
             [entity.components.MeshRef]\nmesh = \"plane\"\n\n\
             [entity.components.Material]\ncolor = [0.7, 0.7, 0.7]\nroughness = 1.0\n\n\
             {extra}"
        ),
    )
    .unwrap();
    path
}

/// A grey box: the built-in unit cube at `position`, scaled and turned
/// `yaw` degrees around +Y.
fn cube(name: &str, position: [f32; 3], scale: [f32; 3], yaw: f32) -> String {
    let half = (yaw * 0.5).to_radians();
    format!(
        "[[entity]]\nname = \"{name}\"\n\n\
         [entity.components.Transform]\nposition = {position:?}\nscale = {scale:?}\n\
         rotation = [0.0, {}, 0.0, {}]\n\n\
         [entity.components.MeshRef]\nmesh = \"cube\"\n\n\
         [entity.components.Material]\ncolor = [0.7, 0.7, 0.7]\nroughness = 1.0\n\n",
        half.sin(),
        half.cos()
    )
}

fn engine() -> Command {
    let mut command = Command::cargo_bin("engine").unwrap();
    command.env_remove("DISPLAY");
    command
}

fn render_sized(scene: &Path, size: u32) -> Result<image::RgbaImage, serde_json::Value> {
    let out = scene.with_extension("png");
    let output = engine()
        .args([
            "render",
            scene.to_str().unwrap(),
            "--to",
            out.to_str().unwrap(),
            "--width",
            &size.to_string(),
            "--height",
            &size.to_string(),
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    if !output.status.success() {
        return Err(error_json(&output.stderr)["error"].clone());
    }
    Ok(image::open(&out).unwrap().into_rgba8())
}

fn render(scene: &Path) -> Result<image::RgbaImage, serde_json::Value> {
    render_sized(scene, SIZE)
}

/// The `{"error": ...}` line of a failed command's stderr (a GPU driver
/// may print warnings before it).
fn error_json(stderr: &[u8]) -> serde_json::Value {
    let text = String::from_utf8_lossy(stderr);
    text.lines()
        .rev()
        .find_map(|line| serde_json::from_str(line).ok())
        .unwrap_or_else(|| panic!("no JSON error in stderr: {text}"))
}

fn luma(p: &image::Rgba<u8>) -> f32 {
    0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32
}

/// How much darker each pixel of `a` is than the same pixel of `b`.
fn darkening(a: &image::RgbaImage, b: &image::RgbaImage) -> Vec<f32> {
    a.pixels()
        .zip(b.pixels())
        .map(|(a, b)| luma(b) - luma(a))
        .collect()
}

/// The camera 20 m up looking 60 m out, with its look-at target a metre
/// ahead the way the first-person controller sets it. The old single
/// volume was a fixed box ±26 m around that target, so a pillar 60 m out
/// cast nothing there.
const FAR_CAMERA: [f32; 3] = [0.0, 20.0, 0.0];
const FAR_TARGET: [f32; 3] = [0.0, 19.684, -0.949];

/// A 3 × 6 × 6 m pillar 60 m from the camera, lit from the side so its
/// shadow falls across the ground toward +X.
fn far_pillar_scene(dir: &Path, name: &str, casts: bool, camera_extra: &str) -> PathBuf {
    scene(
        dir,
        name,
        FAR_CAMERA,
        FAR_TARGET,
        camera_extra,
        sun_direction(30.0, 0.0),
        casts,
        &cube("pillar", [0.0, 3.0, -60.0], [3.0, 6.0, 6.0], 0.0),
    )
}

/// The sun's shadows reach past the old 26 m volume (*alley P18*,
/// *campsite P17*): a pillar 60 m out shadows the ground beside it. With
/// `shadow_distance` short of it, it casts nothing.
#[test]
fn shadows_reach_past_the_old_fixed_volume() {
    let dir = scratch_dir();
    let plain = render(&far_pillar_scene(&dir, "plain", false, "")).unwrap();
    let casting = render(&far_pillar_scene(&dir, "casting", true, "")).unwrap();
    let shadowed = darkening(&casting, &plain)
        .iter()
        .filter(|&&d| d > 20.0)
        .count();
    assert!(
        shadowed > 60,
        "the pillar 60 m out should shadow the ground: only {shadowed} pixels darker"
    );

    let short = render(&far_pillar_scene(
        &dir,
        "short",
        true,
        "shadow_distance = 40.0",
    ))
    .unwrap();
    let darkest = darkening(&short, &plain)
        .into_iter()
        .fold(f32::NEG_INFINITY, f32::max);
    assert!(
        darkest <= 2.0,
        "with shadow_distance = 40 nothing 60 m out is shadowed, but a pixel is {darkest} darker"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A camera `height` m up looking straight down (tilted a ten-thousandth
/// of a radian, since a look-at camera can't look exactly along its up
/// vector), moved by `offset`, over ground striped with the shadows of a
/// row of posts standing out of frame to its west: image x is world +X,
/// image up world -Z. The ground is parallel to the image plane, so moving
/// the camera across it moves its image without distorting it.
fn overhead_scene(dir: &Path, name: &str, height: f32, offset: [f32; 2], casts: bool) -> PathBuf {
    let [dx, dz] = offset;
    // Out of frame (the frame is ±0.58 × height across), and tall enough
    // that a 35° sun 20° off +X throws their shadows most of the way
    // across it.
    let x = -(0.6 * height + 0.5);
    let post_height = (0.8 * height + 0.5) / 1.34;
    let posts: String = (-3..=3)
        .map(|i| {
            cube(
                &format!("post{}", i + 3),
                [x, 0.5 * post_height, 0.4 * height * i as f32],
                [0.2, post_height, 0.15 * height],
                0.0,
            )
        })
        .collect();
    scene(
        dir,
        name,
        [dx, height, dz],
        [dx, 0.0, dz - 0.0001 * height],
        "",
        sun_direction(35.0, -20.0),
        casts,
        &posts,
    )
}

/// The cascades are texel-snapped (ADR-0052, campsite P29): their texel
/// grids stay fixed in the world as the camera moves, so moving the camera
/// across the ground by exactly one pixel's footprint (a fraction of a
/// shadow texel past a whole number of them) moves the shadowed ground's
/// image by exactly one pixel and changes nothing else. Unsnapped, every
/// shadow edge would be rasterized onto different texels, and shimmer as
/// the player walked. One height per cascade (3, 10, 22 and 50 m, each
/// clear of a blend band).
#[test]
fn a_camera_move_does_not_shimmer_the_shadows() {
    let dir = scratch_dir();
    for height in [3.0, 10.0, 22.0, 50.0] {
        let pixel = 2.0 * height * 30f32.to_radians().tan() / SIZE as f32;
        let here = render(&overhead_scene(&dir, "here", height, [0.0, 0.0], true)).unwrap();
        let plain = render(&overhead_scene(&dir, "plain", height, [0.0, 0.0], false)).unwrap();
        let striped = darkening(&here, &plain)
            .iter()
            .filter(|&&d| d > 20.0)
            .count();
        assert!(
            striped > 5000,
            "{height} m: the posts' shadows should stripe the ground ({striped} pixels)"
        );
        // A camera step east moves the ground's image one pixel left; a
        // step north (-Z, image up) moves it one pixel down.
        for (name, offset, (sx, sy)) in [
            ("east", [pixel, 0.0], (1i64, 0i64)),
            ("north", [0.0, -pixel], (0, -1)),
        ] {
            let moved = render(&overhead_scene(&dir, name, height, offset, true)).unwrap();
            let mut changed: f32 = 0.0;
            for y in 2..SIZE - 2 {
                for x in 2..SIZE - 2 {
                    let before = here.get_pixel((x as i64 + sx) as u32, (y as i64 + sy) as u32);
                    changed = changed.max((luma(before) - luma(moved.get_pixel(x, y))).abs());
                }
            }
            assert!(
                changed <= 2.0,
                "{height} m: a one-pixel step {name} changed the shadowed ground by {changed}: the shadow edges shimmer"
            );
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// A 2 m wall running straight away from a camera 8 m up, from 2 m to
/// 95 m out, the sun low across it, so its shadow is a strip along the
/// ground through every cascade boundary (about 7, 15 and 32 m).
fn wall_scene(dir: &Path, name: &str, casts: bool) -> PathBuf {
    scene(
        dir,
        name,
        [0.5, 8.0, 0.0],
        [0.5, 0.0, -40.0],
        "",
        sun_direction(35.0, 0.0),
        casts,
        &cube("wall", [-1.0, 1.0, -48.5], [0.3, 2.0, 93.0], 0.0),
    )
}

/// Each image row of the ground is one distance from the camera, so a seam
/// between cascades would be a row where the shadow strip jumps: a gap of
/// light, a dark line, or its edge stepping sideways. Down the frame from
/// about 70 m to 9 m, the strip's middle (straight below the camera's
/// axis) stays as dark from row to row, and its far edge moves smoothly.
#[test]
fn a_shadow_crosses_the_cascade_boundaries_without_a_seam() {
    let dir = scratch_dir();
    let casting = render(&wall_scene(&dir, "casting", true)).unwrap();
    let plain = render(&wall_scene(&dir, "plain", false)).unwrap();
    let center = SIZE / 2;
    // Rows 108 (about 70 m out) to the bottom (about 9 m).
    let rows = 108..SIZE;
    let mut shade = Vec::new();
    let mut edge = Vec::new();
    for y in rows.clone() {
        let lit = luma(plain.get_pixel(center, y));
        let dark = luma(casting.get_pixel(center, y));
        assert!(
            lit - dark > 40.0,
            "row {y}: the strip's middle should be in shadow ({dark} vs {lit} lit)"
        );
        shade.push(dark);
        // Well clear of the strip, the ground is lit exactly as without
        // shadows: no cascade's transition darkens it.
        let (x, y) = (SIZE - 4, y);
        let darker = luma(plain.get_pixel(x, y)) - luma(casting.get_pixel(x, y));
        assert!(
            darker <= 2.0,
            "row {y}: open ground beside the strip is {darker} darker than unshadowed"
        );
        // The strip's far edge: the first column right of the middle
        // that's at least half lit.
        let x = (center..SIZE)
            .find(|&x| {
                let lit = luma(plain.get_pixel(x, y));
                luma(casting.get_pixel(x, y)) > lit - 0.5 * (lit - dark)
            })
            .unwrap_or_else(|| panic!("row {y}: the strip has no lit side in frame"));
        edge.push(x as f32);
    }
    for (i, pair) in shade.windows(2).enumerate() {
        assert!(
            (pair[1] - pair[0]).abs() <= 2.0,
            "row {}: the shadow's level jumps from {} to {}",
            rows.start as usize + i + 1,
            pair[0],
            pair[1]
        );
    }
    for (i, pair) in edge.windows(2).enumerate() {
        assert!(
            (pair[1] - pair[0]).abs() <= 2.0,
            "row {}: the shadow's edge steps from column {} to {}",
            rows.start as usize + i + 1,
            pair[0],
            pair[1]
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// No cascade self-shadows open ground (shadow acne): over a 400 m ground
/// seen from eye height toward the horizon and from 30 m up, every
/// cascade's biases (in its own texels) keep a shadow-casting sun from
/// darkening any pixel that the same sun not casting lights, at
/// elevations down to 2°.
#[test]
fn a_grazing_sun_does_not_self_shadow_ground_in_any_cascade() {
    let dir = scratch_dir();
    for (view, camera, target) in [
        ("eye", [0.0, 1.7, 0.0], [0.0, 1.0, -20.0]),
        ("high", [0.0, 30.0, 0.0], [0.0, 0.0, -40.0]),
    ] {
        for elevation in [2.0, 5.0, 10.0, 20.0] {
            for azimuth in [0.0, 200.0] {
                let sun = sun_direction(elevation, azimuth);
                let name = format!("{view}-{elevation}-{azimuth}");
                let casting = render(&scene(
                    &dir,
                    &format!("{name}-c"),
                    camera,
                    target,
                    "",
                    sun,
                    true,
                    "",
                ))
                .unwrap();
                let plain = render(&scene(
                    &dir,
                    &format!("{name}-p"),
                    camera,
                    target,
                    "",
                    sun,
                    false,
                    "",
                ))
                .unwrap();
                let darkest = darkening(&casting, &plain)
                    .into_iter()
                    .fold(f32::NEG_INFINITY, f32::max);
                assert!(
                    darkest <= 2.0,
                    "{view}: a {elevation}° sun at {azimuth}° darkens open ground by {darkest} (shadow acne)"
                );
            }
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// `Camera.shadow_distance` is part of the scene format: `inspect` shows
/// it (100 m by default), and a value that isn't a finite distance past
/// the near plane fails to render with a structured error that names it;
/// one of the wrong type fails to load.
#[test]
fn shadow_distance_shows_in_inspect_and_bad_values_fail_loudly() {
    let dir = scratch_dir();
    let inspect = |scene: &Path| -> serde_json::Value {
        let output = engine()
            .args([
                "inspect",
                "--scene",
                scene.to_str().unwrap(),
                "--format",
                "json",
            ])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        let dump: serde_json::Value = serde_json::from_slice(&output).unwrap();
        dump["entities"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["components"]["SceneName"] == "camera")
            .unwrap()["components"]["Camera"]
            .clone()
    };
    let default = far_pillar_scene(&dir, "default", true, "");
    assert_eq!(inspect(&default)["shadow_distance"], 100.0);
    let set = far_pillar_scene(&dir, "set", true, "shadow_distance = 40.0");
    assert_eq!(inspect(&set)["shadow_distance"], 40.0);

    for (name, value) in [
        ("zero", "0.0"),
        ("negative", "-5.0"),
        ("inside_near", "0.05"),
    ] {
        let scene = far_pillar_scene(&dir, name, true, &format!("shadow_distance = {value}"));
        let error = render(&scene).expect_err(name);
        assert_eq!(
            error["code"], "RENDER_INVALID_SHADOW_DISTANCE",
            "{name}: {error}"
        );
        assert_eq!(
            error["context"]["shadow_distance"].as_f64().unwrap() as f32,
            value.parse::<f32>().unwrap(),
            "{name}: {error}"
        );
        assert!(
            (error["context"]["near"].as_f64().unwrap() - 0.1).abs() < 1e-6,
            "{name}: {error}"
        );
    }
    let mistyped = far_pillar_scene(&dir, "mistyped", true, "shadow_distance = \"far\"");
    let error = render(&mistyped).expect_err("mistyped");
    assert_eq!(error["code"], "SCENE_COMPONENT_ERROR", "{error}");
    std::fs::remove_dir_all(&dir).ok();
}

/// `shadow_distance` is re-read every frame, so a script can change it: one
/// that pulls it in from 100 to 40 m renders as the scene authored at 40 m
/// (the far pillar's shadow gone), not as the one at 100 m.
#[test]
fn a_script_can_change_the_shadow_distance() {
    let dir = scratch_dir();
    let script = dir.join("distance.lua");
    std::fs::write(
        &script,
        "function on_tick(components, tick, dt)\n\
         \x20   local c = components.Camera\n\
         \x20   c.shadow_distance = 40.0\n\
         \x20   return { Camera = c }\n\
         end\n",
    )
    .unwrap();
    let scripted = far_pillar_scene(
        &dir,
        "scripted",
        true,
        &format!(
            "\n[entity.components.Script]\npath = \"{}\"\nfunction = \"on_tick\"",
            script.display()
        ),
    );
    let authored = far_pillar_scene(&dir, "authored", true, "shadow_distance = 40.0");
    let default = far_pillar_scene(&dir, "default", true, "");
    let scripted = render(&scripted).unwrap();
    assert!(
        scripted == render(&authored).unwrap(),
        "the scripted shadow distance should render as the authored one"
    );
    assert!(
        scripted != render(&default).unwrap(),
        "the default distance should render differently"
    );
    std::fs::remove_dir_all(&dir).ok();
}
