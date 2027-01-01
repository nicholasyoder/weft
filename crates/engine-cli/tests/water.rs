//! Water through the CLI (ADR-0111, ADR-0112): what floats and sinks, the
//! ripples someone wading makes, the same every run; its reflections, foam,
//! wet shore and the view from under it; Lua's queries; drops that end in
//! it; and what's wrong failing with stable codes.

#[path = "support/water.rs"]
mod support;

use serde_json::Value;
use support::*;

const WATER: &str = "tests/fixtures/scenes/water.toml";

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

/// What moves by itself (ADR-0116, ADR-0117) is checked as the scene loads.
#[test]
fn live_water_and_boxes_of_liquid_are_checked_at_load() {
    let volume = "components.FluidVolume = { fluid = \"lake\"";
    let live = |fields: &str| {
        let text = format!("components.LiveWater = {{ {fields} }}\n{volume}");
        error(&["run", &variant(WATER, volume, &text), "--ticks", "1"])
    };
    let spring = |fields: &str| live(&format!("springs = [{{ at = [0.0, 0.0], {fields} }}]"));
    for (found, says) in [
        (live("cell = 0.1"), "`cell`"),
        (live("levels = 5"), "`levels`"),
        (live("roughness = -1.0"), "`roughness`"),
        (live("stirring = 9.0"), "`stirring`"),
        (live("solids = [\"\"]"), "`solids`"),
        (live("falls = \"ice\""), "ice"),
        (live("depth = 1.0"), "depth"),
        (spring("radius = 0.0, flow = 1.0"), "`radius`"),
        (spring("radius = 1.0, flow = -1.0"), "`flow`"),
    ] {
        assert_eq!(found["code"], "SCENE_COMPONENT_ERROR", "{found}");
        assert_eq!(found["context"]["entity"], "lake", "{found}");
        assert!(found["message"].as_str().unwrap().contains(says), "{found}");
    }

    let system = "[[system]]\nname = \"physics\"";
    let entity = |components: &str| {
        let text = format!("[[entity]]\nname = \"it\"\n{components}\n{system}");
        error(&["run", &variant(WATER, system, &text), "--ticks", "1"])
    };
    let boxed = |from: &str, to: &str| {
        let good = "fluid = \"blood\", size = [0.4, 0.3, 0.3], cell = 0.01, pour = { at = [0.1, 0.2, 0.1], radius = 0.02, velocity = [0.0, -1.0, 0.0], until = 1.0 }";
        assert!(good.contains(from), "{from}");
        entity(&format!(
            "components.Transform = {{}}\ncomponents.LiquidBox = {{ {} }}",
            good.replace(from, to)
        ))
    };
    for (from, to, says) in [
        ("cell = 0.01", "cell = 0.0", "`cell`"),
        ("size = [0.4", "size = [4.0", "`size`"),
        ("cell = 0.01", "cell = 0.01, stiff = 1.0", "`stiff`"),
        ("cell = 0.01", "cell = 0.01, particles = 0", "`particles`"),
        ("at = [0.1", "at = [0.7", "`pour.at`"),
        ("radius = 0.02", "radius = -1.0", "`pour.radius`"),
        ("-1.0, 0.0]", "0.0, 0.0]", "`pour.velocity`"),
        ("until = 1.0", "until = -1.0", "`pour.until`"),
        (
            "cell = 0.01",
            "cell = 0.01, blocks = [{ low = [0.2, 0.0, 0.0], high = [0.1, 0.1, 0.1] }]",
            "a block",
        ),
    ] {
        let found = boxed(from, to);
        assert_eq!(found["code"], "SCENE_COMPONENT_ERROR", "{found}");
        assert!(found["message"].as_str().unwrap().contains(says), "{found}");
    }
    let gravy = boxed("blood", "gravy");
    assert_eq!(gravy["code"], "SCENE_UNKNOWN_FLUID", "{gravy}");
    assert_eq!(gravy["context"]["entity"], "it");

    let bare = entity("components.Transform = {}\ncomponents.LiveWater = {}");
    assert_eq!(bare["code"], "SCENE_MISSING_COMPONENT", "{bare}");
    let scattered = entity(
        "components.Transform = {}\ncomponents.MeshRef = { mesh = \"cube\" }\ncomponents.Material = { color = [1.0, 1.0, 1.0] }\ncomponents.FluidVolume = { size = [4.0, 1.0, 4.0] }\ncomponents.LiveWater = {}\ncomponents.Scatter = { placements = [[0.0, 0.0, 0.0]] }",
    );
    assert_eq!(scattered["code"], "SCENE_COMPONENT_CONFLICT", "{scattered}");

    // With no terrain to run over, it's the render that can't be.
    let out = scratch("out.png");
    let wet = variant(
        WATER,
        volume,
        &format!("components.LiveWater = {{}}\n{volume}"),
    );
    let found = error(&[
        "render",
        &wet,
        "--ticks",
        "1",
        "--to",
        out.to_str().unwrap(),
    ]);
    assert_eq!(found["code"], "RENDER_INVALID_LIVE_WATER", "{found}");
    assert_eq!(found["context"]["entity"], "lake", "{found}");
}
