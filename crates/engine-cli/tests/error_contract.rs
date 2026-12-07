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
components.Animator = {{ skeleton = "{hash}", clip = "{hash}" }}

[[system]]
name = "animation"
"#
        ),
    ));
    assert_eq!(error["code"], "ASSET_NOT_FOUND", "{error}");
    assert_eq!(error["context"]["entity"], "rat", "{error}");
}
