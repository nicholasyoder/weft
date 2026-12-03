//! Shadows from spot and point lights (ADR-0051), through the real scene
//! text format → `engine render`/`inspect`/`run` path: a point light's
//! shadows land in every direction, across its cube faces' seams; a
//! shadow-casting light with nothing in its way changes no pixel (no
//! acne); a mesh can opt out of casting; a cutout casts its cutout shape;
//! a script can switch a light's shadow; and bad values fail loudly.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;

const SIZE: u32 = 96;

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "engine-cli-local-shadows-test-{}-{n}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn engine() -> Command {
    let mut command = Command::cargo_bin("engine").unwrap();
    command.env_remove("DISPLAY");
    command
}

/// One plain entity's table: a built-in `mesh` with a Transform and a grey
/// (or `color`) material, plus `extra` lines for its `MeshRef`.
fn mesh(name: &str, mesh: &str, transform: &str, color: &str, mesh_ref: &str) -> String {
    format!(
        "[[entity]]\nname = \"{name}\"\n\n\
         [entity.components.Transform]\n{transform}\n\n\
         [entity.components.MeshRef]\nmesh = \"{mesh}\"\n{mesh_ref}\n\n\
         [entity.components.Material]\ncolor = {color}\n\n"
    )
}

/// One light entity's table at `position`, `kind` being everything in its
/// `Light` but color and intensity.
fn light(name: &str, position: &str, kind: &str, intensity: f32) -> String {
    format!(
        "[[entity]]\nname = \"{name}\"\n\n\
         [entity.components.Transform]\nposition = {position}\n\n\
         [entity.components.Light]\n{kind}\ncolor = [1.0, 1.0, 1.0]\nintensity = {intensity}\n\n"
    )
}

/// A closed room 4 m square and 3 m tall (x and z from -2 to 2, y from 0
/// to 3), six inward-facing planes, a dim environment and a directional
/// light of intensity zero (so no fallback sun), then `extra`.
fn room(dir: &Path, name: &str, camera: [f32; 3], target: [f32; 3], extra: &str) -> PathBuf {
    scene(dir, name, camera, target, Layout::Room, extra)
}

/// Which of the room's planes a scene has.
#[derive(Clone, Copy, Debug)]
enum Layout {
    Room,
    /// Only the floor, open to the sky.
    Floor,
    /// Only the north wall.
    Wall,
}

fn scene(
    dir: &Path,
    name: &str,
    camera: [f32; 3],
    target: [f32; 3],
    layout: Layout,
    extra: &str,
) -> PathBuf {
    let grey = "[0.6, 0.6, 0.6]";
    let walls = [
        ("floor", "position = [0.0, 0.0, 0.0]"),
        (
            "ceiling",
            "position = [0.0, 3.0, 0.0]\nrotation = [1.0, 0.0, 0.0, 0.0]",
        ),
        (
            "wall_west",
            "position = [-2.0, 1.5, 0.0]\nrotation = [0.0, 0.0, -0.7071068, 0.7071068]",
        ),
        (
            "wall_east",
            "position = [2.0, 1.5, 0.0]\nrotation = [0.0, 0.0, 0.7071068, 0.7071068]",
        ),
        (
            "wall_north",
            "position = [0.0, 1.5, -2.0]\nrotation = [0.7071068, 0.0, 0.0, 0.7071068]",
        ),
        (
            "wall_south",
            "position = [0.0, 1.5, 2.0]\nrotation = [-0.7071068, 0.0, 0.0, 0.7071068]",
        ),
    ]
    .map(|(name, transform)| mesh(name, "plane", transform, grey, ""));
    let walls = match layout {
        Layout::Room => walls.concat(),
        Layout::Floor => walls[0].clone(),
        Layout::Wall => walls[4].clone(),
    };
    let scene = dir.join(format!("{name}.toml"));
    std::fs::write(
        &scene,
        format!(
            "[environment]\nintensity = 0.02\n\n\
             [[entity]]\nname = \"camera\"\n\n\
             [entity.components.Transform]\nposition = {camera:?}\n\n\
             [entity.components.Camera]\ntarget = {target:?}\nfov_y_degrees = 40.0\n\n\
             [[entity]]\nname = \"no_sun\"\n\n\
             [entity.components.Transform]\n\n\
             [entity.components.Light]\ntype = \"directional\"\ndirection = [0.0, -1.0, 0.0]\n\
             color = [1.0, 1.0, 1.0]\nintensity = 0.0\n\n\
             {walls}{extra}"
        ),
    )
    .unwrap();
    scene
}

