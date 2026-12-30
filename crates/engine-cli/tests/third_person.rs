//! The shared third-person controller and camera (engine-controller,
//! ADR-0090) are built in, as is `engine.shape_cast` in Lua: the stock
//! `engine` binary loads a scene with `ThirdPerson` and
//! `ThirdPersonCamera`, runs their systems, and dumps them. Movement,
//! gait and the camera's easing are pinned by engine-controller's
//! `tests/third_person.rs`, and the hiker's `tests/walk.rs` on a real
//! scene.

use assert_cmd::Command;
use serde_json::Value;

const SCENE: &str = "tests/fixtures/scenes/third_person.toml";

fn components<'a>(world: &'a Value, name: &str) -> &'a Value {
    let entity = world["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["components"]["SceneName"] == name)
        .unwrap_or_else(|| panic!("no entity '{name}'"));
    &entity["components"]
}

fn engine(args: &[&str]) -> std::process::Output {
    Command::cargo_bin("engine")
        .unwrap()
        .args(args)
        .output()
        .unwrap()
}

fn inspect(scene: &str, ticks: u64) -> Value {
    let output = engine(&[
        "inspect",
        "--scene",
        scene,
        "--ticks",
        &ticks.to_string(),
        "--format",
        "json",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn vec3(value: &Value) -> [f64; 3] {
    [0, 1, 2].map(|i| value[i].as_f64().unwrap())
}

#[test]
fn engine_loads_the_third_person_controller_and_places_its_model_and_camera() {
    let world = inspect(SCENE, 30);

    let player = components(&world, "player");
    let body = &player["ThirdPerson"];
    assert_eq!(body["grounded"], true, "{body}");
    assert_eq!(body["model"], "figure");
    assert_eq!(body["model_forward"], "+z");
    let at = vec3(&player["Transform"]["position"]);
    assert!((at[1] - 0.918).abs() < 0.005, "body at {at:?}");

    // The model on the body, turned half round to face −Z.
    let figure = &components(&world, "figure")["Transform"];
    let placed = vec3(&figure["position"]);
    assert!((placed[1] - (at[1] - 0.915)).abs() < 1e-5, "{placed:?}");
    let rotation = &figure["rotation"];
    assert!(
        (rotation[1].as_f64().unwrap().abs() - 1.0).abs() < 1e-6,
        "{rotation}"
    );

    // The camera behind (+Z), pulled in short of the pillar's face
    // (z = 1.5) by the sphere it sweeps.
    let camera = components(&world, "camera");
    let eye = vec3(&camera["Transform"]["position"]);
    assert!(eye[2] > 1.0 && eye[2] < 1.5 - 0.19, "camera at {eye:?}");
    let rig = &camera["ThirdPersonCamera"];
    assert!(rig["pulled_in"].as_f64().unwrap() > 1.0, "{rig}");
}

/// `engine.shape_cast` from a script: a sphere swept down onto the pillar,
/// through a trigger zone.
#[test]
fn a_script_sweeps_a_sphere_with_engine_shape_cast() {
    let world = inspect(SCENE, 2);
    let at = vec3(&components(&world, "sweeper")["Transform"]["position"]);
    assert!((at[1] - 7.5).abs() < 1e-3, "{at:?}");
}

#[test]
fn a_standing_body_and_its_camera_hold_still_exactly_and_run_deterministically() {
    let (a, b) = (inspect(SCENE, 90), inspect(SCENE, 91));
    for name in ["player", "figure", "camera"] {
        assert_eq!(
            components(&a, name)["Transform"],
            components(&b, name)["Transform"],
            "{name}"
        );
    }
    let output = engine(&[
        "test", "--scene", SCENE, "--ticks", "60", "--format", "json",
    ]);
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["status"], "pass", "{report}");
}

/// A copy of the scene with `from` replaced by `to`, in a scratch file.
fn variant(name: &str, from: &str, to: &str) -> std::path::PathBuf {
    let text = std::fs::read_to_string(SCENE).unwrap();
    assert!(text.contains(from), "{from}");
    let dir = std::env::temp_dir().join(format!("engine-third-person-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.toml"));
    std::fs::write(&path, text.replace(from, to)).unwrap();
    path
}

fn error_of(scene: &std::path::Path, ticks: &str) -> Value {
    let output = engine(&[
        "inspect",
        "--scene",
        scene.to_str().unwrap(),
        "--ticks",
        ticks,
        "--format",
        "json",
    ]);
    assert!(!output.status.success());
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    error["error"].clone()
}

#[test]
fn third_person_mistakes_fail_in_the_envelope() {
    let unknown = variant("unknown", "model = \"figure\"", "model = \"nobody\"");
    let error = error_of(&unknown, "2");
    assert_eq!(error["code"], "CONTROLLER_UNKNOWN_MODEL", "{error}");
    assert_eq!(error["context"]["entity"], "player");

    let both = variant(
        "both",
        "[entity.components.ThirdPerson]",
        "[entity.components.FirstPerson]\n[entity.components.ThirdPerson]",
    );
    let error = error_of(&both, "1");
    assert_eq!(error["code"], "SCENE_COMPONENT_CONFLICT", "{error}");

    let range = variant("range", "distance = 3.0", "distance = 30.0");
    let error = error_of(&range, "1");
    assert_eq!(error["code"], "SCENE_COMPONENT_ERROR", "{error}");

    // A body moved by clips needs a controller to move it, either one.
    let carried = variant(
        "carried",
        "[entity.components.ThirdPerson]\nmodel = \"figure\"\nmodel_offset = [0.0, -0.915, 0.0]\n",
        "[entity.components.MovedBy]\nanimator = \"figure\"\n",
    );
    let error = error_of(&carried, "1");
    assert_eq!(error["code"], "SCENE_MISSING_COMPONENT", "{error}");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("FirstPerson|ThirdPerson"),
        "{error}"
    );

    let shape = variant(
        "shape",
        "path = \"tests/fixtures/scripts/sweep_down.lua\"",
        "path = \"tests/fixtures/scripts/sweep_bad.lua\"",
    );
    let error = error_of(&shape, "1");
    assert_eq!(error["code"], "SCRIPT_RUNTIME_ERROR", "{error}");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("[PHYSICS_INVALID_QUERY]"),
        "{error}"
    );
}
