//! Two-sided shadow casting for one-sided meshes (ADR-0053), through the
//! real scene text format → `engine render`/`inspect` path: a one-sided
//! wall seen from behind by the sun (near and in a far cascade), a spot or
//! a point light shadows the ground beyond it as the same wall turned to
//! face the light does; its lit side, and a closed mesh, render exactly as
//! without the flag (no acne from the back faces); a cutout keeps its
//! cutout; a double-sided material is unchanged by it; a script can switch
//! it; and bad values fail loudly.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;

const SIZE: u32 = 96;

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "engine-cli-two-sided-shadow-test-{}-{n}",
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

/// The wall's rotation facing +Z (toward the camera, away from a light at
/// −Z), or −Z (toward that light).
const FACING_CAMERA: &str = "[0.7071068, 0.0, 0.0, 0.7071068]";
const FACING_LIGHT: &str = "[-0.7071068, 0.0, 0.0, 0.7071068]";

/// A one-sided 4 m × 3 m wall (the built-in plane) standing at `z`, turned
/// by `rotation`, with `mesh_ref` lines added to its `MeshRef` and
/// `material` lines to its `Material`.
fn wall(z: f32, rotation: &str, mesh_ref: &str, material: &str) -> String {
    format!(
        "[[entity]]\nname = \"wall\"\n\n\
         [entity.components.Transform]\nposition = [0.0, 1.5, {z:?}]\n\
         rotation = {rotation}\nscale = [1.0, 1.0, 0.75]\n\n\
         [entity.components.MeshRef]\nmesh = \"plane\"\n{mesh_ref}\n\n\
         [entity.components.Material]\ncolor = [0.6, 0.6, 0.6]\n{material}\n\n"
    )
}

/// A light entity at `position`, `kind` being its `Light` but for color and
/// intensity.
fn light(name: &str, position: &str, kind: &str, intensity: f32) -> String {
    format!(
        "[[entity]]\nname = \"{name}\"\n\n\
         [entity.components.Transform]\nposition = {position}\n\n\
         [entity.components.Light]\n{kind}\ncolor = [1.0, 1.0, 1.0]\nintensity = {intensity}\n\n"
    )
}

/// The sun, travelling toward +Z and down at `elevation` degrees.
fn sun(elevation: f32) -> String {
    let e = elevation.to_radians();
    light(
        "sun",
        "[0.0, 0.0, 0.0]",
        &format!(
            "type = \"directional\"\ndirection = [0.15, {:?}, {:?}]\ncasts_shadow = true",
            -e.sin(),
            e.cos()
        ),
        2.0,
    )
}

/// A directional light of intensity zero, so a scene lit only by a local
/// light gets no fallback sun.
fn no_sun() -> String {
    light(
        "no_sun",
        "[0.0, 0.0, 0.0]",
        "type = \"directional\"\ndirection = [0.0, -1.0, 0.0]",
        0.0,
    )
}

/// A spot behind the wall (−Z), aimed over it at the ground beyond, offset
/// by `z` along with the wall.
fn spot(z: f32) -> String {
    light(
        "spot",
        &format!("[0.0, 3.2, {:?}]", z - 2.0),
        "type = \"spot\"\ndirection = [0.0, -0.45, 1.0]\nrange = 20.0\n\
         outer_cone_degrees = 50.0\ncasts_shadow = true",
        30.0,
    )
}

/// A point light behind the wall.
fn point(z: f32) -> String {
    light(
        "point",
        &format!("[0.0, 2.4, {:?}]", z - 1.2),
        "type = \"point\"\nrange = 20.0\ncasts_shadow = true",
        20.0,
    )
}

