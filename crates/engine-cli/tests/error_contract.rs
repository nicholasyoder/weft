//! The error contract at its edges: a failure names the entity at fault,
//! and bad content never hangs, panics or corrupts the output.

use std::path::{Path, PathBuf};

use assert_cmd::Command;
use serde_json::Value;

/// A fresh directory for one test's scene and scripts.
fn scratch_dir(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("weft-error-contract-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Runs `scene` in `dir` for three ticks.
fn run(dir: &Path, scene: &str) -> std::process::Output {
    std::fs::write(dir.join("scene.toml"), scene).unwrap();
    Command::cargo_bin("engine")
        .unwrap()
        .current_dir(dir)
        .args(["run", "scene.toml", "--ticks", "3", "--format", "json"])
        .output()
        .unwrap()
}

fn error_of(output: &std::process::Output) -> Value {
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    let envelope: Value = serde_json::from_str(&stderr).unwrap_or_else(|e| panic!("{e}: {stderr}"));
    envelope["error"].clone()
}

#[test]
fn a_physics_error_names_the_entity_as_the_scene_does() {
    let dir = scratch_dir("physics");
    std::fs::write(
        dir.join("shove.lua"),
        "function on_tick(c) return { Transform = { position = { 1, 0, 0 } } } end\n",
    )
    .unwrap();
    let error = error_of(&run(
        &dir,
        r#"
[[entity]]
name = "crate"
components.Transform = {}
components.RigidBody = { body_type = "fixed" }
components.Collider = { shape = { kind = "sphere", radius = 0.5 } }
components.Script = { path = "shove.lua", function = "on_tick" }

[[system]]
name = "physics"
"#,
    ));
    assert_eq!(error["code"], "PHYSICS_BODY_NOT_KINEMATIC", "{error}");
    assert_eq!(error["context"]["entity"], "crate", "{error}");
    assert_eq!(error["context"]["system"], "physics", "{error}");
}

#[test]
fn an_animation_error_names_the_entity_whose_clip_is_missing() {
    let dir = scratch_dir("animation");
    let hash = "0".repeat(64);
    let error = error_of(&run(
        &dir,
        &format!(
            r#"
[[entity]]
name = "rat"
components.Transform = {{}}
components.MeshRef = {{ mesh = {{ asset = "{hash}" }} }}
components.Material = {{ color = [1, 1, 1] }}
components.Animator = {{ skeleton = "{hash}", clip = "c", clips = {{ c = "{hash}" }} }}

[[system]]
name = "animation"
"#
        ),
    ));
    assert_eq!(error["code"], "ASSET_NOT_FOUND", "{error}");
    assert_eq!(error["context"]["entity"], "rat", "{error}");
}

#[test]
fn a_scripts_endless_loop_is_an_error_not_a_hang() {
    let dir = scratch_dir("budget");
    std::fs::write(
        dir.join("spin.lua"),
        "function on_tick() while true do end end\n",
    )
    .unwrap();
    let error = error_of(&run(
        &dir,
        r#"
[[entity]]
name = "spinner"
components.Script = { path = "spin.lua", function = "on_tick" }
"#,
    ));
    assert_eq!(error["code"], "SCRIPT_BUDGET_EXCEEDED", "{error}");
    assert_eq!(
        error["context"]["errors"][0]["entity"], "spinner",
        "{error}"
    );
}

#[test]
fn a_scripts_print_goes_to_stderr_and_leaves_the_json_whole() {
    let dir = scratch_dir("print");
    std::fs::write(
        dir.join("chatty.lua"),
        "function on_tick() print('hello', 1) end\n",
    )
    .unwrap();
    let output = run(
        &dir,
        r#"
[[entity]]
name = "chatty"
components.Script = { path = "chatty.lua", function = "on_tick" }
"#,
    );
    assert!(output.status.success());
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["status"], "ok");
    assert!(String::from_utf8_lossy(&output.stderr).contains("hello\t1"));
}

#[test]
fn the_shipped_engine_has_no_test_only_components() {
    for name in ["Position", "Velocity", "DespawnAfter", "Fuse"] {
        let dir = scratch_dir(name);
        let scene = format!("[[entity]]\nname = \"thing\"\ncomponents.{name} = {{}}\n");
        let error = error_of(&run(&dir, &scene));
        assert_eq!(error["code"], "SCENE_UNKNOWN_COMPONENT", "{error}");
    }
}

#[test]
fn a_panic_is_an_internal_panic_in_the_envelope() {
    let dir = scratch_dir("panic");
    std::fs::write(dir.join("scene.toml"), "[[system]]\nname = \"panic\"\n").unwrap();
    let output = Command::cargo_bin("engine-testbed")
        .unwrap()
        .current_dir(&dir)
        .env_remove("RUST_BACKTRACE")
        .args(["run", "scene.toml", "--format", "json"])
        .output()
        .unwrap();
    // `error_of` parses all of stderr: the envelope and nothing else.
    let error = error_of(&output);
    assert_eq!(error["code"], "INTERNAL_PANIC", "{error}");
    assert!(error["message"].as_str().unwrap().contains("panic system"));
    assert!(error["context"]["location"].is_string(), "{error}");
}
