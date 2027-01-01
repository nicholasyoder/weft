//! Water through the CLI (ADR-0111, ADR-0112): what floats and sinks, the
//! ripples someone wading makes, the same every run; its reflections, foam,
//! wet shore and the view from under it; Lua's queries; drops that end in
//! it; and what's wrong failing with stable codes.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;
use serde_json::Value;

const ASSETS_DIR: &str = "tests/fixtures/assets";
const WATER: &str = "tests/fixtures/scenes/water.toml";

fn scratch(name: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("engine-cli-water-test-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

/// `scene` with `from` replaced by `to`, in a scratch file.
fn variant(scene: &str, from: &str, to: &str) -> String {
    let text = std::fs::read_to_string(scene).unwrap();
    assert!(text.contains(from), "{from}");
    let path = scratch("scene.toml");
    std::fs::write(&path, text.replace(from, to)).unwrap();
    path.to_str().unwrap().to_string()
}

fn command(args: &[&str]) -> Command {
    let mut cmd = Command::cargo_bin("engine").unwrap();
    cmd.env_remove("DISPLAY")
        .args(args)
        .args(["--assets-dir", ASSETS_DIR, "--format", "json"]);
    cmd
}

fn error(args: &[&str]) -> Value {
    let stderr = command(args).assert().failure().get_output().stderr.clone();
    let stderr = String::from_utf8_lossy(&stderr);
    let line = stderr.lines().find(|l| l.starts_with('{'));
    let line = line.unwrap_or_else(|| panic!("no JSON error: {stderr}"));
    serde_json::from_str::<Value>(line).unwrap()["error"].clone()
}

fn dump(scene: &str, ticks: u32) -> Value {
    let args = ["inspect", "--scene", scene, "--ticks", &ticks.to_string()];
    let out = command(&args)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    serde_json::from_slice(&out).unwrap()
}

fn render(scene: &str, ticks: u32, size: [u32; 2]) -> image::RgbaImage {
    let out = scratch("out.png");
    command(&[
        "render",
        scene,
        "--to",
        out.to_str().unwrap(),
        "--ticks",
        &ticks.to_string(),
        "--width",
        &size[0].to_string(),
        "--height",
        &size[1].to_string(),
        "--no-gpu-times",
    ])
    .assert()
    .success();
    image::open(&out).unwrap().into_rgba8()
}

/// Every entity's `component`, with its name if it has one.
fn all<'a>(dump: &'a Value, component: &str) -> Vec<(Option<&'a str>, &'a Value)> {
    let entities = dump["entities"].as_array().unwrap();
    let with = entities.iter().filter_map(|e| {
        let c = &e["components"];
        Some((c["SceneName"].as_str(), c.get(component)?))
    });
    with.collect()
}

/// `name`'s `component`.
fn of(dump: &Value, name: &str, component: &str) -> Value {
    let found = all(dump, component);
    let (_, value) = found.iter().find(|(n, _)| *n == Some(name)).unwrap();
    (*value).clone()
}

fn height(dump: &Value, name: &str) -> f64 {
    of(dump, name, "Transform")["position"][1].as_f64().unwrap()
}

/// How far apart two frames are, on average, over `area` (x, y, w, h as
/// shares of them).
fn apart(a: &image::RgbaImage, b: &image::RgbaImage, area: [f32; 4]) -> f32 {
    let (w, h) = (a.width() as f32, a.height() as f32);
    let mut sum = 0.0;
    let mut n = 0.0;
    for y in (area[1] * h) as u32..((area[1] + area[3]) * h) as u32 {
        for x in (area[0] * w) as u32..((area[0] + area[2]) * w) as u32 {
            for c in 0..3 {
                sum += f32::from(a.get_pixel(x, y)[c].abs_diff(b.get_pixel(x, y)[c]));
                n += 1.0;
            }
        }
    }
    sum / n
}

const ALL: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
const SMALL: [u32; 2] = [192, 108];

#[test]
fn crates_float_a_rock_sinks_and_a_wader_rings_the_water() {
    let dump = dump(WATER, 240);
    for name in ["red_crate", "log"] {
        assert!(height(&dump, name).abs() < 0.4, "{name} {dump}");
    }
    assert!(height(&dump, "rock") < -0.9);
    let ripples = of(&dump, "lake", "WaterRipples");
    assert!(ripples["highest"].as_f64().unwrap() > 0.005, "{ripples}");
    assert!(ripples["disturbers"].as_u64().unwrap() >= 3, "{ripples}");
    // A digest stands for the whole grid, so the dump stays small.
    assert_eq!(ripples["digest"].as_str().unwrap().len(), 16);
}

#[test]
fn ripples_and_frames_are_the_same_every_run() {
    let twice = || {
        let dump = dump(WATER, 90);
        (dump, render(WATER, 90, SMALL))
    };
    let (a, b) = (twice(), twice());
    assert_eq!(a.0, b.0);
    assert!(a.1 == b.1, "two renders of tick 90 differ");
    // And another tick is another frame.
    assert!(apart(&a.1, &render(WATER, 100, SMALL), ALL) > 0.2);
    command(&["test", "--scene", WATER, "--ticks", "90"])
        .assert()
        .success();
}

#[test]
fn reflections_foam_and_the_wet_shore_each_show_and_can_be_off() {
    let volume = "waves = { height = 0.12";
    let with = |more: &str| variant(WATER, volume, &format!("{more}, {volume}"));
    let whole = render(WATER, 60, SMALL);
    for (off, least) in [
        ("reflections = 0.0", 0.1),
        ("shore_foam = 0.0, crest_foam = 0.0", 0.05),
        ("wet_shore = 0.0", 0.05),
        ("caustics = 0.0", 0.1),
        ("visible = false", 2.0),
    ] {
        let without = render(&with(off), 60, SMALL);
        let far = apart(&whole, &without, ALL);
        assert!(far > least, "{off}: {far}");
    }
    // With nothing found on screen it mirrors the sky, not black.
    let sky = render(&with("reflections = 0.0"), 60, SMALL);
    let (x, y) = (SMALL[0] * 3 / 4, SMALL[1] * 2 / 5);
    let mean: u32 = sky.get_pixel(x, y).0[..3]
        .iter()
        .map(|c| u32::from(*c))
        .sum();
    assert!(mean > 90, "{:?}", sky.get_pixel(x, y));
}

#[test]
fn going_under_tints_the_view_and_the_waterline_splits_it() {
    let at = |y: f32| {
        let scene = variant(
            WATER,
            "position = [-7.0, 1.7, 5.0] }\ncomponents.Camera = { target = [1.5, -0.4, -1.5]",
            &format!(
                "position = [9.0, {y}, 5.0] }}\ncomponents.Camera = {{ target = [12.0, {y}, -4.0]"
            ),
        );
        let still = std::fs::read_to_string(&scene)
            .unwrap()
            .replace("height = 0.12", "height = 0.0");
        std::fs::write(&scene, still).unwrap();
        let frame = render(&scene, 30, SMALL);
        // How blue-green over red the upper and lower parts are.
        let tint = |y: u32| {
            let p = frame.get_pixel(SMALL[0] / 2, y).0.map(f32::from);
            (p[1] + p[2]) / (2.0 * p[0].max(1.0))
        };
        (tint(SMALL[1] / 8), tint(SMALL[1] * 7 / 8))
    };
    let (over, _) = at(1.0);
    let (up, down) = at(-1.0);
    assert!(up > 1.5 * over, "{up} {over}");
    assert!(down > 1.5 * over, "{down} {over}");
    // With the lens half in, only the lower part is under.
    let (top, bottom) = at(0.0);
    assert!((top - over).abs() < 0.25, "{top} {over}");
    assert!(bottom > 1.5 * over, "{bottom} {over}");
}

#[test]
fn a_script_reads_the_water_and_pushes_things() {
    let lua = scratch("water.lua");
    std::fs::write(
        &lua,
        r#"
function on_tick(components, tick, dt, self_id)
  local here = engine.water_at(1.0, 0.0)
  assert(here.fluid == "lake" and here.bottom < here.height, "water_at")
  assert(engine.water_height(1.0, 0.0) == here.height, "water_height")
  assert(here.normal[2] > 0.9 and math.abs(here.rise) < 2.0, "its shape")
  assert(engine.water_at(500.0, 0.0) == nil, "no water there")
  assert(engine.water_height(500.0, 0.0) == nil, "nor a height")
  engine.apply_force(nil, {0.0, 30.0 * 0.343, 0.0}, {1.0, 0.0, 0.3})
  return { Camera = { exposure = here.height } }
end
"#,
    )
    .unwrap();
    let scene = variant(
        WATER,
        "components.Buoyancy = { density = 400.0 }",
        &format!(
            "components.Buoyancy = {{ density = 400.0 }}\ncomponents.Camera = {{ target = [9.0, 9.0, 9.0] }}\ncomponents.Script = {{ path = {:?}, function = \"on_tick\" }}",
            lua.to_str().unwrap()
        ),
    );
    let dump = dump(&scene, 60);
    // Pushed up harder than it weighs, it's off the water.
    assert!(
        height(&dump, "red_crate") > 2.0,
        "{}",
        height(&dump, "red_crate")
    );
    // The height it read is the waves', a few centimetres either way.
    let read = of(&dump, "red_crate", "Camera")["exposure"]
        .as_f64()
        .unwrap();
    assert!(read != 0.0 && read.abs() < 0.3, "{read}");
}

#[test]
fn what_is_wrong_says_so() {
    let code = |from: &str, to: &str| {
        let error = error(&["run", &variant(WATER, from, to), "--ticks", "3"]);
        assert!(
            error["context"]["entity"].is_string(),
            "no entity in {error}"
        );
        error["code"].as_str().unwrap().to_string()
    };
    let fluid = "FluidVolume = { fluid = \"lake\"";
    let size = "size = [40.0, 4.0, 40.0]";
    let crate_ = "Buoyancy = { density = 400.0 }";
    for (from, to, expected) in [
        (
            fluid,
            "FluidVolume = { fluid = \"gravy\"",
            "SCENE_UNKNOWN_FLUID",
        ),
        (size, "size = [40.0, 0.0, 40.0]", "SCENE_COMPONENT_ERROR"),
        (
            size,
            "size = [40.0, 4.0, 40.0], depth = 2",
            "SCENE_COMPONENT_ERROR",
        ),
        ("height = 0.12", "height = -1.0", "SCENE_COMPONENT_ERROR"),
        ("height = 0.12", "height = 3.0", "SCENE_COMPONENT_ERROR"),
        (
            size,
            "size = [40.0, 4.0, 40.0], ripples = { cells = 7 }",
            "SCENE_COMPONENT_ERROR",
        ),
        (
            size,
            "size = [40.0, 4.0, 40.0], ripples = { follow = \"nobody\" }",
            "FLUID_UNKNOWN_FOLLOW",
        ),
        (
            crate_,
            "Buoyancy = { density = 0.0 }",
            "SCENE_COMPONENT_ERROR",
        ),
    ] {
        assert_eq!(code(from, to), expected, "{to}");
    }
    // A body that can't move can't float.
    let fixed = variant(
        WATER,
        "components.RigidBody = { body_type = \"dynamic\" }",
        "components.RigidBody = { body_type = \"fixed\" }",
    );
    let found = error(&["run", &fixed, "--ticks", "3"]);
    assert_eq!(found["code"], "PHYSICS_INVALID_BUOYANCY", "{found}");
    let bare = variant(
        WATER,
        "[[system]]\nname = \"physics\"",
        "[[entity]]\nname = \"bare\"\ncomponents.Transform = {}\ncomponents.Buoyancy = {}\n[[system]]\nname = \"physics\"",
    );
    let found = error(&["run", &bare, "--ticks", "3"]);
    assert_eq!(found["code"], "SCENE_MISSING_COMPONENT", "{found}");
}

#[test]
fn drops_that_fall_in_are_gone_and_mark_nothing() {
    let over = |x: f32| {
        let scene = variant(
            WATER,
            "[[system]]\nname = \"physics\"",
            &format!("[[entity]]\nname = \"drip\"\ncomponents.Transform = {{ position = [{x}, 1.0, 9.0] }}\ncomponents.DropletBurst = {{ fluid = \"water\", count = 60, speed = 1.0, spread_degrees = 40.0 }}\n[[system]]\nname = \"physics\""),
        );
        of(&dump(&scene, 120), "drip", "DropletBurst")["thrown"].clone()
    };
    let water = over(6.0);
    assert_eq!(
        (&water["marks"], &water["gone"]),
        (&0.into(), &60.into()),
        "{water}"
    );
    let shore = over(-11.0);
    assert!(shore["marks"].as_u64().unwrap() > 40, "{shore}");
}

/// How far someone holding W for two seconds gets along a level floor, in
/// water `deep` metres deep.
fn walks(controller: &str, deep: Option<f32>) -> f64 {
    let water = deep.map_or(String::new(), |deep| {
        format!(
            "[[entity]]\nname = \"pool\"\ncomponents.Transform = {{ position = [0.0, {deep}, 0.0] }}\n\
             components.FluidVolume = {{ fluid = \"water\", size = [60.0, {deep}, 60.0], waves = {{ height = 0.0 }} }}\n"
        )
    });
    let camera = format!("{controller}Camera");
    let scene = scratch("walk.toml");
    std::fs::write(
        &scene,
        format!(
            "{water}
[[entity]]
name = \"floor\"
components.Transform = {{ position = [0.0, -0.5, 0.0] }}
components.RigidBody = {{ body_type = \"fixed\" }}
components.Collider = {{ shape = {{ kind = \"box\", half_extents = [30.0, 0.5, 30.0] }} }}
[[entity]]
name = \"player\"
components.Transform = {{ position = [0.0, 0.92, 0.0] }}
components.RigidBody = {{ body_type = \"kinematic_position_based\" }}
components.Collider = {{ shape = {{ kind = \"capsule\", half_height = 0.6, radius = 0.3 }} }}
components.{controller} = {{}}
[[entity]]
name = \"camera\"
components.Transform = {{}}
components.Camera = {{ target = [0.0, 0.0, -1.0] }}
components.{camera} = {{}}
[[system]]
name = \"{system}\"
[[system]]
name = \"physics\"
",
            system = if controller == "FirstPerson" {
                "first_person"
            } else {
                "third_person"
            },
        ),
    )
    .unwrap();
    let recording = scene.with_file_name("walk.recording.toml");
    std::fs::write(
        &recording,
        "version = 1\nscene = \"walk.toml\"\nseed = 1\nticks = 120\n[[inputs]]\nat = 0\nfor = 120\nhold = [\"W\"]\n",
    )
    .unwrap();
    let out = command(&["inspect", "--recording", recording.to_str().unwrap()])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let dump: Value = serde_json::from_slice(&out).unwrap();
    let at = &of(&dump, "player", "Transform")["position"];
    assert!((at[1].as_f64().unwrap() - 0.9).abs() < 0.05, "{at}");
    -at[2].as_f64().unwrap()
}

#[test]
fn both_controllers_wade_slower_the_deeper_it_is() {
    for controller in ["FirstPerson", "ThirdPerson"] {
        let dry = walks(controller, None);
        let knee = walks(controller, Some(0.4));
        let chest = walks(controller, Some(1.3));
        assert!(dry > 2.0, "{controller} {dry}");
        assert!(
            knee < 0.97 * dry && knee > 0.6 * dry,
            "{controller} {knee} {dry}"
        );
        assert!(
            chest < 0.7 * dry && chest > 0.2 * dry,
            "{controller} {chest} {dry}"
        );
    }
}
