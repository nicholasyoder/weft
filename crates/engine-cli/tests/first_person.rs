//! The shared first-person controller (engine-controller, ADR-0046) is a
//! built-in: the stock `engine` binary loads a scene with `FirstPerson`
//! and `FirstPersonCamera`, runs their systems, and dumps them. The
//! controller's movement is pinned by engine-controller's
//! `tests/first_person.rs` (walking, climbing, jumping, falling, sliding
//! and coming to rest exactly) and its tuning by the campsite's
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

fn inspect(ticks: u64) -> Value {
    let output = Command::cargo_bin("engine")
        .unwrap()
        .args([
            "inspect",
            "--scene",
            SCENE,
            "--ticks",
            &ticks.to_string(),
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

/// Once it has landed, the standing player's body and camera are the
/// same in every tick's dump, to the bit.
#[test]
fn a_standing_player_and_its_camera_hold_still_exactly() {
    let (a, b, c) = (inspect(60), inspect(61), inspect(62));
    for name in ["player", "camera"] {
        let transform = &components(&a, name)["Transform"];
        assert_eq!(&components(&b, name)["Transform"], transform, "{name}");
        assert_eq!(&components(&c, name)["Transform"], transform, "{name}");
    }
    assert_eq!(
        components(&b, "camera")["Camera"],
        components(&a, "camera")["Camera"]
    );
}

#[test]
fn engine_loads_the_first_person_controller_and_puts_the_camera_at_the_eye() {
    let world = inspect(60);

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

/// `CharacterSettings` (ADR-0094) is a built-in body component: loads and
/// dumps in scenes, fails at load without a body or with invalid values, and
/// fails at tick 0 on a non-kinematic body (`PHYSICS_BODY_NOT_KINEMATIC`).
#[test]
fn character_settings_component_loads_dumps_and_validates() {
    let dir = std::env::temp_dir().join(format!("engine-cli-char-settings-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    // Valid scene with CharacterSettings on the kinematic player body.
    let ok_scene = dir.join("ok.toml");
    std::fs::write(
        &ok_scene,
        r#"
[[entity]]
name = "player"
[entity.components.Transform]
position = [0.0, 1.0, 0.0]
[entity.components.RigidBody]
body_type = "kinematic_position_based"
[entity.components.Collider]
shape = { kind = "capsule", half_height = 0.6, radius = 0.3 }
[entity.components.CharacterSettings]
step_height = 0.25
max_slope_climb = 0.9
min_slope_slide = 0.7
[entity.components.FirstPerson]

[[system]]
name = "first_person"
[[system]]
name = "physics"
"#,
    )
    .unwrap();
    let out = Command::cargo_bin("engine")
        .unwrap()
        .args([
            "inspect",
            "--scene",
            ok_scene.to_str().unwrap(),
            "--ticks",
            "2",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let world: Value = serde_json::from_slice(&out.stdout).unwrap();
    let cs = &components(&world, "player")["CharacterSettings"];
    assert_eq!(cs["step_height"].as_f64().unwrap() as f32, 0.25);
    assert!((cs["max_slope_climb"].as_f64().unwrap() as f32 - 0.9).abs() < 1e-5);
    assert!((cs["min_slope_slide"].as_f64().unwrap() as f32 - 0.7).abs() < 1e-5);

    // Error cases: missing body, bad value, and fixed body.
    let err_cases = [
        (
            "missing_body.toml",
            r#"
[[entity]]
name = "orphan"
[entity.components.Transform]
[entity.components.CharacterSettings]
step_height = 0.25
"#,
            "SCENE_MISSING_COMPONENT",
        ),
        (
            "bad_step.toml",
            r#"
[[entity]]
name = "player"
[entity.components.Transform]
[entity.components.RigidBody]
body_type = "kinematic_position_based"
[entity.components.Collider]
shape = { kind = "capsule", half_height = 0.6, radius = 0.3 }
[entity.components.CharacterSettings]
step_height = -0.1
"#,
            "SCENE_COMPONENT_ERROR",
        ),
        (
            "fixed_body.toml",
            r#"
[[entity]]
name = "rock"
[entity.components.Transform]
[entity.components.RigidBody]
body_type = "fixed"
[entity.components.Collider]
shape = { kind = "box", half_extents = [1.0, 1.0, 1.0] }
[entity.components.CharacterSettings]
step_height = 0.25
[[system]]
name = "physics"
"#,
            "PHYSICS_BODY_NOT_KINEMATIC",
        ),
    ];
    for (file, body, expected_code) in err_cases {
        let path = dir.join(file);
        std::fs::write(&path, body).unwrap();
        let out = Command::cargo_bin("engine")
            .unwrap()
            .args([
                "inspect",
                "--scene",
                path.to_str().unwrap(),
                "--ticks",
                "1",
                "--format",
                "json",
            ])
            .output()
            .unwrap();
        assert!(!out.status.success(), "{file} should fail");
        let err: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(err["error"]["code"], expected_code, "{file}: {err}");
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn foot_ik_component_loads_dumps_and_validates() {
    let dir = std::env::temp_dir().join(format!("engine-cli-foot-ik-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let valid = dir.join("valid.toml");
    std::fs::write(
        &valid,
        r#"
[[entity]]
name = "hero"
[entity.components.Transform]
[entity.components.MeshRef]
mesh = "cube"
[entity.components.Material]
color = [1.0, 1.0, 1.0]
[entity.components.Animator]
skeleton = "0000000000000000000000000000000000000000000000000000000000000000"
clip = "idle"
[entity.components.Animator.clips]
idle = "1111111111111111111111111111111111111111111111111111111111111111"
[entity.components.FootIk]
pelvis = 1
body = "player"
legs = [
  { hip = 3, knee = 6, ankle = 9, toe = 12 },
  { hip = 4, knee = 7, ankle = 10, toe = 13 },
]
"#,
    )
    .unwrap();
    let out = Command::cargo_bin("engine")
        .unwrap()
        .args([
            "inspect",
            "--scene",
            valid.to_str().unwrap(),
            "--ticks",
            "1",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let dump: Value = serde_json::from_slice(&out.stdout).unwrap();
    let hero = dump["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["components"]["SceneName"] == "hero")
        .unwrap();
    let ik = &hero["components"]["FootIk"];
    assert_eq!(ik["pelvis"], 1);
    assert_eq!(ik["body"], "player");
    assert_eq!(ik["legs"].as_array().unwrap().len(), 2);
    assert_eq!(ik["legs"][0]["toe"], 12);

    let err_cases = [
        (
            "missing_animator.toml",
            r#"
[[entity]]
name = "orphan"
[entity.components.Transform]
[entity.components.FootIk]
pelvis = 1
legs = [{ hip = 2, knee = 3, ankle = 4 }]
"#,
            "SCENE_MISSING_COMPONENT",
        ),
        (
            "bad_legs.toml",
            r#"
[[entity]]
name = "hero"
[entity.components.Transform]
[entity.components.MeshRef]
mesh = "cube"
[entity.components.Material]
color = [1.0, 1.0, 1.0]
[entity.components.Animator]
skeleton = "0000000000000000000000000000000000000000000000000000000000000000"
clip = "idle"
[entity.components.Animator.clips]
idle = "1111111111111111111111111111111111111111111111111111111111111111"
[entity.components.FootIk]
pelvis = 1
legs = []
"#,
            "SCENE_COMPONENT_ERROR",
        ),
        (
            "scatter_conflict.toml",
            r#"
[[entity]]
name = "hero"
[entity.components.Transform]
[entity.components.MeshRef]
mesh = "cube"
[entity.components.Material]
color = [1.0, 1.0, 1.0]
[entity.components.Animator]
skeleton = "0000000000000000000000000000000000000000000000000000000000000000"
clip = "idle"
[entity.components.Animator.clips]
idle = "1111111111111111111111111111111111111111111111111111111111111111"
[entity.components.FootIk]
pelvis = 1
legs = [{ hip = 2, knee = 3, ankle = 4 }]
[entity.components.Scatter]
placements = [[0.0, 0.0, 0.0]]
"#,
            "SCENE_COMPONENT_CONFLICT",
        ),
    ];
    for (file, body, expected_code) in err_cases {
        let path = dir.join(file);
        std::fs::write(&path, body).unwrap();
        let out = Command::cargo_bin("engine")
            .unwrap()
            .args([
                "inspect",
                "--scene",
                path.to_str().unwrap(),
                "--ticks",
                "1",
                "--format",
                "json",
            ])
            .output()
            .unwrap();
        assert!(!out.status.success(), "{file} should fail");
        let err: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(err["error"]["code"], expected_code, "{file}: {err}");
    }
    std::fs::remove_dir_all(&dir).ok();
}
