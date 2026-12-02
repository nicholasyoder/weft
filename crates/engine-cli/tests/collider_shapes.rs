//! Collider offsets and the cylinder shape (ADR-0034), through the real
//! scene text format → `engine inspect`/`engine run` path: an offset
//! collider and a cylinder load, show up in the JSON dump, and change where
//! things come to rest; bad values fail loudly with stable codes.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "engine-cli-collider-shapes-test-{}-{n}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A ground box whose top is at y=0 (its origin is its top face, via the
/// offset), a base-origin barrel cylinder on it, and a ball dropped onto
/// the barrel's flat top. `barrel_collider` is the barrel's whole
/// `Collider` table body.
fn write_scene(dir: &Path, name: &str, barrel_collider: &str) -> PathBuf {
    let path = dir.join(format!("{name}.toml"));
    std::fs::write(
        &path,
        format!(
            r#"
[[entity]]
name = "ground"
[entity.components.Transform]
[entity.components.RigidBody]
body_type = "fixed"
[entity.components.Collider]
shape = {{ kind = "box", half_extents = [20.0, 0.1, 20.0] }}
offset = [0.0, -0.1, 0.0]

[[entity]]
name = "barrel"
[entity.components.Transform]
position = [0.0, 0.0, 0.0]
[entity.components.RigidBody]
body_type = "fixed"
[entity.components.Collider]
{barrel_collider}

[[entity]]
name = "ball"
[entity.components.Transform]
position = [0.0, 3.0, 0.0]
[entity.components.RigidBody]
body_type = "dynamic"
[entity.components.Collider]
shape = {{ kind = "sphere", radius = 0.25 }}

[[system]]
name = "physics"
"#
        ),
    )
    .unwrap();
    path
}

const BARREL: &str =
    "shape = { kind = \"cylinder\", half_height = 0.5, radius = 0.25 }\noffset = [0.0, 0.5, 0.0]";

fn engine(args: &[&str]) -> Result<serde_json::Value, serde_json::Value> {
    let output = Command::cargo_bin("engine")
        .unwrap()
        .args(args)
        .args(["--format", "json"])
        .output()
        .unwrap();
    if output.status.success() {
        Ok(serde_json::from_slice(&output.stdout).unwrap())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let line = stderr.trim().lines().last().unwrap_or_default();
        let json: serde_json::Value = serde_json::from_str(line)
            .unwrap_or_else(|e| panic!("stderr isn't JSON ({e}): {stderr}"));
        Err(json["error"].clone())
    }
}

fn entity<'a>(world: &'a serde_json::Value, name: &str) -> &'a serde_json::Value {
    world["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["components"]["SceneName"] == name)
        .unwrap_or_else(|| panic!("no entity named {name}"))
}

