//! Spot lights (ADR-0050), proven through the real scene text format →
//! `engine render`/`inspect`/`run` path: a cone that matches a point light
//! of the same intensity inside its inner angle, is dark past its outer
//! angle and ramps between; a spot on a wall that leaves the wall above it
//! unlit (the alley's floodlight, *alley P6*); a direction that turns with
//! a prefab instance; scripts that change a cone; and loud failures for
//! bad values.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;

const SIZE: u32 = 128;

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "engine-cli-spot-lights-test-{}-{n}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A dim scene, its only light a directional one of intensity zero (so the
/// renderer doesn't synthesize its fallback sun): `camera` and `target` place the camera, a grey
/// floor 8 m across (and, with `wall`, a grey wall facing +Z in the z = 0
/// plane, 4 m tall), then `lights` (whole `[[entity]]` tables) appended.
fn write_scene(
    dir: &Path,
    name: &str,
    camera: &str,
    target: &str,
    wall: bool,
    lights: &str,
) -> PathBuf {
    let wall = if wall {
        "[[entity]]\nname = \"wall\"\n\n\
         [entity.components.Transform]\nposition = [0.0, 2.0, 0.0]\n\
         rotation = [0.7071068, 0.0, 0.0, 0.7071068]\nscale = [4.0, 1.0, 2.0]\n\n\
         [entity.components.MeshRef]\nmesh = \"plane\"\n\n\
         [entity.components.Material]\ncolor = [0.6, 0.6, 0.6]\n\n"
    } else {
        ""
    };
    let scene = dir.join(format!("{name}.toml"));
    std::fs::write(
        &scene,
        format!(
            "[environment]\nintensity = 0.02\n\n\
             [[entity]]\nname = \"camera\"\n\n\
             [entity.components.Transform]\nposition = {camera}\n\n\
             [entity.components.Camera]\ntarget = {target}\nfov_y_degrees = 50.0\n\n\
             [[entity]]\nname = \"no_sun\"\n\n\
             [entity.components.Transform]\n\n\
             [entity.components.Light]\ntype = \"directional\"\ndirection = [0.0, -1.0, 0.0]\n\
             color = [1.0, 1.0, 1.0]\nintensity = 0.0\n\n\
             [[entity]]\nname = \"floor\"\n\n\
             [entity.components.Transform]\nscale = [4.0, 1.0, 4.0]\n\n\
             [entity.components.MeshRef]\nmesh = \"plane\"\n\n\
             [entity.components.Material]\ncolor = [0.6, 0.6, 0.6]\n\n\
             {wall}{lights}"
        ),
    )
    .unwrap();
    scene
}

/// One light entity's table. `kind` is everything in its `Light` but
/// color and intensity.
fn light(name: &str, position: &str, kind: &str) -> String {
    format!(
        "[[entity]]\nname = \"{name}\"\n\n\
         [entity.components.Transform]\nposition = {position}\n\n\
         [entity.components.Light]\n{kind}\ncolor = [1.0, 1.0, 1.0]\nintensity = 6.0\n\n"
    )
}

fn engine() -> Command {
    let mut command = Command::cargo_bin("engine").unwrap();
    command.env_remove("DISPLAY");
    command
}

fn render(scene: &Path, dir: &Path) -> Result<image::RgbaImage, serde_json::Value> {
    let out = dir.join(format!(
        "{}.png",
        scene.file_stem().unwrap().to_str().unwrap()
    ));
    let output = engine()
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
        return Err(error_json(&output.stderr)["error"].clone());
    }
    Ok(image::open(&out).unwrap().into_rgba8())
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

/// The brightest channel of the pixel at `(x, y)`.
fn level(image: &image::RgbaImage, x: u32, y: u32) -> u8 {
    let p = image.get_pixel(x, y).0;
    p[0].max(p[1]).max(p[2])
}

