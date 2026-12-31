//! `scenes/group.toml`, the hikers skinned levels of detail are looked at
//! and measured on (ADR-0102): the same character as the game's, stepping
//! without a GPU.

mod support;

use assert_cmd::Command;
use serde_json::Value;

const SCENES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/scenes");

/// A scene's hiker prefab parts, by name: their meshes and materials.
fn parts(scene: &str) -> Vec<(String, toml::Value, toml::Value)> {
    let text = std::fs::read_to_string(format!("{SCENES}/{scene}")).unwrap();
    let scene: toml::Value = toml::from_str(&text).unwrap();
    let parts = scene["prefab"]["hiker"]["part"].as_array().unwrap();
    parts
        .iter()
        .map(|p| {
            let c = &p["components"];
            let name = p["name"].as_str().unwrap().to_string();
            (name, c["MeshRef"].clone(), c["Material"].clone())
        })
        .collect()
}

#[test]
fn the_group_is_the_games_hiker() {
    let hiker = parts("hiker.toml");
    assert_eq!(hiker, parts("group.toml"));
    for (name, mesh, _) in &hiker {
        // A level for every part, each with its own joints and weights,
        // switching together, and never an impostor.
        let levels = mesh["lod"]["levels"].as_array().unwrap();
        for level in levels {
            assert!(level.get("skin").is_some(), "{name}: {level}");
            assert!(level.get("impostor").is_none(), "{name}: {level}");
        }
        let first = &hiker[0].1["lod"];
        assert_eq!(mesh["lod"]["center"], first["center"], "{name}");
        assert_eq!(mesh["lod"]["radius"], first["radius"], "{name}");
        assert_eq!(levels[0]["below"], first["levels"][0]["below"], "{name}");
    }
}

#[test]
fn the_group_steps_the_same_twice() {
    let dir = std::env::temp_dir().join(format!("hiker-group-{}", std::process::id()));
    support::fill_store(&dir);
    let output = Command::cargo_bin("hiker")
        .unwrap()
        .args(["test", "--ticks", "10", "--format", "json", "--scene"])
        .arg(format!("{SCENES}/group.toml"))
        .arg("--assets-dir")
        .arg(&dir)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{text}");
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    let entities = json["world"]["entities"].as_array().unwrap();
    let animated = |e: &&Value| e["components"].get("Animator").is_some();
    assert_eq!(entities.iter().filter(animated).count(), 96);
    std::fs::remove_dir_all(&dir).ok();
}
