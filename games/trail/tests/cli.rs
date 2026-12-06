//! The trail binary is the engine's shared CLI and MCP server over the
//! game's registry (ADR-0029): the documented subcommands and tools load
//! the real trail scene and fail with the same structured errors as
//! `engine`. No window or GPU needed: nothing here renders. The ground's
//! collider reads its heightmap from a store (ADR-0070), so each run gets
//! one holding only that, imported from `assets-src/hillside-height.png`
//! as the generator imports it.

use std::collections::BTreeMap;

use assert_cmd::Command;
use rmcp::model::CallToolRequestParams;
use rmcp::transport::TokioChildProcess;
use rmcp::ServiceExt;
use serde_json::{json, Map, Value};

const SCENE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/scenes/trail.toml");

/// A store holding the ground's heightmap, made once per test binary.
fn store() -> &'static str {
    static STORE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    STORE.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("trail-cli-store-{}", std::process::id()));
        let store = engine_assets::AssetStore::new(&dir);
        let png = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/assets-src/hillside-height.png"
        );
        engine_assets::import_heightmap(std::path::Path::new(png), &store).unwrap();
        dir.to_str().unwrap().to_string()
    })
}

fn trail(args: &[&str]) -> std::process::Output {
    Command::cargo_bin("trail")
        .unwrap()
        .args(args)
        .output()
        .unwrap()
}

fn stdout_json(args: &[&str]) -> Value {
    let output = trail(args);
    assert!(
        output.status.success(),
        "`trail {}` failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn entities(world: &Value) -> &Vec<Value> {
    world["entities"].as_array().unwrap()
}

fn named<'a>(world: &'a Value, name: &str) -> &'a Value {
    entities(world)
        .iter()
        .find(|e| e["components"]["SceneName"] == name)
        .unwrap_or_else(|| panic!("no entity '{name}'"))
}

#[test]
fn inspect_defaults_to_the_trail_and_uses_the_shared_controller() {
    let world = stdout_json(&[
        "inspect",
        "--ticks",
        "5",
        "--assets-dir",
        store(),
        "--format",
        "json",
    ]);
    assert_eq!(world["tick"], 5);
    let player = &named(&world, "player")["components"];
    assert!(player.get("FirstPerson").is_some(), "{player}");
    assert!(named(&world, "camera")["components"]
        .get("FirstPersonCamera")
        .is_some());
    // Daylight: a ground-free sky with the forest floor standing in for
    // its lower half, and one shadow-casting sun.
    assert!(world["environment"]["map"].is_string());
    assert!(world["environment"]["ground_albedo"].is_array());
    let lights: Vec<&Value> = entities(&world)
        .iter()
        .filter_map(|e| e["components"].get("Light"))
        .collect();
    assert_eq!(lights.len(), 1);
    assert_eq!(lights[0]["type"], "directional");
    assert_eq!(lights[0]["casts_shadow"], true);
}

