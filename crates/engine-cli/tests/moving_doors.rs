//! Moving doors (ADR-0059), through the stock `engine` binary: scripts
//! write a gate leaf's and a shutter curtain's `Transform`, their
//! kinematic bodies follow, and the first-person player standing in the
//! leaf's swing is swept aside rather than passed through. The run is
//! deterministic, and writing a fixed body's `Transform` fails loudly.

use std::path::PathBuf;

use assert_cmd::Command;
use serde_json::Value;

const SCENE: &str = "tests/fixtures/scenes/moving_doors.toml";

/// `engine <args> --format json`: the stdout JSON on success, the
/// `error` object from stderr on failure.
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

fn transform<'a>(world: &'a Value, name: &str) -> &'a Value {
    &world["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["components"]["SceneName"] == name)
        .unwrap_or_else(|| panic!("no entity '{name}'"))["components"]["Transform"]
}

fn vec(value: &Value) -> Vec<f64> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect()
}

#[test]
fn a_scripted_gate_swings_and_a_shutter_rolls_up_with_their_colliders() {
    let start = engine(&["inspect", "--scene", SCENE, "--ticks", "30"]).unwrap();
    let end = engine(&["inspect", "--scene", SCENE, "--ticks", "120"]).unwrap();

    // The poses the scripts wrote, unchanged by physics.
    let leaf = transform(&end, "gate_leaf");
    assert_eq!(vec(&leaf["position"]), [-0.5, 0.0, f64::from(0.6f32)]);
    let rotation = vec(&leaf["rotation"]);
    let half = std::f64::consts::FRAC_PI_4;
    assert!(
        (rotation[1] - half.sin()).abs() < 1e-6 && (rotation[3] - half.cos()).abs() < 1e-6,
        "{rotation:?}"
    );
    let curtain = vec(&transform(&end, "shutter_curtain")["position"]);
    assert!((curtain[1] - 2.2).abs() < 1e-6, "{curtain:?}");

    // The player stood in the leaf's swing at tick 30. Its collider went
    // with it, so the player was swept round in front of it: in the leaf's
    // frame (hinge at the origin, the leaf along +X, 5 cm thick), the
    // capsule's 0.3 m radius stays clear of the leaf's face.
    let before = vec(&transform(&start, "player")["position"]);
    assert_eq!((before[0], before[2]), (0.5, 0.0));
    let after = vec(&transform(&end, "player")["position"]);
    let (dx, dz) = (after[0] + 0.5, after[2] - 0.6);
    // The leaf turned 90° about +Y: its +X is now world -Z.
    let (local_x, local_z) = (-dz, dx);
    assert!(
        (0.0..2.0).contains(&local_x) && local_z < -(0.05 + 0.3 - 0.01),
        "the player ended at {after:?}, ({local_x}, {local_z}) in the leaf's frame"
    );
    assert!((after[1] - 0.915).abs() < 0.01, "still standing: {after:?}");
}

#[test]
fn moving_doors_are_deterministic() {
    let result = engine(&["test", "--scene", SCENE, "--ticks", "120"]).unwrap();
    assert_eq!(result["status"], "pass", "{result}");
}

#[test]
fn a_fixed_body_written_by_a_script_fails_the_tick() {
    let dir = std::env::temp_dir().join(format!("engine-cli-moving-doors-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let scene: PathBuf = dir.join("fixed_gate.toml");
    let text = std::fs::read_to_string(SCENE).unwrap().replacen(
        "position = [-0.5, 0.0, 0.6]\n[entity.components.RigidBody]\nbody_type = \"kinematic_position_based\"",
        "position = [-0.5, 0.0, 0.6]\n[entity.components.RigidBody]\nbody_type = \"fixed\"",
        1,
    );
    assert!(text
        .contains("body_type = \"fixed\"\n[entity.components.Collider]\nshape = { kind = \"box\""));
    std::fs::write(&scene, text).unwrap();

    let error = engine(&["run", scene.to_str().unwrap(), "--ticks", "60"]).unwrap_err();
    assert_eq!(error["code"], "PHYSICS_BODY_NOT_KINEMATIC", "{error}");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("kinematic_position_based"),
        "{error}"
    );
    std::fs::remove_dir_all(&dir).ok();
}
