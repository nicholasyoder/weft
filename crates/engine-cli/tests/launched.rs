//! Bodies that start moving, from a scene and from a script (ADR-0119).

use assert_cmd::Command;
use serde_json::Value;

const SCENE: &str = "tests/fixtures/scenes/launched.toml";

/// `engine <args> --format json`: stdout's JSON, or stderr's `error`.
fn engine(args: &[&str]) -> Result<Value, Value> {
    let output = Command::cargo_bin("engine")
        .unwrap()
        .args(args)
        .args(["--format", "json"])
        .output()
        .unwrap();
    if output.status.success() {
        Ok(serde_json::from_slice(&output.stdout).unwrap())
    } else {
        let error: Value = serde_json::from_slice(&output.stderr).unwrap();
        Err(error["error"].clone())
    }
}

fn components(ticks: u32, name: &str) -> Value {
    let ticks = ticks.to_string();
    let world = engine(&["inspect", "--scene", SCENE, "--ticks", &ticks]).unwrap();
    world["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["components"]["SceneName"] == name)
        .unwrap()["components"]
        .clone()
}

fn position(components: &Value) -> [f64; 3] {
    std::array::from_fn(|i| components["Transform"]["position"][i].as_f64().unwrap())
}

#[test]
fn a_thrown_body_is_on_its_way_after_one_tick() {
    let grenade = components(1, "grenade");
    let [x, y, _] = position(&grenade);
    assert!((x - 0.2).abs() < 1e-3, "{x}");
    assert!(y > 1.54, "{y}");
    assert!(grenade.get("InitialVelocity").is_none(), "{grenade}");
    let [x, _, _] = position(&components(30, "grenade"));
    assert!((x - 6.0).abs() < 1e-2, "{x}");
}

#[test]
fn a_script_sees_past_a_trigger_zone_and_kicks_its_body() {
    let [_, rest, _] = position(&components(31, "crate"));
    let crate_ = components(50, "crate");
    let [_, up, _] = position(&crate_);
    assert!((rest - 0.5).abs() < 1e-2, "{rest}");
    assert!(up > 1.8, "{up}");
    assert!(crate_.get("InitialVelocity").is_none(), "{crate_}");
}

#[test]
fn it_is_the_same_twice_and_refused_where_it_means_nothing() {
    engine(&["test", "--scene", SCENE, "--ticks", "60"]).unwrap();

    let dir = std::env::temp_dir().join(format!("weft-launched-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("scene.toml");
    let run = |body: &str| {
        let scene = format!("[[entity]]\nname = \"it\"\n{body}\n[[system]]\nname = \"physics\"\n");
        std::fs::write(&path, scene).unwrap();
        let error = engine(&["run", path.to_str().unwrap(), "--ticks", "1"]).unwrap_err();
        assert_eq!(error["context"]["entity"], "it", "{error}");
        error["code"].as_str().unwrap().to_string()
    };
    let fixed = "components.Transform = {}\n\
                 components.RigidBody = { body_type = \"fixed\" }\n\
                 components.Collider = { shape = { kind = \"sphere\", radius = 1.0 } }\n";
    let fast = "components.InitialVelocity = { linear = [1.0, 0.0, 0.0] }";
    assert_eq!(run(&format!("{fixed}{fast}")), "PHYSICS_BODY_NOT_DYNAMIC");
    assert_eq!(run(fast), "SCENE_MISSING_COMPONENT");
    let typo = "components.InitialVelocity = { liner = [1.0, 0.0, 0.0] }";
    assert_eq!(run(&format!("{fixed}{typo}")), "SCENE_COMPONENT_ERROR");
    std::fs::remove_dir_all(&dir).unwrap();
}
