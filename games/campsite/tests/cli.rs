//! The campsite binary is the engine's shared CLI and MCP server over the
//! game's own registry (ADR-0029): the documented subcommands and tools load
//! the real campsite scene, game components included, and fail with the same
//! structured `{code, message, context}` errors as `engine`. No window, GPU,
//! or asset store needed — nothing here renders.

use assert_cmd::Command;
use rmcp::model::CallToolRequestParams;
use rmcp::transport::TokioChildProcess;
use rmcp::ServiceExt;
use serde_json::{json, Map, Value};

fn campsite(args: &[&str]) -> std::process::Output {
    Command::cargo_bin("campsite")
        .unwrap()
        .args(args)
        .output()
        .unwrap()
}

fn stdout_json(args: &[&str]) -> Value {
    let output = campsite(args);
    assert!(
        output.status.success(),
        "`campsite {}` failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

/// The single entity whose dump carries `component`.
fn with_component<'a>(world: &'a Value, component: &str) -> &'a Value {
    let matches: Vec<&Value> = world["entities"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["components"].get(component).is_some())
        .collect();
    assert_eq!(matches.len(), 1, "entities with {component}: {matches:?}");
    matches[0]
}

#[test]
fn inspect_defaults_to_the_campsite_scene_and_dumps_game_components() {
    let world = stdout_json(&["inspect", "--ticks", "5", "--format", "json"]);
    assert_eq!(world["tick"], 5);
    let player = with_component(&world, "FirstPerson");
    assert_eq!(player["components"]["SceneName"], "player");
    with_component(&world, "FirstPersonCamera");
    // M3's firewood: the player's progress and the HUD it drives.
    let gatherer = &player["components"]["Gatherer"];
    assert_eq!(gatherer["gathered"], 0);
    assert_eq!(gatherer["total"], 4);
    let counter = with_component(&world, "FirewoodCounter");
    assert_eq!(counter["components"]["Text"]["content"], "Firewood 0/4");
    with_component(&world, "FirewoodPrompt");
    // ...and the fire, not yet lit.
    let pit = with_component(&world, "Fire");
    assert_eq!(pit["components"]["SceneName"], "fire_pit");
    assert_eq!(pit["components"]["Fire"]["lit"], false);
    assert_eq!(pit["components"]["Fire"]["lit_tick"], Value::Null);
}

/// The day cycle shows in `inspect`: its time of day on the sun, and the
/// sky's fade in the dump's `environment`.
#[test]
fn inspect_shows_the_day_turning_to_dusk() {
    let early = stdout_json(&["inspect", "--ticks", "5", "--format", "json"]);
    let later = stdout_json(&["inspect", "--ticks", "7200", "--format", "json"]);
    let cycle = |world: &Value| with_component(world, "DayCycle")["components"].clone();
    assert_eq!(cycle(&early)["SceneName"], "sun");
    let (p0, p1) = (
        cycle(&early)["DayCycle"]["progress"].as_f64().unwrap(),
        cycle(&later)["DayCycle"]["progress"].as_f64().unwrap(),
    );
    assert!(p0 < 0.001 && (p1 - 0.5).abs() < 1e-4, "{p0} {p1}");
    let blend = |world: &Value| world["environment"]["map_blend"].as_f64().unwrap();
    assert!(blend(&early) < 1e-4, "{}", blend(&early));
    assert!((blend(&later) - 0.5f64.powf(1.5)).abs() < 1e-3);
    assert!(early["environment"]["map_b"].is_string());
}

/// Every prop is placed from `scenes/props.toml` (ADR-0035): each meshed
/// entity but the ground is a prefab instance, and the crate expands to its
/// three parts. The logs in the fire pit are there too, hidden until
/// they're gathered (ADR-0060).
#[test]
fn props_are_prefab_instances() {
    let world = stdout_json(&["inspect", "--ticks", "1", "--format", "json"]);
    let mut props = Vec::new();
    for entity in world["entities"].as_array().unwrap() {
        let components = &entity["components"];
        let name = components["SceneName"].as_str().unwrap();
        if components.get("MeshRef").is_none() || name == "ground" {
            continue;
        }
        let prefab = components["ScenePrefab"]
            .as_str()
            .unwrap_or_else(|| panic!("prop '{name}' isn't a prefab instance"));
        props.push((name, prefab));
    }
    assert_eq!(
        props,
        [
            ("fire_pit", "fire_pit"),
            ("bench", "bench"),
            ("crate/lid", "crate"),
            ("crate/body", "crate"),
            ("crate/latch", "crate"),
            ("barrel", "barrel"),
            ("boulder", "boulder"),
            ("boulder_2", "boulder"),
            ("stone", "stone"),
            ("stone_2", "stone"),
            ("firewood", "firewood"),
            ("firewood_2", "firewood"),
            ("firewood_3", "firewood"),
            ("firewood_4", "firewood"),
            ("ember_log", "ember_log"),
            ("ember_log_2", "ember_log"),
            ("ember_log_3", "ember_log"),
            ("ember_log_4", "ember_log"),
        ]
    );
}