#[test]
fn inspect_dumps_the_cylinder_shape_and_offset() {
    let dir = scratch_dir();
    let scene = write_scene(&dir, "barrel", BARREL);
    let world = engine(&[
        "inspect",
        "--scene",
        scene.to_str().unwrap(),
        "--ticks",
        "1",
    ])
    .unwrap();

    let collider = &entity(&world, "barrel")["components"]["Collider"];
    assert_eq!(
        collider["shape"],
        serde_json::json!({ "kind": "cylinder", "half_height": 0.5, "radius": 0.25 })
    );
    assert_eq!(collider["offset"], serde_json::json!([0.0, 0.5, 0.0]));
    // A collider without one dumps the default, so the field is always there.
    let ball = &entity(&world, "ball")["components"]["Collider"];
    assert_eq!(ball["offset"], serde_json::json!([0.0, 0.0, 0.0]));

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_ball_rests_on_the_offset_cylinders_top_and_the_run_is_deterministic() {
    let dir = scratch_dir();
    let scene = write_scene(&dir, "rest", BARREL);
    let scene = scene.to_str().unwrap();
    let run = engine(&["run", scene, "--ticks", "240"]).unwrap();

    // Ground top at 0, barrel top at 1.0, ball radius 0.25.
    let y = entity(&run["world"], "ball")["components"]["Transform"]["position"][1]
        .as_f64()
        .unwrap();
    assert!((y - 1.25).abs() < 0.02, "ball rests at y={y}");

    engine(&["test", "--scene", scene, "--ticks", "240"]).unwrap();
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn bad_collider_values_fail_scene_load_with_scene_component_error() {
    let dir = scratch_dir();
    let cases = [
        (
            "zero_radius",
            "shape = { kind = \"cylinder\", half_height = 0.45, radius = 0.0 }",
            "radius",
        ),
        (
            "negative_height",
            "shape = { kind = \"cylinder\", half_height = -0.45, radius = 0.3 }",
            "half_height",
        ),
        (
            "negative_sphere",
            "shape = { kind = \"sphere\", radius = -1.0 }",
            "radius",
        ),
        (
            "flat_box",
            "shape = { kind = \"box\", half_extents = [1.0, 0.0, 1.0] }",
            "half_extents",
        ),
        (
            "nan_offset",
            "shape = { kind = \"sphere\", radius = 0.5 }\noffset = [0.0, nan, 0.0]",
            "offset",
        ),
        (
            "inf_offset",
            "shape = { kind = \"sphere\", radius = 0.5 }\noffset = [0.0, inf, 0.0]",
            "offset",
        ),
        (
            "two_component_offset",
            "shape = { kind = \"sphere\", radius = 0.5 }\noffset = [0.0, 1.0]",
            "offset",
        ),
        (
            "misspelled_offset",
            "shape = { kind = \"sphere\", radius = 0.5 }\nofset = [0.0, 1.0, 0.0]",
            "ofset",
        ),
        (
            "misspelled_radius",
            "shape = { kind = \"cylinder\", half_height = 0.45, raduis = 0.3 }",
            "raduis",
        ),
    ];
    for (name, collider, mentions) in cases {
        let scene = write_scene(&dir, name, collider);
        let error = engine(&["inspect", "--scene", scene.to_str().unwrap()])
            .err()
            .unwrap_or_else(|| panic!("{name}: should fail to load"));
        assert_eq!(error["code"], "SCENE_COMPONENT_ERROR", "{name}: {error}");
        assert_eq!(error["context"]["component"], "Collider", "{name}: {error}");
        assert_eq!(error["context"]["entity"], "barrel", "{name}: {error}");
        let message = error["message"].as_str().unwrap();
        assert!(message.contains(mentions), "{name}: {message}");
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// A `half_space` ground (campsite P23): it loads from scene text, dumps as
/// `{kind = "half_space"}`, holds a dropped ball at its surface, and fails
/// the first tick with `PHYSICS_INVALID_COLLIDER` on a body that can move.
#[test]
fn a_half_space_ground_loads_holds_a_ball_and_must_be_fixed() {
    let dir = scratch_dir();
    let write = |name: &str, body_type: &str| {
        let path = dir.join(format!("{name}.toml"));
        std::fs::write(
            &path,
            format!(
                r#"
[[entity]]
name = "ground"
[entity.components.Transform]
position = [0.0, 2.0, 0.0]
[entity.components.RigidBody]
body_type = "{body_type}"
[entity.components.Collider]
shape = {{ kind = "half_space" }}

[[entity]]
name = "ball"
[entity.components.Transform]
position = [5.0, 4.0, -7.0]
[entity.components.RigidBody]
body_type = "dynamic"
[entity.components.Collider]
shape = {{ kind = "sphere", radius = 0.25 }}

[[system]]
name = "physics"
"#
            ),
        )
        .unwrap();
        path
    };

    let scene = write("plane", "fixed");
    let scene = scene.to_str().unwrap();
    let run = engine(&["run", scene, "--ticks", "240"]).unwrap();
    assert_eq!(
        entity(&run["world"], "ground")["components"]["Collider"]["shape"],
        serde_json::json!({ "kind": "half_space" })
    );
    let y = entity(&run["world"], "ball")["components"]["Transform"]["position"][1]
        .as_f64()
        .unwrap();
    assert!((y - 2.25).abs() < 0.02, "ball rests at y={y}");
    engine(&["test", "--scene", scene, "--ticks", "240"]).unwrap();

    let scene = write("moving", "dynamic");
    let error = engine(&["run", scene.to_str().unwrap(), "--ticks", "5"]).unwrap_err();
    assert_eq!(error["code"], "PHYSICS_INVALID_COLLIDER");
    assert!(
        error["message"].as_str().unwrap().contains("half_space"),
        "{error}"
    );

    std::fs::remove_dir_all(&dir).ok();
}