/// A scene: a 24 m ground, a dim environment, a camera at `camera` looking
/// at `target` with a `fov`-degree field of view, then `extra`.
fn scene(
    dir: &Path,
    name: &str,
    camera: [f32; 3],
    target: [f32; 3],
    fov: f32,
    extra: &str,
) -> PathBuf {
    let path = dir.join(format!("{name}.toml"));
    std::fs::write(
        &path,
        format!(
            "[environment]\nintensity = 0.02\n\n\
             [[entity]]\nname = \"camera\"\n\n\
             [entity.components.Transform]\nposition = {camera:?}\n\n\
             [entity.components.Camera]\ntarget = {target:?}\nfov_y_degrees = {fov:?}\n\n\
             [[entity]]\nname = \"ground\"\n\n\
             [entity.components.Transform]\nposition = [0.0, 0.0, {:?}]\nscale = [6.0, 1.0, 6.0]\n\n\
             [entity.components.MeshRef]\nmesh = \"plane\"\n\n\
             [entity.components.Material]\ncolor = [0.6, 0.6, 0.6]\n\n\
             {extra}",
            target[2]
        ),
    )
    .unwrap();
    path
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

/// The brightest channel of the frame's centre pixel.
fn centre(image: &image::RgbaImage) -> u8 {
    let p = image.get_pixel(SIZE / 2, SIZE / 2).0;
    p[0].max(p[1]).max(p[2])
}

fn differing_pixels(a: &image::RgbaImage, b: &image::RgbaImage) -> usize {
    a.pixels().zip(b.pixels()).filter(|(p, q)| p != q).count()
}

/// A one-sided wall whose back faces the light shadows the ground beyond
/// it with `two_sided_shadow`, from the sun (near the camera and ~40 m out,
/// in a far cascade), a spot and a point light: the centre of the frame,
/// on the ground behind the wall from the light, is as dark as with the
/// wall turned to face the light, and far darker than without the flag,
/// when the light shines through the wall's culled back.
#[test]
fn a_one_sided_wall_seen_from_behind_shadows_the_ground_beyond_it() {
    let dir = scratch_dir();
    // (name, light behind the wall at `z`, camera offset, field of view)
    type Case = (&'static str, fn(f32) -> String, f32, f32);
    let cases: [Case; 4] = [
        ("sun", |_| sun(35.0), 0.0, 50.0),
        ("sun_far", |_| sun(35.0), -40.0, 12.0),
        ("spot", |z| no_sun() + &spot(z), 0.0, 50.0),
        ("point", |z| no_sun() + &point(z), 0.0, 50.0),
    ];
    for (name, lights, z, fov) in cases {
        // The camera on the wall's front side, looking down at the ground
        // 1.6 m beyond it, in the wall's shadow from every light.
        let camera = [3.0, 4.0, 6.0];
        let target = [0.0, 0.0, z + 1.6];
        let frame = |variant: &str, rotation: &str, flag: bool| {
            let scene = scene(
                &dir,
                &format!("{name}_{variant}"),
                camera,
                target,
                fov,
                &(lights(z) + &wall(z, rotation, &format!("two_sided_shadow = {flag}"), "")),
            );
            render(&scene).unwrap()
        };
        let through = centre(&frame("through", FACING_CAMERA, false));
        let two_sided = centre(&frame("two_sided", FACING_CAMERA, true));
        let facing = centre(&frame("facing", FACING_LIGHT, false));
        assert!(
            through > 40 && u32::from(two_sided) * 3 < u32::from(through),
            "{name}: the wall should shadow the ground ({two_sided}, through its back {through})"
        );
        assert!(
            two_sided.abs_diff(facing) <= 2,
            "{name}: the shadow should match the wall facing the light ({two_sided} vs {facing})"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// No acne from the back faces: lit from the front, from grazing to
/// steep, by the sun or a spot, a one-sided wall and a closed cube render
/// byte-identically with and without `two_sided_shadow`. A lit surface's
/// own back faces are never nearer the light than its front faces.
#[test]
fn the_flag_changes_nothing_on_a_meshs_lit_side() {
    let dir = scratch_dir();
    let cube = |flag: bool| {
        format!(
            "[[entity]]\nname = \"cube\"\n\n\
             [entity.components.Transform]\nposition = [1.2, 0.2, 1.5]\nscale = [0.4, 0.4, 0.4]\n\n\
             [entity.components.MeshRef]\nmesh = \"cube\"\ntwo_sided_shadow = {flag}\n\n\
             [entity.components.Material]\ncolor = [0.8, 0.3, 0.2]\n\n"
        )
    };
    // Lights in front of the wall (+Z), which faces them.
    let front_sun = |elevation: f32| {
        let e = elevation.to_radians();
        light(
            "sun",
            "[0.0, 0.0, 0.0]",
            &format!(
                "type = \"directional\"\ndirection = [0.3, {:?}, {:?}]\ncasts_shadow = true",
                -e.sin(),
                -e.cos()
            ),
            2.0,
        )
    };
    let front_spot = no_sun()
        + &light(
            "spot",
            "[-1.5, 2.5, 4.0]",
            "type = \"spot\"\ndirection = [0.4, -0.3, -1.0]\nrange = 20.0\n\
             outer_cone_degrees = 50.0\ncasts_shadow = true",
            30.0,
        );
    let lights = [
        ("sun_5", front_sun(5.0)),
        ("sun_30", front_sun(30.0)),
        ("sun_70", front_sun(70.0)),
        ("spot", front_spot),
    ];
    for (name, lights) in &lights {
        let frame = |flag: bool| {
            let scene = scene(
                &dir,
                &format!("{name}_{flag}"),
                [2.5, 2.0, 6.0],
                [0.0, 1.2, 0.0],
                50.0,
                &(lights.clone()
                    + &wall(
                        0.0,
                        FACING_CAMERA,
                        &format!("two_sided_shadow = {flag}"),
                        "",
                    )
                    + &cube(flag)),
            );
            render(&scene).unwrap()
        };
        let (on, off) = (frame(true), frame(false));
        assert!(centre(&off) > 20, "{name}: the wall should be lit");
        assert_eq!(
            differing_pixels(&on, &off),
            0,
            "{name}: two-sided shadows should change nothing on a lit side"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// A double-sided material already casts from both sides (ADR-0049), so
/// the flag changes nothing for it; and a cutout keeps its cutout through
/// the two-sided pipeline: a card under its cutoff casts nothing from
/// behind, while the same card opaque enough does.
#[test]
fn double_sided_materials_and_cutouts_through_the_two_sided_pipeline() {
    let dir = scratch_dir();
    let frame = |name: &str, mesh_ref: &str, material: &str| {
        let scene = scene(
            &dir,
            name,
            [3.0, 4.0, 6.0],
            [0.0, 0.0, 1.6],
            50.0,
            &(sun(35.0) + &wall(0.0, FACING_CAMERA, mesh_ref, material)),
        );
        render(&scene).unwrap()
    };
    let double = frame("double", "", "double_sided = true");
    let double_flagged = frame(
        "double_flagged",
        "two_sided_shadow = true",
        "double_sided = true",
    );
    assert_eq!(differing_pixels(&double, &double_flagged), 0);

    let cutout =
        |alpha: f32| format!("alpha_mode = \"mask\"\nalpha = {alpha:?}\nalpha_cutoff = 0.5");
    let no_wall = render(&scene(
        &dir,
        "no_wall",
        [3.0, 4.0, 6.0],
        [0.0, 0.0, 1.6],
        50.0,
        &sun(35.0),
    ))
    .unwrap();
    let clear = frame("clear", "two_sided_shadow = true", &cutout(0.3));
    assert_eq!(differing_pixels(&clear, &no_wall), 0);
    let solid = frame("solid", "two_sided_shadow = true", &cutout(1.0));
    let solid_through = frame("solid_through", "", &cutout(1.0));
    assert!(
        u32::from(centre(&solid)) * 3 < u32::from(centre(&solid_through)),
        "an opaque cutout seen from behind should cast with the flag"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A script can switch `MeshRef.two_sided_shadow` like any of its values:
/// rendered after the switch, the frame is exactly the scene authored that
/// way.
#[test]
fn a_script_can_switch_two_sided_shadow() {
    let dir = scratch_dir();
    let script = dir.join("switch.lua");
    std::fs::write(
        &script,
        "function on_tick(components, tick, dt)\n\
         \x20   local mesh = components.MeshRef\n\
         \x20   mesh.two_sided_shadow = tick >= 5\n\
         \x20   return { MeshRef = mesh }\n\
         end\n",
    )
    .unwrap();
    let frame = |name: &str, flag: bool, scripted: bool| {
        let script = match scripted {
            true => format!(
                "[entity.components.Script]\npath = \"{}\"\nfunction = \"on_tick\"\n\n",
                script.display()
            ),
            false => String::new(),
        };
        let scene = scene(
            &dir,
            name,
            [3.0, 4.0, 6.0],
            [0.0, 0.0, 1.6],
            50.0,
            &(sun(35.0)
                + &wall(
                    0.0,
                    FACING_CAMERA,
                    &format!("two_sided_shadow = {flag}"),
                    "",
                )
                + &script),
        );
        render(&scene).unwrap()
    };
    let scripted = frame("scripted", false, true);
    assert_eq!(
        differing_pixels(&scripted, &frame("authored", true, false)),
        0
    );
    assert!(differing_pixels(&scripted, &frame("through", false, false)) > 200);
    std::fs::remove_dir_all(&dir).ok();
}

/// `inspect` shows `MeshRef.two_sided_shadow` (default `false`); a
/// misspelled or mistyped one fails to load.
#[test]
fn inspect_shows_two_sided_shadow_and_bad_values_fail_to_load() {
    let dir = scratch_dir();
    let path = scene(
        &dir,
        "inspect",
        [3.0, 4.0, 6.0],
        [0.0, 0.0, 1.6],
        50.0,
        &(sun(35.0) + &wall(0.0, FACING_CAMERA, "two_sided_shadow = true", "")),
    );
    let output = engine()
        .args([
            "inspect",
            "--scene",
            path.to_str().unwrap(),
            "--format",
            "json",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let dump: serde_json::Value = serde_json::from_slice(&output).unwrap();
    let mesh_ref = |name: &str| {
        dump["entities"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["components"]["SceneName"] == name)
            .unwrap()["components"]["MeshRef"]
            .clone()
    };
    assert_eq!(mesh_ref("wall")["two_sided_shadow"], true);
    assert_eq!(mesh_ref("ground")["two_sided_shadow"], false);

    for (name, mesh_ref) in [
        ("typo", "two_sided_shadows = true"),
        ("not_a_bool", "two_sided_shadow = \"both\""),
    ] {
        let path = scene(
            &dir,
            name,
            [3.0, 4.0, 6.0],
            [0.0, 0.0, 1.6],
            50.0,
            &wall(0.0, FACING_CAMERA, mesh_ref, ""),
        );
        let error = render(&path).expect_err(name);
        assert_eq!(error["code"], "SCENE_COMPONENT_ERROR", "{name}: {error}");
    }
    std::fs::remove_dir_all(&dir).ok();
}