/// The hillside is generated (assets-src/hillside.py) into one prefab
/// library, each prefab placed once: the terrain (ADR-0070), drawn and
/// solid, its layers laid by masks; the walls; and the woodland, whose
/// every mesh is a Poly Haven kit prefab.
#[test]
fn the_hillside_is_generated_prefabs_over_the_kits() {
    let world = stdout_json(&[
        "inspect",
        "--ticks",
        "1",
        "--assets-dir",
        store(),
        "--format",
        "json",
    ]);
    let mut meshes = BTreeMap::<String, usize>::new();
    let mut colliders = BTreeMap::<String, usize>::new();
    for entity in entities(&world) {
        let c = &entity["components"];
        let name = c["SceneName"].as_str().unwrap();
        if name == "player" {
            continue;
        }
        let group = name.split('/').next().unwrap().to_string();
        if c.get("Terrain").is_some() {
            *meshes.entry(name.to_string()).or_default() += 1;
        }
        if c.get("MeshRef").is_some() {
            assert!(
                c.get("Collider").is_none(),
                "{name} has a mesh and a collider"
            );
            let prefab = c["ScenePrefab"]
                .as_str()
                .unwrap_or_else(|| panic!("'{name}' isn't a prefab instance"));
            *meshes.entry(prefab.to_string()).or_default() += 1;
        }
        if c.get("Collider").is_some() {
            assert_eq!(c["RigidBody"]["body_type"], "fixed", "{name}");
            *colliders.entry(group).or_default() += 1;
        }
    }
    for prefab in [
        "terrain",
        "fir_tree_01_a_LOD0",
        "fir_tree_01_b_LOD0",
        "fir_tree_01_c_LOD0",
        "fir_sapling_a",
        "fern_02_a",
        "rock_moss_set_01_rock01",
        "rock_moss_set_02_rock07",
        "dead_tree_trunk",
        "tree_stump_01",
    ] {
        assert!(meshes.contains_key(prefab), "no {prefab}: {meshes:?}");
    }
    assert_eq!(meshes["terrain"], 1);
    // A fir is four meshes (bark, trunk, twigs, dead branches), and each
    // has one trunk collider.
    let firs: usize = (0..3)
        .map(|i| meshes[&format!("fir_tree_01_{}_LOD0", ["a", "b", "c"][i])])
        .sum();
    assert_eq!(firs, colliders["firs"] * 4);
    assert!(colliders["firs"] > 500, "{colliders:?}");
    // The ground: one terrain collider; and the four walls around it.
    assert_eq!(colliders["terrain"], 1, "{colliders:?}");
    let terrain = &named(&world, "terrain")["components"];
    assert_eq!(terrain["Collider"]["shape"]["kind"], "terrain");
    let layers = terrain["Terrain"]["layers"].as_array().unwrap();
    assert_eq!(layers.len(), 4);
    assert!(layers[1..].iter().all(|l| l["mask"].is_string()));
    assert_eq!(colliders["bounds"], 4);
}

#[test]
fn run_and_test_use_the_game_registry() {
    let run = stdout_json(&[
        "run",
        SCENE,
        "--ticks",
        "5",
        "--assets-dir",
        store(),
        "--format",
        "json",
    ]);
    assert_eq!(run["status"], "ok");
    let test = stdout_json(&[
        "test",
        "--ticks",
        "30",
        "--assets-dir",
        store(),
        "--format",
        "json",
    ]);
    assert_eq!(test["status"], "pass");
    assert_eq!(test["source"], SCENE);
}

#[test]
fn errors_keep_the_structured_envelope() {
    let output = trail(&["run", "does-not-exist.toml", "--format", "json"]);
    assert!(!output.status.success());
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["error"]["code"], "SCENE_READ_ERROR");
}

fn args(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("expected a JSON object, got {other}"),
    }
}

#[tokio::test]
async fn mcp_subcommand_serves_the_tools_over_the_game_registry() {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_trail"));
    command.arg("mcp");
    let transport = TokioChildProcess::new(command).expect("failed to spawn trail mcp");
    let client = ().serve(transport).await.expect("MCP handshake failed");
    let instructions = client
        .peer_info()
        .and_then(|i| i.instructions.clone())
        .unwrap_or_default();
    assert!(instructions.contains("trail"), "{instructions}");

    let inspect = client
        .call_tool(
            CallToolRequestParams::new("weft_inspect")
                .with_arguments(args(json!({ "ticks": 2, "assets_dir": store() }))),
        )
        .await
        .unwrap();
    assert_ne!(inspect.is_error, Some(true), "{inspect:?}");
    named(&inspect.structured_content.unwrap(), "player");
    client.cancel().await.ok();
}

/// `trail package` ships NOTES.md as the package's credits (ADR-0044), so
/// every asset the manifest fetches is credited there by its page.
#[test]
fn notes_credit_every_fetched_asset() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let notes =
        std::fs::read_to_string(trail::game().notes.expect("trail packages its notes")).unwrap();
    let polyhaven = std::fs::read_to_string(root.join("assets-src/polyhaven.toml")).unwrap();
    let ids: Vec<String> = polyhaven
        .lines()
        .filter_map(|l| l.strip_prefix("id = "))
        .map(|v| v.trim().trim_matches('"').to_string())
        .collect();
    assert!(ids.len() >= 10, "{ids:?}");
    for id in ids {
        assert!(
            notes.contains(&format!("https://polyhaven.com/a/{id})")),
            "NOTES.md doesn't credit Poly Haven's {id}"
        );
    }
}
