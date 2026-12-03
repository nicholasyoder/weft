//! The shared first-person controller (engine-controller, ADR-0046) is a
//! built-in: the stock `engine` binary loads a scene with `FirstPerson`
//! and `FirstPersonCamera`, runs their systems, and dumps them. The
//! controller's tuning is pinned in depth by the campsite's
//! `tests/first_person.rs`, on a real scene.

use assert_cmd::Command;
use serde_json::Value;

const SCENE: &str = "tests/fixtures/scenes/first_person.toml";

fn components<'a>(world: &'a Value, name: &str) -> &'a Value {
    let entity = world["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["components"]["SceneName"] == name)
        .unwrap_or_else(|| panic!("no entity '{name}'"));
    &entity["components"]
}

#[test]
fn engine_loads_the_first_person_controller_and_puts_the_camera_at_the_eye() {
    let output = Command::cargo_bin("engine")
        .unwrap()
        .args([
            "inspect", "--scene", SCENE, "--ticks", "60", "--format", "json",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let world: Value = serde_json::from_slice(&output.stdout).unwrap();

    let player = components(&world, "player");
    let body = &player["FirstPerson"];
    assert_eq!(body["grounded"], true, "{body}");
    assert_eq!(body["walk_speed"].as_f64().unwrap() as f32, 1.4);
    let y = player["Transform"]["position"][1].as_f64().unwrap();
    assert!((y - 0.915).abs() < 0.01, "body at {y}");

    let camera = components(&world, "camera");
    assert!(camera.get("FirstPersonCamera").is_some());
    let eye = camera["Transform"]["position"][1].as_f64().unwrap();
    assert!((eye - 1.665).abs() < 0.01, "eye at {eye}");
    // Looking down -Z, 0.2 rad below level.
    let target = &camera["Camera"]["target"];
    let (dy, dz) = (
        target[1].as_f64().unwrap() - eye,
        target[2].as_f64().unwrap(),
    );
    assert!(dz < -0.9 && (dy + 0.2f64.sin()).abs() < 1e-3, "{target}");
}