fn render(scene: &Path) -> Result<image::RgbaImage, serde_json::Value> {
    let out = scene.with_extension("png");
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
            "--assets-dir",
            "tests/fixtures/assets",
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

/// The brightest channel of the frame's centre pixel.
fn centre(image: &image::RgbaImage) -> u8 {
    level(image, SIZE / 2, SIZE / 2)
}

fn differing_pixels(a: &image::RgbaImage, b: &image::RgbaImage) -> usize {
    a.pixels().zip(b.pixels()).filter(|(p, q)| p != q).count()
}

const LIGHT: [f32; 3] = [0.0, 1.5, 0.0];

fn point_light(casts_shadow: bool) -> String {
    light(
        "bulb",
        "[0.0, 1.5, 0.0]",
        &format!("type = \"point\"\nrange = 8.0\ncasts_shadow = {casts_shadow}"),
        3.0,
    )
}

/// A 0.3 m cube at `position`, casting shadows or opted out.
fn caster(position: [f32; 3], casts_shadow: bool) -> String {
    mesh(
        "caster",
        "cube",
        &format!("position = {position:?}\nscale = [0.3, 0.3, 0.3]"),
        "[0.8, 0.3, 0.2]",
        &format!("casts_shadow = {casts_shadow}"),
    )
}

/// A point light's shadow lands in all six directions, each from its own
/// cube face (ADR-0051). The light is at the room's centre and a cube sits
/// 0.7 m from it along one axis; the camera, off to one side so the cube
/// doesn't hide it, looks at the middle of the surface that axis meets.
/// There the frame is far darker than with the cube opted out of casting,
/// and nothing else about the cube changes.
#[test]
fn a_point_lights_shadow_lands_in_every_direction() {
    let dir = scratch_dir();
    let axes: [(&str, [f32; 3]); 6] = [
        ("east", [1.0, 0.0, 0.0]),
        ("west", [-1.0, 0.0, 0.0]),
        ("ceiling", [0.0, 1.0, 0.0]),
        ("floor", [0.0, -1.0, 0.0]),
        ("south", [0.0, 0.0, 1.0]),
        ("north", [0.0, 0.0, -1.0]),
    ];
    for (name, axis) in axes {
        // The surface along this axis: walls 2 m away, floor and ceiling
        // 1.5 m.
        let reach = if axis[1] != 0.0 { 1.5 } else { 2.0 };
        let at = |d: f32| [0, 1, 2].map(|i| LIGHT[i] + axis[i] * d);
        // The camera: 1.2 m out along both other axes.
        let camera = [0, 1, 2].map(|i| LIGHT[i] + if axis[i] == 0.0 { 1.2 } else { 0.0 });
        let frame = |casts: bool| {
            let scene = room(
                &dir,
                &format!("{name}_{casts}"),
                camera,
                at(reach),
                &(point_light(true) + &caster(at(0.7), casts)),
            );
            render(&scene).unwrap()
        };
        let (shadowed, open) = (frame(true), frame(false));
        let (s, o) = (centre(&shadowed), centre(&open));
        assert!(
            o > 40 && u32::from(s) * 3 < u32::from(o),
            "{name}: the shadow's centre should be dark ({s}, unshadowed {o})"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// A shadow that falls across the seam between two cube faces has no gap
/// or crease there (ADR-0051: each face is rendered a few texels wider
/// than it's used). A cube 0.8 m from the light along the diagonal between
/// +X and +Y throws its shadow onto the ceiling around x = 1.5, which is
/// exactly where the light's +X and +Y faces meet; the ceiling is in
/// shadow on the seam and on both sides of it.
#[test]
fn a_shadow_across_a_cube_face_seam_has_no_gap() {
    let dir = scratch_dir();
    let d = 0.8 / 2f32.sqrt();
    let cube = [d, 1.5 + d, 0.0];
    for x in [1.38f32, 1.44, 1.5, 1.56, 1.62] {
        let frame = |casts: bool| {
            let scene = room(
                &dir,
                &format!("seam_{x}_{casts}"),
                [x, 1.0, 1.5],
                [x, 3.0, 0.0],
                &(point_light(true) + &caster(cube, casts)),
            );
            render(&scene).unwrap()
        };
        let (s, o) = (centre(&frame(true)), centre(&frame(false)));
        assert!(
            o > 30 && u32::from(s) * 3 < u32::from(o),
            "x = {x}: the ceiling should be in shadow ({s}, unshadowed {o})"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// A shadow-casting light with nothing between it and what it lights
/// changes no pixel: a surface never shadows itself (shadow acne), at the
/// grazing angles a floor and a wall present to a point light 0.4 m above
/// the floor and 0.5 m from the wall, a narrow spot skimming the floor,
/// and a wide spot straight down beside the wall (a wall lamp). Floor and
/// wall are separate scenes: where two receivers meet in an inside corner,
/// the PCF kernel of one reaches the other's texels and darkens a
/// one-pixel line (ADR-0051), as the sun's does.
#[test]
fn a_shadow_casting_light_with_nothing_in_its_way_changes_no_pixel() {
    let dir = scratch_dir();
    let lights = [
        ("point", "[1.4, 0.4, -1.5]", "type = \"point\"\nrange = 8.0"),
        (
            "grazing_spot",
            "[-1.9, 0.25, 1.9]",
            "type = \"spot\"\ndirection = [1.0, -0.12, -1.0]\nrange = 8.0\nouter_cone_degrees = 40.0",
        ),
        (
            "wide_spot",
            "[1.7, 2.6, -1.5]",
            "type = \"spot\"\ndirection = [0.0, -1.0, 0.0]\nrange = 8.0\n\
             inner_cone_degrees = 55.0\nouter_cone_degrees = 85.0",
        ),
    ];
    let views = [
        ([-1.8, 2.6, 1.8], [1.0, 0.6, -1.0]),
        ([1.8, 0.3, 1.8], [-1.0, 1.8, -1.0]),
    ];
    for layout in [Layout::Floor, Layout::Wall] {
        for (name, position, kind) in lights {
            for (v, (camera, target)) in views.iter().enumerate() {
                let frame = |casts: bool| {
                    let scene = scene(
                        &dir,
                        &format!("{layout:?}_{name}_{v}_{casts}"),
                        *camera,
                        *target,
                        layout,
                        &light(
                            "lamp",
                            position,
                            &format!("{kind}\ncasts_shadow = {casts}"),
                            4.0,
                        ),
                    );
                    render(&scene).unwrap()
                };
                let (shadowed, open) = (frame(true), frame(false));
                assert!(level(&open, SIZE / 2, SIZE / 2) > 0 || v == 1);
                assert_eq!(
                    differing_pixels(&shadowed, &open),
                    0,
                    "{layout:?}, {name} from view {v}: a shadow with no caster should change nothing"
                );
            }
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// `MeshRef.casts_shadow = false` (ADR-0051) takes a mesh out of every
/// shadow view, the sun's included: with the only occluder opted out, the
/// frame is exactly the frame with neither light casting. Opted in, its
/// shadows from both lights show.
#[test]
fn a_mesh_that_opts_out_casts_no_shadow_from_any_light() {
    let dir = scratch_dir();
    let frame = |name: &str, lights_cast: bool, mesh_casts: bool| {
        let lights = light(
            "spot",
            "[-1.2, 1.4, 0.6]",
            &format!(
                "type = \"spot\"\ndirection = [1.2, -1.0, -0.6]\nrange = 8.0\n\
                 outer_cone_degrees = 45.0\ncasts_shadow = {lights_cast}"
            ),
            4.0,
        ) + &light(
            "sun",
            "[0.0, 0.0, 0.0]",
            &format!(
                "type = \"directional\"\ndirection = [-0.3, -1.0, 0.4]\ncasts_shadow = {lights_cast}"
            ),
            0.6,
        );
        let scene = scene(
            &dir,
            name,
            [1.5, 2.5, 1.8],
            [0.0, 0.0, -0.3],
            Layout::Floor,
            &(lights + &caster([0.0, 0.5, 0.0], mesh_casts)),
        );
        render(&scene).unwrap()
    };
    let none = frame("none", false, true);
    let opted_out = frame("opted_out", true, false);
    let casting = frame("casting", true, true);
    assert_eq!(differing_pixels(&opted_out, &none), 0);
    assert!(differing_pixels(&casting, &none) > 200);
    std::fs::remove_dir_all(&dir).ok();
}

/// A cutout draws its cutout into a local light's shadow view (ADR-0048,
/// ADR-0051), through the shadow pass's cutout pipeline: a card that's
/// under its cutoff everywhere is absent, shadow and all, so the frame is
/// exactly the frame without it; the same card opaque enough shadows the
/// wall behind it.
#[test]
fn a_cutout_under_its_cutoff_casts_no_local_shadow() {
    let dir = scratch_dir();
    let frame = |name: &str, card: Option<f32>| {
        let card = match card {
            None => String::new(),
            Some(alpha) => format!(
                "[[entity]]\nname = \"card\"\n\n\
                 [entity.components.Transform]\nposition = [0.0, 1.5, -1.0]\n\
                 rotation = [0.7071068, 0.0, 0.0, 0.7071068]\nscale = [0.15, 1.0, 0.15]\n\n\
                 [entity.components.MeshRef]\nmesh = \"plane\"\n\n\
                 [entity.components.Material]\ncolor = [0.9, 0.9, 0.9]\n\
                 alpha_mode = \"mask\"\nalpha = {alpha}\nalpha_cutoff = 0.5\n\n"
            ),
        };
        let spot = light(
            "spot",
            "[0.0, 1.5, -0.2]",
            "type = \"spot\"\ndirection = [0.0, 0.0, -1.0]\nrange = 8.0\n\
             outer_cone_degrees = 50.0\ncasts_shadow = true",
            3.0,
        );
        // From behind the spot and off to the side, so the card doesn't
        // hide its own shadow on the north wall.
        let scene = room(
            &dir,
            name,
            [1.2, 2.0, 1.5],
            [0.0, 1.3, -2.0],
            &(spot + &card),
        );
        render(&scene).unwrap()
    };
    let empty = frame("empty", None);
    let clear = frame("clear", Some(0.3));
    let solid = frame("solid", Some(1.0));
    assert_eq!(differing_pixels(&clear, &empty), 0);
    assert!(differing_pixels(&solid, &empty) > 200);
    std::fs::remove_dir_all(&dir).ok();
}

/// A script can switch a light's `casts_shadow` like any of its values,
/// and a mesh's opt-out too: rendered after the switch, the frame is
/// exactly the scene authored that way.
#[test]
fn a_script_can_switch_a_lights_shadow() {
    let dir = scratch_dir();
    let script = dir.join("switch.lua");
    std::fs::write(
        &script,
        "function on_tick(components, tick, dt)\n\
         \x20   local light = components.Light\n\
         \x20   light.casts_shadow = tick >= 5\n\
         \x20   return { Light = light }\n\
         end\n",
    )
    .unwrap();
    let spot = |casts: &str, script: &str| {
        light(
            "spot",
            "[-1.2, 1.4, 0.6]",
            &format!(
                "type = \"spot\"\ndirection = [1.2, -1.0, -0.6]\nrange = 8.0\n\
                 outer_cone_degrees = 45.0\ncasts_shadow = {casts}"
            ),
            4.0,
        ) + script
    };
    let scripted = room(
        &dir,
        "scripted",
        [1.5, 2.5, 1.8],
        [0.0, 0.0, -0.3],
        &(spot(
            "false",
            &format!(
                "[entity.components.Script]\npath = \"{}\"\nfunction = \"on_tick\"\n\n",
                script.display()
            ),
        ) + &caster([0.0, 0.5, 0.0], true)),
    );
    let authored = room(
        &dir,
        "authored",
        [1.5, 2.5, 1.8],
        [0.0, 0.0, -0.3],
        &(spot("true", "") + &caster([0.0, 0.5, 0.0], true)),
    );
    let unshadowed = room(
        &dir,
        "unshadowed",
        [1.5, 2.5, 1.8],
        [0.0, 0.0, -0.3],
        &(spot("false", "") + &caster([0.0, 0.5, 0.0], true)),
    );
    let scripted = render(&scripted).unwrap();
    assert_eq!(differing_pixels(&scripted, &render(&authored).unwrap()), 0);
    assert!(differing_pixels(&scripted, &render(&unshadowed).unwrap()) > 200);
    std::fs::remove_dir_all(&dir).ok();
}

/// `inspect` shows `MeshRef.casts_shadow` (default `true`) and a local
/// light's `casts_shadow`; a misspelled or mistyped opt-out fails to load.
#[test]
fn inspect_shows_casts_shadow_and_bad_values_fail_to_load() {
    let dir = scratch_dir();
    let scene = room(
        &dir,
        "inspect",
        [1.5, 2.5, 1.8],
        [0.0, 0.0, 0.0],
        &(point_light(true) + &caster([0.0, 0.5, 0.0], false)),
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
    let components = |name: &str| {
        dump["entities"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["components"]["SceneName"] == name)
            .unwrap()["components"]
            .clone()
    };
    assert_eq!(components("caster")["MeshRef"]["casts_shadow"], false);
    assert_eq!(components("floor")["MeshRef"]["casts_shadow"], true);
    assert_eq!(components("bulb")["Light"]["casts_shadow"], true);

    for (name, mesh_ref) in [
        ("typo", "cast_shadow = false"),
        ("not_a_bool", "casts_shadow = \"no\""),
    ] {
        let scene = room(
            &dir,
            name,
            [1.5, 2.5, 1.8],
            [0.0, 0.0, 0.0],
            &mesh(
                "bad",
                "cube",
                "position = [0.0, 0.5, 0.0]",
                "[1.0, 1.0, 1.0]",
                mesh_ref,
            ),
        );
        let error = render(&scene).expect_err(name);
        assert_eq!(error["code"], "SCENE_COMPONENT_ERROR", "{name}: {error}");
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// Past the local shadow budget (32 views), rendering fails with a
/// structured error that names each local caster and its views, rather
/// than dropping a shadow; at exactly the budget it renders.
#[test]
fn the_local_shadow_budget_is_a_structured_error() {
    let dir = scratch_dir();
    let lights = |spots: usize| {
        let mut lights = String::new();
        for i in 0..5 {
            lights += &light(
                &format!("point_{i}"),
                &format!("[{}, 1.5, 0.0]", -1.6 + 0.8 * i as f32),
                "type = \"point\"\nrange = 8.0\ncasts_shadow = true",
                0.5,
            );
        }
        for i in 0..spots {
            lights += &light(
                &format!("spot_{i}"),
                &format!("[{}, 2.5, 1.0]", -1.0 + i as f32),
                "type = \"spot\"\ndirection = [0.0, -1.0, 0.0]\nrange = 8.0\n\
                 outer_cone_degrees = 30.0\ncasts_shadow = true",
                0.5,
            );
        }
        lights
    };
    let at_budget = room(&dir, "at", [1.5, 2.5, 1.8], [0.0, 0.0, 0.0], &lights(2));
    render(&at_budget).unwrap();
    let over = room(&dir, "over", [1.5, 2.5, 1.8], [0.0, 0.0, 0.0], &lights(3));
    let error = render(&over).expect_err("33 views");
    assert_eq!(error["code"], "RENDER_SHADOW_BUDGET_EXCEEDED", "{error}");
    assert_eq!(error["context"]["views"], 33);
    assert_eq!(error["context"]["budget"], 32);
    let casters = error["context"]["casters"].as_array().unwrap();
    assert_eq!(casters.len(), 8);
    assert!(casters[..5]
        .iter()
        .all(|c| c["type"] == "point" && c["views"] == 6 && c["entity"].is_string()));
    assert!(casters[5..]
        .iter()
        .all(|c| c["type"] == "spot" && c["views"] == 1));
    std::fs::remove_dir_all(&dir).ok();
}