/// The KHR_lights_punctual cone on a floor. Seen from straight above, a
/// spot 2 m up aiming down with inner 15° and outer 30° lights a disc of
/// radius 2·tan 15° ≈ 0.54 m exactly as a point light of the same
/// intensity does (glTF's candela: the cone doesn't concentrate it), is
/// exactly dark beyond 2·tan 30° ≈ 1.15 m, and ramps down between.
#[test]
fn a_spot_is_a_point_light_inside_its_inner_cone_and_dark_past_its_outer() {
    let dir = scratch_dir();
    let camera = "[0.0, 5.0, 0.001]";
    let target = "[0.0, 0.0, 0.0]";
    let dark = render(&write_scene(&dir, "dark", camera, target, false, ""), &dir).unwrap();
    let point = render(
        &write_scene(
            &dir,
            "point",
            camera,
            target,
            false,
            &light("bulb", "[0.0, 2.0, 0.0]", "type = \"point\"\nrange = 10.0"),
        ),
        &dir,
    )
    .unwrap();
    let spot = render(
        &write_scene(
            &dir,
            "spot",
            camera,
            target,
            false,
            &light(
                "bulb",
                "[0.0, 2.0, 0.0]",
                "type = \"spot\"\ndirection = [0.0, -1.0, 0.0]\nrange = 10.0\n\
                 inner_cone_degrees = 15.0\nouter_cone_degrees = 30.0",
            ),
        ),
        &dir,
    )
    .unwrap();

    // 5 m up with a 50° field of view, the floor is 2·5·tan 25° ≈ 4.66 m
    // across the frame: about 27.5 px per metre at 128 px.
    let centre = SIZE / 2;
    let px_per_m = SIZE as f32 / (2.0 * 5.0 * 25f32.to_radians().tan());
    let column = |metres: f32| centre + (metres * px_per_m).round() as u32;
    let inner = 2.0 * 15f32.to_radians().tan();
    let outer = 2.0 * 30f32.to_radians().tan();

    // Inside the inner cone: the point light's own pixels.
    for x in centre..column(inner - 0.08) {
        let (s, p) = (level(&spot, x, centre), level(&point, x, centre));
        assert!(s.abs_diff(p) <= 1, "x = {x}: spot {s}, point {p}");
    }
    // Past the outer cone: the unlit frame exactly, where the point light
    // still lights the floor.
    for x in column(outer + 0.08)..column(1.9) {
        assert_eq!(
            spot.get_pixel(x, centre),
            dark.get_pixel(x, centre),
            "x = {x}"
        );
        assert!(
            level(&point, x, centre) > level(&dark, x, centre) + 20,
            "x = {x}: the point light should light here"
        );
    }
    // Between: a ramp, below the point light and above dark, falling
    // outward.
    let ramp: Vec<u8> = (column(inner + 0.08)..column(outer - 0.08))
        .map(|x| level(&spot, x, centre))
        .collect();
    assert!(ramp.len() >= 10, "{ramp:?}");
    assert!(ramp.windows(2).all(|w| w[1] <= w[0]), "{ramp:?}");
    let x = column((inner + outer) / 2.0);
    let (s, p, d) = (
        level(&spot, x, centre),
        level(&point, x, centre),
        level(&dark, x, centre),
    );
    assert!(
        s + 10 < p && s > d + 10,
        "mid-ramp: spot {s}, point {p}, dark {d}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// *alley P6*: a light on a wall aimed down and out. As a point light it
/// lights the wall above itself as brightly as below; as a spot whose cone
/// (outer 50°, aimed 45° below horizontal) stays below the horizontal, the
/// wall above it gets nothing, and the floor in front is lit.
#[test]
fn a_spot_on_a_wall_leaves_the_wall_above_it_dark() {
    let dir = scratch_dir();
    let camera = "[0.0, 2.0, 6.0]";
    let target = "[0.0, 2.0, 0.0]";
    let position = "[0.0, 2.0, 0.25]";
    let dark = render(&write_scene(&dir, "dark", camera, target, true, ""), &dir).unwrap();
    let point = render(
        &write_scene(
            &dir,
            "point",
            camera,
            target,
            true,
            &light("flood", position, "type = \"point\"\nrange = 10.0"),
        ),
        &dir,
    )
    .unwrap();
    let spot = render(
        &write_scene(
            &dir,
            "spot",
            camera,
            target,
            true,
            &light(
                "flood",
                position,
                "type = \"spot\"\ndirection = [0.0, -1.0, 1.0]\nrange = 10.0\n\
                 inner_cone_degrees = 35.0\nouter_cone_degrees = 50.0",
            ),
        ),
        &dir,
    )
    .unwrap();
    // The camera looks level at the light's height, so the upper half of
    // the frame is wall above it.
    let mut lit_by_point = 0;
    for y in 0..SIZE / 2 - 4 {
        for x in 0..SIZE {
            assert_eq!(spot.get_pixel(x, y), dark.get_pixel(x, y), "({x}, {y})");
            if level(&point, x, y) > level(&dark, x, y) + 10 {
                lit_by_point += 1;
            }
        }
    }
    assert!(lit_by_point > 1000, "{lit_by_point}");
    // The wall below the light, and the floor in front of it, are lit.
    let lit_below = (SIZE / 2 + 8..SIZE)
        .flat_map(|y| (0..SIZE).map(move |x| (x, y)))
        .filter(|&(x, y)| level(&spot, x, y) > level(&dark, x, y) + 10)
        .count();
    assert!(lit_below > 1000, "{lit_below}");
    std::fs::remove_dir_all(&dir).ok();
}

/// A spot's direction is in its entity's frame, so a spot that's a prefab
/// part turns with its instance (ADR-0050): a lamp prefab aiming along its
/// own +Z, placed turned a quarter about Y, renders as a hand-placed spot
/// aiming along world +X.
#[test]
fn a_spot_in_a_prefab_turns_with_its_instance() {
    let dir = scratch_dir();
    let camera = "[0.0, 6.0, 4.0]";
    let target = "[0.0, 0.0, 0.0]";
    let world = render(
        &write_scene(
            &dir,
            "world",
            camera,
            target,
            false,
            &light(
                "lamp/light",
                "[0.0, 1.5, 0.0]",
                "type = \"spot\"\ndirection = [1.0, -1.0, 0.0]\nrange = 10.0\n\
                 inner_cone_degrees = 10.0\nouter_cone_degrees = 25.0",
            ),
        ),
        &dir,
    )
    .unwrap();
    let prefab = render(
        &write_scene(
            &dir,
            "prefab",
            camera,
            target,
            false,
            "[[prefab.lamp.part]]\nname = \"light\"\n\
             components.Transform = { position = [0.0, 1.5, 0.0] }\n\
             components.Light = { type = \"spot\", direction = [0.0, -1.0, 1.0], range = 10.0, \
             inner_cone_degrees = 10.0, outer_cone_degrees = 25.0, color = [1.0, 1.0, 1.0], \
             intensity = 6.0 }\n\n\
             [[entity]]\nname = \"lamp\"\nprefab = \"lamp\"\n\
             components.Transform = { rotation = [0.0, 0.7071068, 0.0, 0.7071068] }\n\n",
        ),
        &dir,
    )
    .unwrap();
    let mut lit = 0;
    for (p, q) in world.pixels().zip(prefab.pixels()) {
        for (a, b) in p.0.iter().zip(q.0.iter()) {
            assert!(a.abs_diff(*b) <= 1, "{p:?} vs {q:?}");
        }
        if p.0[0] > 40 {
            lit += 1;
        }
    }
    assert!(lit > 300, "the cone should be in frame ({lit} pixels)");
    std::fs::remove_dir_all(&dir).ok();
}

/// `inspect` shows a spot as the scene wrote it, with glTF's default
/// cone angles filled in.
#[test]
fn inspect_shows_a_spot_light_with_its_cone() {
    let dir = scratch_dir();
    let scene = write_scene(
        &dir,
        "inspect",
        "[0.0, 2.0, 5.0]",
        "[0.0, 0.0, 0.0]",
        false,
        &(light(
            "narrow",
            "[0.0, 2.0, 0.0]",
            "type = \"spot\"\ndirection = [0.0, -1.0, 0.0]\nrange = 8.0\n\
             inner_cone_degrees = 12.5\nouter_cone_degrees = 20.0",
        ) + &light(
            "defaults",
            "[1.0, 2.0, 0.0]",
            "type = \"spot\"\ndirection = [0.0, -1.0, 0.0]\nrange = 8.0",
        )),
    );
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
    let light_of = |name: &str| {
        dump["entities"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["components"]["SceneName"] == name)
            .unwrap()["components"]["Light"]
            .clone()
    };
    assert_eq!(
        light_of("narrow"),
        serde_json::json!({
            "type": "spot", "direction": [0.0, -1.0, 0.0], "range": 8.0,
            "inner_cone_degrees": 12.5, "outer_cone_degrees": 20.0,
            "color": [1.0, 1.0, 1.0], "intensity": 6.0, "casts_shadow": false,
        })
    );
    let defaults = light_of("defaults");
    assert_eq!(defaults["inner_cone_degrees"], 0.0);
    assert_eq!(defaults["outer_cone_degrees"], 45.0);
    std::fs::remove_dir_all(&dir).ok();
}

/// A script can change a spot's cone like any component; a cone it
/// widens past 90° fails the render loudly.
#[test]
fn a_script_can_change_a_spots_cone_and_a_bad_one_fails_the_render() {
    let dir = scratch_dir();
    let script = dir.join("widen.lua");
    std::fs::write(
        &script,
        "function on_tick(components, tick, dt)\n\
         \x20   local light = components.Light\n\
         \x20   light.outer_cone_degrees = light.outer_cone_degrees + 10.0\n\
         \x20   return { Light = light }\n\
         end\n",
    )
    .unwrap();
    let scene = write_scene(
        &dir,
        "scripted",
        "[0.0, 4.0, 4.0]",
        "[0.0, 0.0, 0.0]",
        false,
        &format!(
            "{}[entity.components.Script]\npath = \"{}\"\nfunction = \"on_tick\"\n\n",
            light(
                "flood",
                "[0.0, 2.0, 0.0]",
                "type = \"spot\"\ndirection = [0.0, -1.0, 0.0]\nrange = 8.0\n\
                 outer_cone_degrees = 20.0",
            ),
            script.display()
        ),
    );
    let output = engine()
        .args([
            "run",
            scene.to_str().unwrap(),
            "--ticks",
            "3",
            "--format",
            "json",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let run: serde_json::Value = serde_json::from_slice(&output).unwrap();
    let flood = run["world"]["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["components"]["SceneName"] == "flood")
        .unwrap()
        .clone();
    assert_eq!(flood["components"]["Light"]["outer_cone_degrees"], 50.0);
    assert_eq!(flood["components"]["Light"]["type"], "spot");

    let out = dir.join("widened.png");
    let output = engine()
        .args([
            "render",
            scene.to_str().unwrap(),
            "--to",
            out.to_str().unwrap(),
            "--ticks",
            "8",
            "--width",
            "32",
            "--height",
            "32",
            "--format",
            "json",
        ])
        .assert()
        .failure()
        .get_output()
        .stderr
        .clone();
    let error = error_json(&output);
    assert_eq!(error["error"]["code"], "RENDER_INVALID_LIGHT");
    assert!(error["error"]["message"]
        .as_str()
        .unwrap()
        .contains("outer_cone_degrees"));
    assert!(error["error"]["context"]["entity"].is_string());
    std::fs::remove_dir_all(&dir).ok();
}

/// Bad spot values fail loudly with a stable code: out-of-range cones and
/// ranges at render time, a misspelled or misplaced key at load, and a
/// spot shadow caster until local lights cast shadows.
#[test]
fn bad_spot_lights_are_structured_errors() {
    let dir = scratch_dir();
    let spot = |extra: &str| {
        light(
            "flood",
            "[0.0, 2.0, 0.0]",
            &format!("type = \"spot\"\ndirection = [0.0, -1.0, 0.0]\n{extra}"),
        )
    };
    let cases = [
        (
            "inner_past_outer",
            spot("range = 8.0\ninner_cone_degrees = 40.0\nouter_cone_degrees = 30.0"),
            "RENDER_INVALID_LIGHT",
        ),
        (
            "outer_past_90",
            spot("range = 8.0\nouter_cone_degrees = 100.0"),
            "RENDER_INVALID_LIGHT",
        ),
        (
            "outer_zero",
            spot("range = 8.0\nouter_cone_degrees = 0.0"),
            "RENDER_INVALID_LIGHT",
        ),
        (
            "negative_inner",
            spot("range = 8.0\ninner_cone_degrees = -5.0"),
            "RENDER_INVALID_LIGHT",
        ),
        ("zero_range", spot("range = 0.0"), "RENDER_INVALID_LIGHT"),
        (
            "zero_direction",
            light(
                "flood",
                "[0.0, 2.0, 0.0]",
                "type = \"spot\"\ndirection = [0.0, 0.0, 0.0]\nrange = 8.0",
            ),
            "RENDER_INVALID_LIGHT",
        ),
        (
            "nan_cone",
            spot("range = 8.0\nouter_cone_degrees = nan"),
            "SCENE_COMPONENT_ERROR",
        ),
        (
            "misspelled",
            spot("range = 8.0\nouter_cone_degree = 30.0"),
            "SCENE_COMPONENT_ERROR",
        ),
        (
            "cone_on_a_point",
            light(
                "flood",
                "[0.0, 2.0, 0.0]",
                "type = \"point\"\nrange = 8.0\nouter_cone_degrees = 30.0",
            ),
            "SCENE_COMPONENT_ERROR",
        ),
        (
            "missing_range",
            spot("outer_cone_degrees = 30.0"),
            "SCENE_COMPONENT_ERROR",
        ),
        (
            "shadow_caster",
            spot("range = 8.0\ncasts_shadow = true"),
            "RENDER_UNSUPPORTED_SHADOW_CASTER",
        ),
    ];
    for (name, lights, code) in cases {
        let scene = write_scene(
            &dir,
            name,
            "[0.0, 4.0, 4.0]",
            "[0.0, 0.0, 0.0]",
            false,
            &lights,
        );
        let error = render(&scene, &dir).expect_err(name);
        assert_eq!(error["code"], code, "{name}: {error}");
        if code == "RENDER_INVALID_LIGHT" {
            assert!(error["context"]["entity"].is_string(), "{name}: {error}");
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}
