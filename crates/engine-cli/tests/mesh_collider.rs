//! Triangle-mesh colliders from a scene file (ADR-0121): named by the hash
//! `engine import` gives, checked when the scene loads, and packaged with
//! the scene though nothing draws them.

use std::path::PathBuf;

use assert_cmd::Command;
use serde_json::{json, Value};

const SCENE: &str = "tests/fixtures/scenes/mesh_collider.toml";
const ASSETS: [&str; 2] = ["--assets-dir", "tests/fixtures/assets"];
/// The imported box, a 1 m cube.
const BOX: &str = "d334da34b651685ed83d89c075b95722078b178df4da1228e12a9ff9b4a90225";

/// `engine <args> --format json`: stdout's JSON, or stderr's `error`.
fn engine(args: &[&str]) -> Result<Value, Value> {
    let output = Command::cargo_bin("engine")
        .unwrap()
        .args(args)
        .args(ASSETS)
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

/// A scene of its own, and its directory, removed when dropped.
struct Scene(PathBuf);

impl Scene {
    fn new(name: &str, collider: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("weft-hull-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let text = format!(
            "[[entity]]\nname = \"hull\"\ncomponents.Transform = {{}}\n\
             components.RigidBody = {{ body_type = \"fixed\" }}\n\
             components.Collider = {{ shape = {collider} }}\n\
             [[system]]\nname = \"physics\"\n"
        );
        std::fs::write(dir.join("scene.toml"), text).unwrap();
        Self(dir)
    }

    fn run(&self) -> Result<Value, Value> {
        let scene = self.0.join("scene.toml");
        engine(&["run", scene.to_str().unwrap(), "--ticks", "1"])
    }
}

impl Drop for Scene {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn bodies_meet_an_imported_mesh_as_it_is_drawn() {
    let world = engine(&["inspect", "--scene", SCENE, "--ticks", "90"]).unwrap();
    let entity = |name: &str| {
        let entities = world["entities"].as_array().unwrap();
        let found = |e: &&Value| e["components"]["SceneName"] == name;
        entities.iter().find(found).unwrap()["components"].clone()
    };
    let position = |name: &str| -> [f64; 3] {
        let of = entity(name);
        std::array::from_fn(|i| of["Transform"]["position"][i].as_f64().unwrap())
    };
    let [x, y, _] = position("crate");
    assert!((x + 2.0).abs() < 0.01 && (y - 1.25).abs() < 0.01, "{x} {y}");
    let [x, y, _] = position("ball");
    // Down the ramp and off its end.
    assert!(x > 2.0 && y < 0.2, "{x} {y}");
    assert_eq!(
        entity("deck")["Collider"]["shape"],
        json!({"kind": "mesh", "mesh": BOX})
    );
    engine(&["test", "--scene", SCENE, "--ticks", "90"]).unwrap();
}

#[test]
fn a_mesh_that_cant_be_collided_with_is_an_error() {
    let bad_hash = Scene::new("hash", "{ kind = \"mesh\", mesh = \"hull\" }");
    let error = bad_hash.run().unwrap_err();
    assert_eq!(error["code"], "SCENE_COMPONENT_ERROR", "{error}");
    let message = error["message"].as_str().unwrap();
    assert!(message.contains("isn't an asset hash"), "{error}");

    let hash = "c".repeat(64);
    let missing = Scene::new(
        "missing",
        &format!("{{ kind = \"mesh\", mesh = \"{hash}\" }}"),
    );
    let error = missing.run().unwrap_err();
    assert_eq!(error["code"], "ASSET_NOT_FOUND", "{error}");
    assert_eq!(error["context"]["entity"], "hull", "{error}");

    // `mix_demo.toml`'s clip: an asset, and not a mesh.
    let clip = "8177c945026317eac5e844ce58204a1e81037b48f8d709a5f3c4ab94cd01b917";
    let sound = Scene::new(
        "sound",
        &format!("{{ kind = \"mesh\", mesh = \"{clip}\" }}"),
    );
    let error = sound.run().unwrap_err();
    assert_eq!(error["code"], "ASSET_ENCODE_ERROR", "{error}");
    assert_eq!(error["context"]["entity"], "hull", "{error}");
}

/// A mesh only a collider names is carried, and missed when it isn't there.
#[test]
fn a_package_carries_a_mesh_only_a_collider_names() {
    let package = |scene: &Scene| {
        let (from, to) = (scene.0.join("scene.toml"), scene.0.join("pkg"));
        let (from, to) = (from.to_str().unwrap(), to.to_str().unwrap());
        engine(&["package", from, "--out", to, "--allow-debug"])
    };
    let hull = Scene::new("pkg", &format!("{{ kind = \"mesh\", mesh = \"{BOX}\" }}"));
    assert_eq!(package(&hull).unwrap()["assets"], json!([BOX]));

    let hash = "c".repeat(64);
    let missing = Scene::new("gone", &format!("{{ kind = \"mesh\", mesh = \"{hash}\" }}"));
    let error = package(&missing).unwrap_err();
    assert_eq!(error["code"], "PACKAGE_ASSET_MISSING", "{error}");
    assert_eq!(error["context"]["missing"][0]["hash"], json!(hash));
}