#[test]
fn run_and_test_use_the_game_registry() {
    let scene = concat!(env!("CARGO_MANIFEST_DIR"), "/scenes/campsite.toml");
    let run = stdout_json(&["run", scene, "--ticks", "5", "--format", "json"]);
    assert_eq!(run["status"], "ok");
    with_component(&run["world"], "FirstPerson");

    let test = stdout_json(&["test", "--ticks", "5", "--format", "json"]);
    assert_eq!(test["status"], "pass");
    assert_eq!(test["source"], scene);
}

#[test]
fn errors_keep_the_structured_envelope() {
    let output = campsite(&["run", "does-not-exist.toml", "--format", "json"]);
    assert!(!output.status.success());
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["error"]["code"], "SCENE_READ_ERROR");

    let output = campsite(&["inspect", "--ticks", "0", "--format", "json"]);
    assert!(!output.status.success());
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["error"]["code"], "INVALID_TICKS");
}

fn args(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("expected a JSON object, got {other}"),
    }
}

#[tokio::test]
async fn mcp_subcommand_serves_the_tools_over_the_game_registry() {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_campsite"));
    command.arg("mcp");
    let transport = TokioChildProcess::new(command).expect("failed to spawn campsite mcp");
    let client = ().serve(transport).await.expect("MCP handshake failed");

    let info = client.peer_info().expect("no server info");
    let instructions = info.instructions.as_deref().unwrap_or_default();
    assert!(instructions.contains("campsite"), "{instructions}");

    // No scenario/scene: defaults to the game's scene, not `basic`.
    let inspect = client
        .call_tool(
            CallToolRequestParams::new("weft_inspect").with_arguments(args(json!({ "ticks": 5 }))),
        )
        .await
        .unwrap();
    assert_ne!(inspect.is_error, Some(true), "{inspect:?}");
    let world = inspect.structured_content.unwrap();
    with_component(&world, "FirstPerson");

    let scene = concat!(env!("CARGO_MANIFEST_DIR"), "/scenes/campsite.toml");
    let run = client
        .call_tool(
            CallToolRequestParams::new("weft_run")
                .with_arguments(args(json!({ "scene": scene, "ticks": 5 }))),
        )
        .await
        .unwrap();
    assert_ne!(run.is_error, Some(true), "{run:?}");
    assert_eq!(run.structured_content.unwrap()["status"], "ok");

    let bad = client
        .call_tool(
            CallToolRequestParams::new("weft_run")
                .with_arguments(args(json!({ "scene": "does-not-exist.toml" }))),
        )
        .await
        .unwrap();
    assert_eq!(bad.is_error, Some(true));
    assert_eq!(
        bad.structured_content.unwrap()["error"]["code"],
        "SCENE_READ_ERROR"
    );

    client.cancel().await.ok();
}

/// `campsite package` ships NOTES.md as the package's controls and credits
/// (ADR-0044), so every asset the manifests fetch is credited there: a
/// Poly Haven asset by its page, a Freesound sound by its source page.
#[test]
fn package_notes_credit_every_fetched_asset() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let notes_path = campsite::game().notes.expect("campsite packages its notes");
    let notes = std::fs::read_to_string(notes_path).unwrap();
    let field = |line: &str, key: &str| {
        line.strip_prefix(key)
            .map(|v| v.trim().trim_matches('"').to_string())
    };
    let polyhaven = std::fs::read_to_string(root.join("assets-src/polyhaven.toml")).unwrap();
    for id in polyhaven.lines().filter_map(|l| field(l, "id = ")) {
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
