//! Wind sway through the CLI (ADR-0082): `[environment.wind]` and `Sway`
//! load, show in the world dump with every field, bend the posts in
//! `engine render` by the tick (the same tick the same pixels, the next
//! one others), leave a scene without wind exactly as it was, keep
//! `engine test` deterministic, and fail with stable codes.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;

const ASSETS_DIR: &str = "tests/fixtures/assets";
const SCENE: &str = "tests/fixtures/scenes/wind.toml";

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("engine-cli-wind-test-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn fixture() -> String {
    std::fs::read_to_string(SCENE).unwrap()
}

/// The fixture with `from` replaced by `to`, written to a scratch file.
fn variant(from: &str, to: &str) -> PathBuf {
    let text = fixture();
    assert!(text.contains(from), "{from}");
    let path = scratch_dir().join("scene.toml");
    std::fs::write(&path, text.replace(from, to)).unwrap();
    path
}

fn engine() -> Command {
    let mut cmd = Command::cargo_bin("engine").unwrap();
    cmd.env_remove("DISPLAY");
    cmd
}

fn render_command(scene: &Path, ticks: u32) -> (Command, PathBuf) {
    let out = scratch_dir().join("out.png");
    let mut cmd = engine();
    cmd.args([
        "render",
        scene.to_str().unwrap(),
        "--to",
        out.to_str().unwrap(),
        "--assets-dir",
        ASSETS_DIR,
        "--ticks",
        &ticks.to_string(),
        "--width",
        "96",
        "--height",
        "96",
        "--no-gpu-times",
        "--format",
        "json",
    ]);
    (cmd, out)
}

fn render(scene: &Path, ticks: u32) -> image::RgbaImage {
    let (mut cmd, out) = render_command(scene, ticks);
    cmd.assert().success();
    image::open(&out).unwrap().into_rgba8()
}

fn error(mut cmd: Command) -> serde_json::Value {
    let output = cmd.assert().failure().get_output().stderr.clone();
    let stderr = String::from_utf8_lossy(&output);
    let line = stderr
        .lines()
        .find(|l| l.starts_with('{'))
        .unwrap_or_else(|| panic!("no JSON error: {stderr}"));
    serde_json::from_str::<serde_json::Value>(line).unwrap()["error"].clone()
}

#[test]
fn the_posts_bend_by_the_tick_and_still_air_draws_as_before() {
    let scene = Path::new(SCENE);
    let at_30 = render(scene, 30);
    assert!(
        render(scene, 30) == at_30,
        "the same tick drew other pixels"
    );
    assert!(render(scene, 31) != at_30, "the next tick drew the same");
    // No wind: the posts' `Sway` draws nothing different from none.
    let still = variant("strength = 0.6", "strength = 0.0");
    let unswaying = variant(
        "components.Sway = { base = -0.5, height = 1.0, bend = 0.25, frequency = 0.6, detail = 0.02, detail_reach = 0.5 }\n",
        "",
    );
    let calm = variant(
        "[environment.wind]\nstrength = 0.6\ndirection = [1.0, 0.2]\ngust = 0.4\n",
        "",
    );
    let expected = render(&calm, 30);
    assert!(expected != at_30);
    assert!(render(&still, 30) == expected);
    assert!(render(&unswaying, 30) == expected);
}

