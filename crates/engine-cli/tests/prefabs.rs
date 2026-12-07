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
    let output = Command::cargo_bin("engine-testbed")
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

/// Nested prefabs and library includes (ADR-0056) through the CLI: the
/// facade-shaped kit fixture expands to module entities named by path, and
/// the new failures carry their chains in `context`.
#[test]
fn a_kit_scene_expands_through_the_cli() {
    let scene = "tests/fixtures/scenes/kit_alley.toml";
    let world = engine(&["inspect", "--scene", scene, "--ticks", "1"]).unwrap();
    let names: Vec<&str> = world["entities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["components"]["SceneName"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 23, "{names:?}");
    assert_eq!(names[0], "camera");
    assert!(names.contains(&"west/f1c01/glass"), "{names:?}");
    let glass = components(&world, "west/f1c01/glass");
    assert_eq!(glass["ScenePrefab"], "window_small");
    // The lit window's override, two levels down.
    assert!(glass["Material"]["emissive"].is_array(), "{glass}");
    // The wall's own lit window (an override in its definition), and the
    // east wall's unlit one.
    assert!(components(&world, "west/f1c00/glass")["Material"]["emissive"][0] == 2.0);
    assert!(components(&world, "east/f1c01/glass")["Material"]["emissive"][0] == 0.0);
    assert_eq!(components(&world, "west/collider")["ScenePrefab"], "facade");
    // The east wall is the same prefab turned to face the other way.
    let east = components(&world, "east/f0c00");
    assert_eq!(east["ScenePrefab"], "wall_plain");

    let test = engine(&["test", "--scene", scene]).unwrap();
    assert_eq!(test["status"], "pass");
}

#[test]
fn nested_prefab_errors_carry_their_chain() {
    let cycle = error(
        "prefab_files = [\"library.toml\"]\n",
        "[[prefab.a.part]]\nname = \"x\"\nprefab = \"b\"\n[[prefab.b.part]]\nname = \"y\"\nprefab = \"a\"\n",
        "SCENE_PREFAB_CYCLE",
    );
    assert_eq!(cycle["context"]["chain"], json!(["a", "b", "a"]));

    let unknown = error(
        "prefab_files = [\"library.toml\"]\n",
        "[[prefab.a.part]]\nname = \"x\"\nprefab = \"nope\"\n",
        "SCENE_UNKNOWN_PREFAB",
    );
    assert_eq!(unknown["context"]["in_prefab"], "a");
    assert_eq!(unknown["context"]["part"], "x");
    assert_eq!(unknown["context"]["prefab"], "nope");
    assert!(unknown["context"].get("entity").is_none());

    let include_cycle = error(
        "prefab_files = [\"library.toml\"]\n",
        "prefab_files = [\"library.toml\"]\n",
        "SCENE_PREFAB_INCLUDE_CYCLE",
    );
    let chain = include_cycle["context"]["chain"].as_array().unwrap();
    assert_eq!(chain.len(), 2);
    assert!(chain[0].as_str().unwrap().ends_with("library.toml"));

    let missing = error(
        "prefab_files = [\"library.toml\"]\n",
        "prefab_files = [\"deeper.toml\"]\n",
        "SCENE_PREFAB_READ_ERROR",
    );
    assert!(missing["context"]["prefab_file"]
        .as_str()
        .unwrap()
        .ends_with("deeper.toml"));
    let from = missing["context"]["included_from"].as_array().unwrap();
    assert!(from[0].as_str().unwrap().ends_with("library.toml"));

    let invalid = error(
        "prefab_files = [\"library.toml\"]\n",
        &format!("{LIBRARY}\n[[prefab.w.part]]\nname = \"p\"\nprefab = \"pair\"\n[prefab.w.part.parts.middle.components.Velocity]\nx = 1.0\n"),
        "SCENE_PREFAB_ERROR",
    );
    assert_eq!(invalid["context"]["prefab"], "w");
    assert_eq!(invalid["context"]["part"], "p/middle");
}
