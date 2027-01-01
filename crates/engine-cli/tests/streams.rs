//! Streams, currents, ribbons and what water sounds like through the CLI
//! (ADR-0113, ADR-0114, ADR-0115): a crate rides a brook over its ledge, the
//! same every run; the strips things leave fade by the tick; sound dulls
//! under water; and what's wrong fails with stable codes.

#[path = "support/water.rs"]
mod support;

use serde_json::Value;
use support::*;

const STREAM: &str = "tests/fixtures/scenes/stream.toml";
const WATER: &str = "tests/fixtures/scenes/water.toml";

fn xyz(dump: &Value, name: &str) -> [f64; 3] {
    let p = of(dump, name, "Transform")["position"].clone();
    [0, 1, 2].map(|i| p[i].as_f64().unwrap())
}

#[test]
fn a_crate_rides_the_brook_over_the_ledge_and_into_the_pool() {
    let early = xyz(&dump(STREAM, 120), "crate");
    assert!(early[2] > -12.3 && early[1] > 2.5, "{early:?}");
    let late = xyz(&dump(STREAM, 900), "crate");
    assert!(
        late[2] > -4.5 && late[1] < 0.4 && late[1] > -0.6,
        "{late:?}"
    );
}

#[test]
fn a_run_and_its_frames_are_the_same_twice_and_move_by_the_tick() {
    assert_eq!(dump(STREAM, 90), dump(STREAM, 90));
    let frame = render(STREAM, 90, SMALL);
    assert!(frame == render(STREAM, 90, SMALL));
    assert!(frame != render(STREAM, 91, SMALL));
}

#[test]
fn the_fall_shows_white_and_what_it_runs_into_churns() {
    let whole = render(STREAM, 60, SMALL);
    let dry = render(
        &variant(STREAM, "depth = 0.38", "depth = 0.38\nvisible = false"),
        60,
        SMALL,
    );
    let fall = [0.54, 0.36, 0.11, 0.17];
    assert!(
        apart(&whole, &dry, fall) > 12.0,
        "{}",
        apart(&whole, &dry, fall)
    );
    let clear = render(
        &variant(STREAM, "depth = 0.38", "depth = 0.38\nfoam = 0.0"),
        60,
        SMALL,
    );
    assert!(
        apart(&whole, &clear, fall) > 4.0,
        "{}",
        apart(&whole, &clear, fall)
    );
}

#[test]
fn a_ribbon_is_laid_ages_and_shows() {
    let trail = |ticks| of(&dump(STREAM, ticks), "flare", "RibbonTrail");
    let [short, long, later] = [10, 72, 300].map(trail);
    let points = |t: &Value| t["points"].as_u64().unwrap();
    assert!(points(&short) < points(&long), "{short} {long}");
    // It holds its lifetime's worth, whatever the run's length.
    assert!(
        points(&later).abs_diff(points(&long)) <= 2,
        "{long} {later}"
    );
    assert_ne!(long["digest"], later["digest"]);

    let with = render(STREAM, 72, SMALL);
    let without = render(
        &variant(STREAM, "lifetime = 1.2", "lifetime = 0.02"),
        72,
        SMALL,
    );
    assert!(
        apart(&with, &without, ALL) > 0.05,
        "{}",
        apart(&with, &without, ALL)
    );
    // One switched off lays nothing more, and what it laid goes.
    let off = variant(STREAM, "lifetime = 1.2", "emitting = false, lifetime = 1.2");
    assert_eq!(of(&dump(&off, 72), "flare", "RibbonTrail")["points"], 0);
}

#[test]
fn a_current_takes_what_floats_along_and_lua_reads_it() {
    let still = xyz(&dump(WATER, 300), "log");
    let flowing = variant(
        WATER,
        "fluid = \"lake\", size",
        "current = [0.5, 0.0], fluid = \"lake\", size",
    );
    let moved = dump(&flowing, 300);
    assert!(xyz(&moved, "log")[0] > still[0] + 0.8, "{still:?} {moved}");
    let lake = of(&moved, "lake", "FluidVolume");
    assert_eq!(lake["current"], serde_json::json!([0.5, 0.0]));
    // Still water says nothing of it.
    assert!(of(&dump(WATER, 1), "lake", "FluidVolume")
        .get("current")
        .is_none());

    let script = scratch("flow.lua");
    std::fs::write(
        &script,
        "function on_tick(c, tick, dt, id)\n\
         local w = engine.water_at(0.0, -10.0)\n\
         return {Transform = {position = {w.flow[1], w.height, w.flow[3]}}}\n\
         end",
    )
    .unwrap();
    let probe = format!(
        "[[entity]]\nname = \"probe\"\ncomponents.Transform = {{}}\n\
         components.Script = {{ path = {script:?}, function = \"on_tick\" }}\n\n[[system]]\nname = \"fluids\""
    );
    let scene = variant(STREAM, "[[system]]\nname = \"fluids\"", &probe);
    let [x, height, z] = xyz(&dump(&scene, 3), "probe");
    assert!(x.abs() < 0.2 && z > 0.8, "down the brook: {x} {z}");
    assert!((height - 2.78).abs() < 0.1, "{height}");
}

