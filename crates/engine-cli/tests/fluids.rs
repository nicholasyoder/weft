//! Fluids through the CLI (ADR-0109, ADR-0110): a burst is traced once,
//! its drops in the air and then marks where they landed, the same every
//! run and however many ticks are asked for; the marks dry; `[fluid]`
//! tables set profiles; Lua throws bursts and lays decals; and what's
//! wrong fails with stable codes.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;
use serde_json::Value;

const ASSETS_DIR: &str = "tests/fixtures/assets";
const SPATTER: &str = "tests/fixtures/scenes/spatter.toml";
const SPLASH: &str = "tests/fixtures/scenes/splash.toml";

fn scratch(name: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("engine-cli-fluids-test-{}-{n}", std::process::id()));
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

fn thrown(scene: &str, ticks: u32, name: &str) -> Value {
    let dump = dump(scene, ticks);
    let found = all(&dump, "DropletBurst");
    let (_, burst) = found.iter().find(|(n, _)| *n == Some(name)).unwrap();
    burst["thrown"].clone()
}

#[test]
fn a_burst_flies_then_lands_as_marks_the_same_every_run() {
    // The delay of 0.1 s is 6 ticks.
    assert!(thrown(SPATTER, 5, "blood").is_null());
    let flying = thrown(SPATTER, 14, "blood");
    assert_eq!(flying["tick"], 6);
    assert!(flying["airborne"].as_u64().unwrap() > 150, "{flying}");
    let landed = thrown(SPATTER, 60, "blood");
    assert!(landed["marks"].as_u64().unwrap() > 150, "{landed}");
    assert_eq!(landed["airborne"], 0, "{landed}");
    // Followed once, at the throw: nothing about it changes after.
    assert_eq!(flying["digest"], landed["digest"]);
    for ticks in [14, 60] {
        let args = ["test", "--scene", SPATTER, "--ticks", &ticks.to_string()];
        command(&args).assert().success();
    }
    // Another sim seed throws other drops, where the burst has none of
    // its own.
    let unseeded = variant(SPATTER, ", seed = 5 }", " }");
    let digest = |seed: &str| {
        let args = [
            "inspect", "--scene", &unseeded, "--ticks", "20", "--seed", seed,
        ];
        let out = command(&args)
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        let dump: Value = serde_json::from_slice(&out).unwrap();
        all(&dump, "DropletBurst")[0].1["thrown"]["digest"].clone()
    };
    assert_eq!(digest("1"), digest("1"));
    assert_ne!(digest("1"), digest("2"));
}

/// How much redder than `bare` the image's left half is, and how much its
/// right half differs, a pixel on average.
fn halves(image: &image::RgbaImage, bare: &image::RgbaImage) -> [f64; 2] {
    let mut sums = [0.0; 2];
    for (x, y, p) in image.enumerate_pixels() {
        let b = bare.get_pixel(x, y);
        let apart = |i: usize| f64::from(p.0[i].abs_diff(b.0[i]));
        sums[usize::from(x >= image.width() / 2)] += apart(0) + apart(1) + apart(2);
    }
    sums.map(|s| s / f64::from(image.width() * image.height() / 2))
}

#[test]
fn blood_dries_to_a_stain_and_water_clear_by_the_tick() {
    let size = [320, 180];
    let images = [1, 14, 60, 60, 61, 1500].map(|t| render(SPATTER, t, size));
    let [bare, flying, wet, again, next, dry] = &images;
    assert!(wet == again, "the same tick drew other pixels");
    // A tick of drying is under a step of most pixels; the two frames are
    // all but one.
    assert!(halves(wet, next).iter().all(|d| *d < 0.1));
    for (what, image) in [("in the air", flying), ("wet", wet)] {
        let [blood, water] = halves(image, bare);
        assert!(blood > 1.0 && water > 0.5, "{what}: {blood} {water}");
    }
    let [blood, water] = halves(dry, bare);
    assert!(blood > 1.0, "no stain: {blood}");
    assert_eq!(water, 0.0, "the water still shows");
}

#[test]
fn a_scenes_own_fluids_are_in_its_dump_and_used() {
    let plain = dump("tests/fixtures/scenes/wind.toml", 1);
    assert!(plain.get("fluids").is_none(), "nothing to say");
    let own = variant(
        SPATTER,
        "[fluid.water]\n",
        "[fluid.paint]\nlike = \"blood\"\ncolor = [0.0, 0.5, 0.1]\n\n[fluid.water]\n",
    );
    let dumped = dump(&own, 1);
    let fluids = dumped["fluids"].as_object().unwrap();
    let mut names: Vec<_> = fluids.keys().collect();
    names.sort();
    assert_eq!(names, ["blood", "paint", "water"]);
    assert_eq!(fluids["water"]["dry_time"], 20.0);
    assert_eq!(fluids["paint"]["bead"], fluids["blood"]["bead"]);
    let green = fluids["paint"]["color"][1].as_f64().unwrap();
    assert!((green - 0.5).abs() < 1e-6);
}

