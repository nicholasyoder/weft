//! ADR-0064: an entity with a component that does nothing without others it
//! lacks fails the load with `SCENE_MISSING_COMPONENT`, instead of being
//! skipped by the system that needed them (alley P51: a prefab instance of
//! collider-only parts, placed without a `Transform`, let the player walk
//! through the yard's walls without a word).

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;
use serde_json::Value;

fn scratch() -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    std::env::temp_dir().join(format!(
        "engine-cli-missing-components-{}-{}.toml",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

/// Runs `engine inspect` on `toml`, returning `Ok(dump)` or `Err(error)`.
fn inspect(toml: &str) -> Result<Value, Value> {
    let path = scratch();
    std::fs::write(&path, toml).unwrap();
    let output = Command::cargo_bin("engine")
        .unwrap()
        .args(["inspect", "--scene", path.to_str().unwrap(), "--ticks", "2"])
        .args(["--format", "json"])
        .output()
        .unwrap();
    std::fs::remove_file(&path).ok();
    if output.status.success() {
        Ok(serde_json::from_slice(&output.stdout).unwrap())
    } else {
        Err(serde_json::from_slice::<Value>(&output.stderr).unwrap()["error"].clone())
    }
}

/// The yard's walls as they were: collider-only parts, in world
/// coordinates, in a prefab placed without a `Transform`.
const YARD: &str = r#"
[[prefab.yard_solids.part]]
name = "west"
components.RigidBody = { body_type = "fixed" }
components.Collider = { shape = { kind = "box", half_extents = [0.3, 1.5, 4.8] }, offset = [-12.2, 1.5, -25.5] }

[[prefab.yard_solids.part]]
name = "back"
components.RigidBody = { body_type = "fixed" }
components.Collider = { shape = { kind = "box", half_extents = [12.5, 1.5, 0.3] }, offset = [0.0, 1.5, -30.2] }

[[entity]]
name = "yard_solids"
prefab = "yard_solids"
"#;

#[test]
fn a_body_placed_without_a_transform_fails_the_load() {
    let error = inspect(&format!("{YARD}\n[[system]]\nname = \"physics\"\n")).unwrap_err();
    assert_eq!(error["code"], "SCENE_MISSING_COMPONENT", "{error}");
    let context = &error["context"];
    assert_eq!(context["entity"], "yard_solids/west");
    assert_eq!(context["prefab"], "yard_solids");
    assert_eq!(context["component"], "RigidBody");
    assert_eq!(context["missing"], serde_json::json!(["Transform"]));
    let message = error["message"].as_str().unwrap();
    assert!(
        message.contains("has RigidBody but no Transform")
            && message.contains("components.Transform = {}"),
        "{message}"
    );
}

/// The fix the message suggests: the instance placed at the origin, which
/// registers both walls with physics.
#[test]
fn the_instance_placed_at_the_origin_loads() {
    let scene = YARD.replace(
        "prefab = \"yard_solids\"\n",
        "prefab = \"yard_solids\"\ncomponents.Transform = {}\n",
    );
    let dump = inspect(&format!("{scene}\n[[system]]\nname = \"physics\"\n")).unwrap();
    let names: Vec<&str> = dump["entities"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["components"]["Transform"].is_object())
        .map(|e| e["components"]["SceneName"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["yard_solids/west", "yard_solids/back"]);
}

/// Every built-in that does nothing without its companions, and what it
/// needs: the entity names the component, and `missing` lists every absent
/// companion, in declaration order.
#[test]
fn each_built_in_names_what_it_is_missing() {
    let cases: &[(&str, &str, &[&str])] = &[
        (
            "components.RigidBody = { body_type = \"fixed\" }",
            "RigidBody",
            &["Transform", "Collider"],
        ),
        (
            "components.Transform = {}\ncomponents.Collider = { shape = { kind = \"sphere\", radius = 0.5 } }",
            "Collider",
            &["RigidBody"],
        ),
        (
            "components.Transform = {}\ncomponents.MeshRef = { mesh = \"cube\" }",
            "MeshRef",
            &["Material"],
        ),
        (
            "components.MeshRef = { mesh = \"cube\" }\ncomponents.Material = { color = [1, 1, 1] }",
            "MeshRef",
            &["Transform"],
        ),
        (
            "components.Camera = { target = [0, 0, 0] }",
            "Camera",
            &["Transform"],
        ),
        (
            "components.Light = { type = \"directional\", direction = [0, -1, 0], color = [1, 1, 1], intensity = 1.0 }",
            "Light",
            &["Transform"],
        ),
        (
            "components.FirstPersonCamera = {}",
            "FirstPersonCamera",
            &["Transform", "Camera"],
        ),
        (
            "components.Transform = {}\ncomponents.FirstPerson = {}",
            "FirstPerson",
            &["RigidBody", "Collider"],
        ),
    ];
    for (components, component, missing) in cases {
        let error = inspect(&format!("[[entity]]\nname = \"thing\"\n{components}\n")).unwrap_err();
        assert_eq!(error["code"], "SCENE_MISSING_COMPONENT", "{error}");
        assert_eq!(error["context"]["entity"], "thing", "{error}");
        assert_eq!(error["context"]["component"], *component, "{error}");
        assert_eq!(
            error["context"]["missing"],
            serde_json::json!(missing),
            "{error}"
        );
        assert!(error["context"].get("prefab").is_none(), "{error}");
        assert!(
            !error["message"]
                .as_str()
                .unwrap()
                .contains("give the instance"),
            "only a prefab's entity gets the placement hint: {error}"
        );
    }
}

/// A bad value is reported before a missing companion: the component error
/// says more about what to fix.
#[test]
fn a_bad_value_is_reported_before_a_missing_companion() {
    let error = inspect(
        "[[entity]]\nname = \"thing\"\ncomponents.MeshRef = { mesh = \"cube\", bogus = 1 }\n",
    )
    .unwrap_err();
    assert_eq!(error["code"], "SCENE_COMPONENT_ERROR", "{error}");
}

/// Complete on their own: a `Material` (a prefab's shared one reaches its
/// collider-only parts), a `Transform`, and a looping `AudioSource`.
#[test]
fn components_complete_on_their_own_still_load() {
    inspect(
        "[[entity]]\nname = \"a\"\ncomponents.Material = { color = [1, 1, 1] }\n\n\
         [[entity]]\nname = \"b\"\ncomponents.Transform = {}\n\n\
         [[entity]]\nname = \"c\"\ncomponents.AudioSource = { clip = \"8177c945026317eac5e844ce58204a1e81037b48f8d709a5f3c4ab94cd01b917\" }\n",
    )
    .unwrap();
}