#[test]
fn inspect_shows_the_wind_in_full_and_each_sway() {
    let output = engine()
        .args([
            "inspect", "--scene", SCENE, "--ticks", "1", "--format", "json",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let json: serde_json::Value = serde_json::from_slice(&output).unwrap();
    let wind = &json["environment"]["wind"];
    assert_eq!(wind.as_object().unwrap().len(), 5, "{wind}");
    assert_eq!(wind["gust_size"], 40.0);
    assert_eq!(wind["gust_speed"], 6.0);
    let sways: Vec<_> = json["entities"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["components"].get("Sway"))
        .collect();
    assert_eq!(sways.len(), 3);
    assert_eq!(sways[0]["height"], 1.0);
    assert_eq!(sways[0]["base"], -0.5);
    assert_eq!(sways[0]["pivot"], "stem");
    assert_eq!(sways[0]["detail_reach"], 0.5);
    assert!(sways[0].get("frame").is_none(), "{}", sways[0]);
    // No table: off, with every field.
    let calm = variant(
        "[environment.wind]\nstrength = 0.6\ndirection = [1.0, 0.2]\ngust = 0.4\n",
        "",
    );
    let output = engine()
        .args([
            "inspect",
            "--scene",
            calm.to_str().unwrap(),
            "--format",
            "json",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let json: serde_json::Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(
        json["environment"]["wind"],
        serde_json::json!({"strength": 0.0, "direction": [1.0, 0.0], "gust": 0.5,
                           "gust_size": 40.0, "gust_speed": 6.0})
    );
}

#[test]
fn engine_test_finds_a_windy_scene_deterministic() {
    engine()
        .args([
            "test", "--scene", SCENE, "--ticks", "20", "--format", "json",
        ])
        .assert()
        .success();
}

#[test]
fn bad_wind_or_sway_fails_with_stable_codes() {
    let sway =
        "components.Sway = { base = -0.5, height = 1.0, bend = 0.25, frequency = 0.6, detail = 0.02, detail_reach = 0.5 }";
    let cases = [
        // The wind: malformed at load, out of range at render (a system can
        // write it too).
        (
            "strength = 0.6",
            "strength = 1.5",
            "RENDER_INVALID_ENVIRONMENT",
            "wind.strength",
        ),
        (
            "direction = [1.0, 0.2]",
            "direction = [0.0, 0.0]",
            "RENDER_INVALID_ENVIRONMENT",
            "wind.direction",
        ),
        (
            "gust = 0.4",
            "gust = 0.4\ngust_size = 0.5",
            "RENDER_INVALID_ENVIRONMENT",
            "wind.gust_size",
        ),
        ("gust = 0.4", "gusts = 0.4", "SCENE_PARSE_ERROR", "gusts"),
        // A `Sway`, at load.
        (
            sway,
            "components.Sway = { height = 0.0, bend = 0.0 }",
            "SCENE_COMPONENT_ERROR",
            "height",
        ),
        (
            sway,
            "components.Sway = { height = 1.0, bend = 2.0 }",
            "SCENE_COMPONENT_ERROR",
            "bend",
        ),
        (
            sway,
            "components.Sway = { height = 1.0, bend = 0.2, frequency = 0.0 }",
            "SCENE_COMPONENT_ERROR",
            "frequency",
        ),
        (
            sway,
            "components.Sway = { height = 1.0, bend = 0.2, stiffness = 1.0 }",
            "SCENE_COMPONENT_ERROR",
            "stiffness",
        ),
        (
            sway,
            "components.Sway = { bend = 0.2 }",
            "SCENE_COMPONENT_ERROR",
            "height",
        ),
        (
            "components.MeshRef = { mesh = \"cube\" }\ncomponents.Material = { color = [0.55",
            "components.Material = { color = [0.55",
            "SCENE_MISSING_COMPONENT",
            "MeshRef",
        ),
    ];
    for (from, to, code, needle) in cases {
        let (cmd, _) = render_command(&variant(from, to), 1);
        let error = error(cmd);
        assert_eq!(error["code"], code, "{to}: {error}");
        assert!(
            error["message"].as_str().unwrap().contains(needle),
            "{to}: {error}"
        );
    }
    // An animated mesh's joints pose it: it can't sway too.
    let hash = "0".repeat(64);
    let path = variant(
        sway,
        &format!("{sway}\ncomponents.Animator = {{ skeleton = \"{hash}\", clip = \"c\", clips = {{ c = \"{hash}\" }} }}"),
    );
    let (cmd, _) = render_command(&path, 1);
    let error = error(cmd);
    assert_eq!(error["code"], "SCENE_COMPONENT_CONFLICT", "{error}");
    assert_eq!(error["context"]["component"], "Sway", "{error}");
}

/// A `Sway` belongs to a placement, like `Scatter`: on a multi-part
/// instance (or a part placing a kit's module) it reaches every entity
/// the placement spawns, an instance's fields over the prefab's, and a
/// part override can't set it.
#[test]
fn a_sway_reaches_every_part_of_its_placement() {
    let prefab = "[[prefab.shrub.part]]\nname = \"stem\"\n\
                  components.MeshRef = { mesh = \"cube\" }\n\
                  components.Material = { color = [0.3, 0.2, 0.1] }\n\
                  [[prefab.shrub.part]]\nname = \"leaves\"\n\
                  components.Transform = { position = [0.0, 1.0, 0.0] }\n\
                  components.MeshRef = { mesh = \"sphere\" }\n\
                  components.Material = { color = [0.2, 0.5, 0.1] }\n\
                  [prefab.bush]\ncomponents.Sway = { height = 2.0, bend = 0.2, frequency = 0.5 }\n\
                  [[prefab.bush.part]]\nname = \"shrub\"\nprefab = \"shrub\"\n";
    let write = |instance: &str| {
        let path = scratch_dir().join("scene.toml");
        std::fs::write(
            &path,
            format!("{prefab}\n[[entity]]\nname = \"b\"\nprefab = \"bush\"\n{instance}"),
        )
        .unwrap();
        path
    };
    let path = write("components.Transform = {}\ncomponents.Sway = { bend = 0.4 }\n");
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
    let json: serde_json::Value = serde_json::from_slice(&output).unwrap();
    let sways: Vec<_> = json["entities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["components"]["SceneName"].clone(),
                e["components"]["Sway"].clone(),
            )
        })
        .collect();
    assert_eq!(sways.len(), 2, "{sways:?}");
    for (name, sway) in sways {
        assert_eq!(
            sway["bend"],
            serde_json::json!(0.4000000059604645),
            "{name}"
        );
        assert_eq!(sway["height"], 2.0, "{name}");
        assert_eq!(sway["frequency"], 0.5, "{name}");
        // Heights are the placement's (ADR-0083): the leaves, a metre up
        // in it, carry where they sit.
        match name.as_str().unwrap() {
            "b/shrub/leaves" => assert_eq!(
                sway["frame"]["position"],
                serde_json::json!([0.0, 1.0, 0.0])
            ),
            other => assert!(sway.get("frame").is_none(), "{other}: {sway}"),
        }
    }
    let path = write(
        "components.Transform = {}\n[entity.parts.\"shrub/leaves\".components.Sway]\nheight = 1.0\nbend = 0.1\n",
    );
    let mut cmd = engine();
    cmd.args([
        "inspect",
        "--scene",
        path.to_str().unwrap(),
        "--format",
        "json",
    ]);
    let error = error(cmd);
    assert_eq!(error["code"], "SCENE_PREFAB_INSTANCE_ERROR", "{error}");
    assert!(
        error["message"].as_str().unwrap().contains("Sway"),
        "{error}"
    );
}