#[test]
fn lua_throws_a_burst_and_lays_a_decal() {
    let before = dump(SPLASH, 5);
    assert!(all(&before, "DropletBurst").is_empty());
    let thrown = dump(SPLASH, 8);
    let bursts = all(&thrown, "DropletBurst");
    assert_eq!(bursts.len(), 1);
    assert_eq!(bursts[0].1["thrown"]["tick"], 6);
    assert_eq!(bursts[0].1["count"], 40);
    let after = dump(SPLASH, 30);
    let marks = all(&after, "DropletBurst")[0].1["thrown"]["marks"].clone();
    assert!(marks.as_u64().unwrap() > 20, "{marks}");
    let decals = all(&after, "Decal");
    assert_eq!(decals.len(), 1);
    assert_eq!(decals[0].1["fluid"], "oil");
    command(&["test", "--scene", SPLASH, "--ticks", "40"])
        .assert()
        .success();
    // It despawns once it has dried clear: water takes its dry_time.
    let quick = variant(
        SPLASH,
        "[[entity]]\nname = \"camera\"",
        "[fluid.water]\ndry_time = 0.5\n\n[[entity]]\nname = \"camera\"",
    );
    assert!(all(&dump(&quick, 200), "DropletBurst").is_empty());
}

#[test]
fn a_bad_call_from_lua_fails_naming_it() {
    for (from, to, named) in [
        ("fluid = \"water\"", "fluid = \"ichor\"", "ichor"),
        ("count = 40", "count = 0", "count"),
        ("count = 40", "cuont = 40", "cuont"),
        ("position = {0, 1, 0.5}, ", "", "position"),
        (
            "direction = {0, 0, -1}",
            "direction = {0, 0, 0}",
            "direction",
        ),
    ] {
        let script = variant("tests/fixtures/scripts/splash.lua", from, to);
        let scene = variant(SPLASH, "tests/fixtures/scripts/splash.lua", &script);
        let error = error(&["run", &scene, "--ticks", "12"]);
        assert_eq!(error["code"], "SCRIPT_RUNTIME_ERROR", "{error}");
        let message = error["message"].as_str().unwrap();
        assert!(
            message.contains("engine.burst") && message.contains(named),
            "{message}"
        );
    }
    let without = variant(SPLASH, "[[system]]\nname = \"fluids\"\n", "");
    let error = error(&["run", &without, "--ticks", "12"]);
    assert_eq!(error["code"], "SCRIPT_RUNTIME_ERROR");
    assert!(error["message"].as_str().unwrap().contains("fluids"));
}

#[test]
fn a_bad_fluid_fails_the_load() {
    let failing = |from: &str, to: &str| {
        let scene = variant(SPATTER, from, to);
        error(&["run", &scene, "--ticks", "1"])
    };
    let water = "[fluid.water]\ndry_time = 20.0";
    for (to, named) in [
        ("[fluid.water]\ndry_time = -1.0", "dry_time"),
        ("[fluid.water]\nior = 9.0", "ior"),
        ("[fluid.water]\nwet_roughness = 2.0", "wet_roughness"),
        ("[fluid.water]\nlike = \"ichor\"", "ichor"),
        ("[fluid.water]\nshininess = 1.0", "shininess"),
    ] {
        let error = failing(water, to);
        assert_eq!(error["code"], "SCENE_INVALID_FLUID", "{error}");
        assert_eq!(error["context"]["fluid"], "water");
        assert!(error["message"].as_str().unwrap().contains(named));
    }
    let unknown = failing("fluid = \"blood\"", "fluid = \"ichor\"");
    assert_eq!(unknown["code"], "SCENE_UNKNOWN_FLUID", "{unknown}");
    assert_eq!(unknown["context"]["entity"], "blood");
    let available = unknown["context"]["available"].as_array().unwrap();
    assert!(available.contains(&"water".into()), "{unknown}");
    for (from, to) in [
        ("speed = 4.0", "speed = -4.0"),
        ("count = 220", "count = 5000"),
        ("speed = 4.0", "sped = 4.0"),
    ] {
        assert_eq!(failing(from, to)["code"], "SCENE_COMPONENT_ERROR");
    }
}

/// Where a decal needs a `Transform`, and a fluid's drops something to
/// land on.
#[test]
fn a_decal_needs_a_place_and_a_burst_physics() {
    let placeless = variant(
        SPATTER,
        "[[system]]\nname = \"physics\"",
        "[[entity]]\nname = \"mark\"\ncomponents.Decal = { fluid = \"oil\", size = [1.0, 1.0] }\n\n[[system]]\nname = \"physics\"",
    );
    let error_of = |scene: &str| error(&["run", scene, "--ticks", "10"]);
    let missing = error_of(&placeless);
    assert_eq!(missing["code"], "SCENE_MISSING_COMPONENT", "{missing}");
    assert_eq!(missing["context"]["entity"], "mark");
    let adrift = variant(SPATTER, "[[system]]\nname = \"physics\"\n", "");
    let error = error_of(&adrift);
    assert_eq!(error["code"], "FLUID_NO_PHYSICS", "{error}");
}
