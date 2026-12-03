//! The alley binary is the engine's shared CLI and MCP server over the
//! game's registry (ADR-0029): the documented subcommands and tools load
//! the real alley scene and fail with the same structured errors as
//! `engine`. No window, GPU, or asset store needed: nothing here renders.

use assert_cmd::Command;
use rmcp::model::CallToolRequestParams;
use rmcp::transport::TokioChildProcess;
use rmcp::ServiceExt;
use serde_json::{json, Map, Value};

const SCENE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/scenes/alley.toml");

fn alley(args: &[&str]) -> std::process::Output {
    Command::cargo_bin("alley")
        .unwrap()
        .args(args)
        .output()
        .unwrap()
}

fn stdout_json(args: &[&str]) -> Value {
    let output = alley(args);
    assert!(
        output.status.success(),
        "`alley {}` failed: {}",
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
fn inspect_defaults_to_the_alley_and_uses_the_shared_controller() {
    let world = stdout_json(&["inspect", "--ticks", "5", "--format", "json"]);
    assert_eq!(world["tick"], 5);
    let player = &named(&world, "player")["components"];
    assert!(player.get("FirstPerson").is_some(), "{player}");
    assert!(named(&world, "camera")["components"]
        .get("FirstPersonCamera")
        .is_some());
    // Dusk: a ground-free sky with a ground standing in for its lower half.
    assert!(world["environment"]["map"].is_string());
    assert!(world["environment"]["ground_albedo"].is_array());
}

/// Every meshed thing but the street is a prefab instance (ADR-0035): the
/// three generated walls (facades.toml) and the props (props.toml).
#[test]
fn everything_but_the_street_is_a_prefab_instance() {
    let world = stdout_json(&["inspect", "--ticks", "1", "--format", "json"]);
    let mut per_prefab = std::collections::BTreeMap::<String, usize>::new();
    for entity in entities(&world) {
        let components = &entity["components"];
        let name = components["SceneName"].as_str().unwrap();
        if components.get("MeshRef").is_none() || name == "street" {
            continue;
        }
        let prefab = components["ScenePrefab"]
            .as_str()
            .unwrap_or_else(|| panic!("'{name}' isn't a prefab instance"));
        *per_prefab.entry(prefab.to_string()).or_default() += 1;
    }
    for prefab in [
        "west_facade",
        "east_facade",
        "end_wall",
        "iron_gate",
        "roller_shutter",
        "wall_lamp",
        "pole_lamp",
        "security_light",
        "barrier",
        "covered_car",
    ] {
        assert!(
            per_prefab.contains_key(prefab),
            "no {prefab}: {per_prefab:?}"
        );
    }
    // The walls are a few hundred parts between them, one per module piece.
    assert!(per_prefab["west_facade"] > 100 && per_prefab["east_facade"] > 200);
}

/// The lamps carry their lights as prefab parts: one warm point light per
/// street lamp, a cold one at the floodlight, and the moon the only
/// shadow caster.
#[test]
fn every_lamp_has_its_light_and_only_the_moon_casts_shadows() {
    let world = stdout_json(&["inspect", "--ticks", "1", "--format", "json"]);
    let lights: Vec<(&str, &Value)> = entities(&world)
        .iter()
        .filter_map(|e| {
            let c = &e["components"];
            Some((c["SceneName"].as_str()?, c.get("Light")?))
        })
        .collect();
    let names: Vec<&str> = lights.iter().map(|(n, _)| *n).collect();
    assert_eq!(
        names,
        [
            "moon",
            "corner_lamp/light",
            "lamp_west/light",
            "lamp_east/light",
            "lamp_west_2/light",
            "lamp_east_2/light",
            "floodlight/light",
        ]
    );
    for (name, light) in &lights {
        assert_eq!(light["casts_shadow"], *name == "moon", "{name}");
        if *name != "moon" {
            assert_eq!(light["type"], "point", "{name}");
        }
    }
    // A wall lamp's light hangs at its bulb, ~3.6 m up and 0.6 m off the wall.
    let lamp = named(&world, "lamp_west/light");
    let p = &lamp["components"]["Transform"]["position"];
    let (x, y) = (p[0].as_f64().unwrap(), p[1].as_f64().unwrap());
    assert!((y - 3.574).abs() < 0.01 && (x + 2.386).abs() < 0.01, "{p}");
}

#[test]
fn run_and_test_use_the_game_registry() {
    let run = stdout_json(&["run", SCENE, "--ticks", "5", "--format", "json"]);
    assert_eq!(run["status"], "ok");
    let test = stdout_json(&["test", "--ticks", "30", "--format", "json"]);
    assert_eq!(test["status"], "pass");
    assert_eq!(test["source"], SCENE);
}

#[test]
fn errors_keep_the_structured_envelope() {
    let output = alley(&["run", "does-not-exist.toml", "--format", "json"]);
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
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_alley"));
    command.arg("mcp");
    let transport = TokioChildProcess::new(command).expect("failed to spawn alley mcp");
    let client = ().serve(transport).await.expect("MCP handshake failed");
    let instructions = client
        .peer_info()
        .and_then(|i| i.instructions.clone())
        .unwrap_or_default();
    assert!(instructions.contains("alley"), "{instructions}");

    let inspect = client
        .call_tool(
            CallToolRequestParams::new("weft_inspect").with_arguments(args(json!({ "ticks": 2 }))),
        )
        .await
        .unwrap();
    assert_ne!(inspect.is_error, Some(true), "{inspect:?}");
    named(&inspect.structured_content.unwrap(), "player");
    client.cancel().await.ok();
}

/// `alley package` ships NOTES.md as the package's credits (ADR-0044), so
/// every asset the manifests fetch is credited there: a Poly Haven asset
/// by its page, a Freesound sound by its source page.
#[test]
fn notes_credit_every_fetched_asset() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let notes =
        std::fs::read_to_string(alley::game().notes.expect("alley packages its notes")).unwrap();
    let field = |line: &str, key: &str| {
        line.strip_prefix(key)
            .map(|v| v.trim().trim_matches('"').to_string())
    };
    let polyhaven = std::fs::read_to_string(root.join("assets-src/polyhaven.toml")).unwrap();
    let ids: Vec<String> = polyhaven
        .lines()
        .filter_map(|l| field(l, "id = "))
        .collect();
    assert!(ids.len() > 10, "{ids:?}");
    for id in ids {
        assert!(
            notes.contains(&format!("https://polyhaven.com/a/{id})")),
            "NOTES.md doesn't credit Poly Haven's {id}"
        );
    }
    let audio = std::fs::read_to_string(root.join("assets-src/audio.toml")).unwrap();
    for source in audio.lines().filter_map(|l| field(l, "source = ")) {
        assert!(
            notes.contains(&format!("({source})")),
            "NOTES.md doesn't credit {source}"
        );
    }
}
