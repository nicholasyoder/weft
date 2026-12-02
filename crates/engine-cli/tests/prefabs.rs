//! Prefabs (ADR-0035) through the real CLI: a scene that places prefabs from
//! a library file runs, inspects, and passes `engine test` like any other,
//! `inspect` shows the expanded entities with their `ScenePrefab`, and every
//! prefab failure is the structured `{code, message, context}` envelope.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;
use serde_json::{json, Value};

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "engine-cli-prefabs-test-{}-{n}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(dir: &Path, name: &str, contents: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, contents).unwrap();
    path
}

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
        let stderr = String::from_utf8_lossy(&output.stderr);
        let json: Value = serde_json::from_str(stderr.trim())
            .unwrap_or_else(|e| panic!("stderr isn't JSON ({e}): {stderr}"));
        Err(json["error"].clone())
    }
}

/// A mover and a two-part "pair" whose parts drift apart.
const LIBRARY: &str = r#"
[prefab.mover.components.Position]
x = 0.0
y = 0.0
z = 0.0
[prefab.mover.components.Velocity]
x = 1.0
y = 0.0
z = 0.0

[prefab.pair.components.Position]
x = 0.0
y = 0.0
z = 0.0

[[prefab.pair.part]]
name = "left"
[prefab.pair.part.components.Velocity]
x = -1.0
y = 0.0
z = 0.0

[[prefab.pair.part]]
name = "right"
[prefab.pair.part.components.Velocity]
x = 1.0
y = 0.0
z = 0.0
"#;

const SCENE: &str = r#"
prefab_files = ["library.toml"]

[meta]
dt = 0.5

[[entity]]
name = "fast"
prefab = "mover"
components.Velocity = { x = 4.0 }

[[entity]]
name = "pair"
prefab = "pair"
[entity.parts.right.components.Position]
y = 10.0

[[system]]
name = "movement"
"#;

fn components<'a>(world: &'a Value, name: &str) -> &'a Value {
    &world["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["components"]["SceneName"] == name)
        .unwrap_or_else(|| panic!("no entity named {name}: {world}"))["components"]
}

#[test]
fn inspect_shows_expanded_instances_and_test_passes() {
    let dir = scratch_dir();
    write(&dir, "library.toml", LIBRARY);
    let scene = write(&dir, "scene.toml", SCENE);
    let scene = scene.to_str().unwrap();

    let world = engine(&["inspect", "--scene", scene, "--ticks", "2"]).unwrap();
    let names: Vec<&str> = world["entities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["components"]["SceneName"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["fast", "pair/left", "pair/right"]);

    let fast = components(&world, "fast");
    assert_eq!(fast["ScenePrefab"], "mover");
    // Overridden x, prefab's y and z: 2 ticks of 0.5 s at 4 m/s.
    assert_eq!(fast["Velocity"], json!({ "x": 4.0, "y": 0.0, "z": 0.0 }));
    assert_eq!(fast["Position"]["x"], 4.0);

    assert_eq!(components(&world, "pair/left")["ScenePrefab"], "pair");
    assert_eq!(components(&world, "pair/left")["Position"]["x"], -1.0);
    let right = components(&world, "pair/right");
    assert_eq!(right["Position"], json!({ "x": 1.0, "y": 10.0, "z": 0.0 }));

    let test = engine(&["test", "--scene", scene]).unwrap();
    assert_eq!(test["status"], "pass");
    let run = engine(&["run", scene, "--ticks", "2"]).unwrap();
    assert_eq!(run["world"], world);

    std::fs::remove_dir_all(&dir).ok();
}

/// Runs `inspect` on `scene` (with `library` as `library.toml` beside it)
/// and returns the error envelope, after checking its code.
fn error(scene: &str, library: &str, code: &str) -> Value {
    let dir = scratch_dir();
    write(&dir, "library.toml", library);
    let path = write(&dir, "scene.toml", scene);
    let error = engine(&["inspect", "--scene", path.to_str().unwrap()])
        .expect_err("the scene should fail to load");
    assert_eq!(error["code"], code, "{error}");
    assert_eq!(error["context"]["path"], path.to_str().unwrap(), "{error}");
    std::fs::remove_dir_all(&dir).ok();
    error
}

#[test]
fn prefab_errors_carry_their_context() {
    let unknown = error(
        &SCENE.replace("prefab = \"mover\"", "prefab = \"mvoer\""),
        LIBRARY,
        "SCENE_UNKNOWN_PREFAB",
    );
    assert_eq!(unknown["context"]["entity"], "fast");
    assert_eq!(unknown["context"]["prefab"], "mvoer");
    assert_eq!(unknown["context"]["available"], json!(["mover", "pair"]));

    let missing = error(
        &SCENE.replace("library.toml", "nope.toml"),
        LIBRARY,
        "SCENE_PREFAB_READ_ERROR",
    );
    assert!(missing["context"]["prefab_file"]
        .as_str()
        .unwrap()
        .ends_with("nope.toml"));

    let parse = error(SCENE, "[prefab.mover\n", "SCENE_PREFAB_PARSE_ERROR");
    assert!(parse["context"]["prefab_file"]
        .as_str()
        .unwrap()
        .ends_with("library.toml"));

    let duplicate = error(
        &format!("{SCENE}\n[prefab.mover.components.Position]\nx = 0.0\ny = 0.0\nz = 0.0\n"),
        LIBRARY,
        "SCENE_DUPLICATE_PREFAB",
    );
    assert_eq!(duplicate["context"]["prefab"], "mover");
    assert_eq!(
        duplicate["context"]["defined_in"].as_array().unwrap().len(),
        2
    );

    let invalid = error(
        SCENE,
        &format!("{LIBRARY}\n[prefab.empty]\n"),
        "SCENE_PREFAB_ERROR",
    );
    assert_eq!(invalid["context"]["prefab"], "empty");

    let part = error(
        &SCENE.replace("parts.right", "parts.middle"),
        LIBRARY,
        "SCENE_PREFAB_INSTANCE_ERROR",
    );
    assert_eq!(part["context"]["entity"], "pair");
    assert_eq!(part["context"]["prefab"], "pair");
    assert_eq!(part["context"]["part"], "middle");

    let component = error(
        SCENE,
        &LIBRARY.replace(
            "[prefab.mover.components.Velocity]\nx = 1.0\ny = 0.0",
            "[prefab.mover.components.Velocity]\nx = 1.0\ny = \"up\"",
        ),
        "SCENE_COMPONENT_ERROR",
    );
    assert_eq!(component["context"]["entity"], "fast");
    assert_eq!(component["context"]["prefab"], "mover");
    assert_eq!(component["context"]["component"], "Velocity");
}