/// The scene with the camera `deep` under its water (or over it), and a
/// looping source to hear.
fn heard(camera_y: f64) -> String {
    let text = std::fs::read_to_string(STREAM).unwrap();
    let text = text.replace(
        "position = [6.5, 4.2, 9.5]",
        &format!("position = [0.0, {camera_y}, 4.0]"),
    ) + "[[system]]\nname = \"audio\"\n";
    let path = scratch("heard.toml");
    std::fs::write(&path, text).unwrap();
    path.to_str().unwrap().to_string()
}

#[test]
fn under_water_everything_is_muffled_and_over_it_the_dump_says_nothing() {
    let over = dump(&heard(2.0), 60);
    assert!(over["audio"].get("muffled").is_none(), "{}", over["audio"]);
    let under = dump(&heard(-0.8), 60);
    let muffled = under["audio"]["muffled"].as_f64().unwrap();
    assert!(muffled > 0.99, "{muffled}");
    // It comes on over a moment, not at a stroke.
    let soon = dump(&heard(-0.8), 2)["audio"]["muffled"].as_f64().unwrap();
    assert!(soon > 0.0 && soon < 0.6, "{soon}");
}

#[test]
fn what_falls_in_is_heard_when_it_does() {
    let scene = variant(
        STREAM,
        "[entity.components.FluidVolume]",
        "[entity.components.WaterSounds]\nsplash = [\"8177c945026317eac5e844ce58204a1e81037b48f8d709a5f3c4ab94cd01b917\"]\n\n[entity.components.FluidVolume]",
    );
    let text = std::fs::read_to_string(&scene).unwrap();
    std::fs::write(&scene, text + "[[system]]\nname = \"audio\"\n").unwrap();
    let out = scratch("splash.wav");
    let to = out.to_str().unwrap();
    command(&["mix", &scene, "--to", to, "--ticks", "900"])
        .assert()
        .success();
    // 16-bit stereo after the header: how loud each half second is.
    let wav = std::fs::read(&out).unwrap();
    let loud: Vec<i32> = wav[44..]
        .chunks(44_100 * 2)
        .map(|part| {
            let samples = part.as_chunks::<2>().0.iter();
            samples
                .map(|s| i32::from(i16::from_le_bytes(*s)).abs())
                .max()
                .unwrap_or(0)
        })
        .collect();
    let first = loud.iter().position(|l| *l > 200).expect("a splash");
    assert!(first > 4, "the crate has a brook to ride first: {loud:?}");
}

#[test]
fn what_is_wrong_says_so() {
    let stream = |from: &str, to: &str| {
        let scene = variant(STREAM, from, to);
        error(&["inspect", "--scene", &scene, "--ticks", "2"])
    };
    for (from, to, says) in [
        ("depth = 0.38", "depth = -1.0", "depth"),
        ("depth = 0.38", "foam = 2.0", "foam"),
        ("depth = 0.38", "wet = 1.0", "wet"),
        ("[0.0, -0.1, -4.9, 3.0]", "[0.0, -0.1, -4.9, 0.0]", "width"),
        ("lifetime = 1.2", "lifetime = 0.0", "lifetime"),
        ("lifetime = 1.2", "opacity_start = 3.0", "opacity_start"),
        ("blend = \"additive\"", "blend = \"multiply\"", "multiply"),
        (
            "size = [14.0, 2.0, 12.0]",
            "size = [14.0, 2.0, 12.0]\ncurrent = [99.0, 0.0]",
            "current",
        ),
    ] {
        let e = stream(from, to);
        assert_eq!(e["code"], "SCENE_COMPONENT_ERROR", "{to}: {e}");
        assert!(e["message"].as_str().unwrap().contains(says), "{to}: {e}");
    }
    let e = stream("depth = 0.38", "fluid = \"lava\"");
    assert_eq!(e["code"], "SCENE_UNKNOWN_FLUID", "{e}");
    assert_eq!(e["context"]["entity"], "brook");
    let e = stream(
        "depth = 0.38",
        "depth = 0.38\n[entity.components.WaterSounds]\nvolume = 9.0",
    );
    assert_eq!(e["code"], "SCENE_COMPONENT_ERROR", "{e}");
    let e = stream(
        "name = \"brook\"\ncomponents.Transform = {}",
        "name = \"brook\"",
    );
    assert_eq!(e["code"], "SCENE_MISSING_COMPONENT", "{e}");
    let e = stream(
        "components.Transform = { position = [0.0, 0.1, -10.0], scale = [16.0, 4.6, 8.0] }",
        "components.Transform = { position = [0.0, 0.1, -10.0], scale = [16.0, 4.6, 8.0] }\ncomponents.WaterSounds = { plop = [\"a\"] }",
    );
    assert_eq!(e["code"], "SCENE_MISSING_COMPONENT", "{e}");
    let e = stream("[environment]", "[audio]\nmuffled = 2.0\n\n[environment]");
    assert_eq!(e["code"], "SCENE_PARSE_ERROR", "{e}");
}
