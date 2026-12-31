//! The world dump's settings resources (ADR-0041) through MCP: `weft_inspect`
//! returns the same top-level `environment`/`audio` keys `engine inspect
//! --format json` prints, a game system's write to the environment shows in
//! a game server's `weft_inspect`, and a game server's `weft_test` reports a
//! nondeterministic environment write as `"status": "fail"`.

use std::sync::atomic::{AtomicU64, Ordering};

use engine_cli::Game;
use engine_core::scheduler::{SystemArgs, SystemError};
use engine_mcp::WeftServer;
use engine_scene::SystemRegistry;
use rmcp::model::CallToolRequestParams;
use rmcp::transport::TokioChildProcess;
use rmcp::ServiceExt;
use serde_json::{json, Map, Value};

const CROSSFADE_SCENE: &str =
    "../engine-cli/tests/fixtures/scenes/render_environment_crossfade.toml";
const DUSK_HASH: &str = "f3175792e14d98c801e79c4bff041ee16541825d9557518960accddf642a0ea6";

fn args(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("expected a JSON object, got {other}"),
    }
}

async fn call(
    client: &rmcp::service::RunningService<rmcp::RoleClient, ()>,
    name: &'static str,
    arguments: Value,
) -> Value {
    let result = client
        .call_tool(CallToolRequestParams::new(name).with_arguments(args(arguments)))
        .await
        .unwrap();
    assert_ne!(result.is_error, Some(true), "{name}: {result:?}");
    result.structured_content.unwrap()
}

/// The stock `engine-mcp` binary, over a scene with an `[environment]` and
/// over a scenario without one: both dumps carry every field.
#[tokio::test]
async fn weft_inspect_dumps_the_environment_and_audio() {
    let transport = TokioChildProcess::new(tokio::process::Command::new(env!(
        "CARGO_BIN_EXE_engine-mcp"
    )))
    .unwrap();
    let client = ().serve(transport).await.unwrap();

    let world = call(
        &client,
        "weft_inspect",
        json!({ "scene": CROSSFADE_SCENE, "ticks": 1 }),
    )
    .await;
    let mut keys: Vec<&str> = world
        .as_object()
        .unwrap()
        .keys()
        .map(|k| k.as_str())
        .collect();
    keys.sort();
    assert_eq!(keys, ["audio", "entities", "environment", "seed", "tick"]);
    assert_eq!(world["environment"]["map_b"], DUSK_HASH);
    assert_eq!(world["environment"]["map_blend"], 0.5);
    assert_eq!(world["environment"]["map_b_rotation"], 45.0);
    assert_eq!(
        world["audio"],
        json!({ "master": 1.0, "music": 1.0, "sfx": 1.0 })
    );

    let world = call(
        &client,
        "weft_inspect",
        json!({ "scenario": "basic", "ticks": 1 }),
    )
    .await;
    assert!(world["environment"]["map"].is_null(), "{world}");
    assert_eq!(world["environment"].as_object().unwrap().len(), 18);
    // Distance haze (ADR-0071), off, every field present.
    assert_eq!(
        world["environment"]["haze"],
        json!({
            "density": 0.0, "height_falloff": 0.0, "base_height": 0.0,
            "start_distance": 0.0, "color": "sky", "sun_scatter": 0.0,
            "sun_anisotropy": 0.699999988079071,
        })
    );
    // Wind (ADR-0082), still, every field present.
    assert_eq!(
        world["environment"]["wind"],
        json!({ "strength": 0.0, "direction": [1.0, 0.0], "gust": 0.5,
                "gust_size": 40.0, "gust_speed": 6.0 })
    );
    // Ambient occlusion (ADR-0105), off, every field present.
    assert_eq!(
        world["environment"]["ambient_occlusion"],
        json!({ "strength": 0.0, "radius": 0.5, "quality": "medium" })
    );
    assert_eq!(world["environment"]["sun_disc_intensity"], 1.0);
    assert!(world["environment"]["ground_albedo"].is_null(), "{world}");
    assert_eq!(world["environment"]["map_blend"], 0.0);
    client.cancel().await.ok();
}

static CALLS: AtomicU64 = AtomicU64::new(0);

/// `map_blend = tick / 40`, deterministic.
fn dusk_fade(args: &mut SystemArgs) -> Result<(), SystemError> {
    args.resources
        .get_mut::<engine_core::EnvironmentSettings>()
        .unwrap()
        .map_blend = (args.tick as f32 / 40.0).min(1.0);
    Ok(())
}

/// A blend from hidden process state: differs between two runs.
fn leaky_fade(args: &mut SystemArgs) -> Result<(), SystemError> {
    let calls = CALLS.fetch_add(1, Ordering::Relaxed);
    args.resources
        .get_mut::<engine_core::EnvironmentSettings>()
        .unwrap()
        .map_blend = (calls % 7) as f32 / 8.0;
    Ok(())
}

fn game() -> Game {
    fn systems() -> SystemRegistry {
        let mut systems = engine_cli::registry::systems();
        systems.register("dusk_fade", dusk_fade);
        systems.register("leaky_fade", leaky_fade);
        systems
    }
    Game::new("world-dump-test", engine_cli::registry::components, systems)
}

/// A game's MCP server (in process, over a duplex pipe): the system's
/// blend is in `weft_inspect`, and `weft_test` fails the leaky system.
#[tokio::test]
async fn a_game_servers_inspect_and_test_see_system_written_environment() {
    let dir = std::env::temp_dir().join(format!("engine-mcp-world-dump-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let base = std::fs::read_to_string(CROSSFADE_SCENE)
        .unwrap()
        .replace("map_blend = 0.5", "map_blend = 0.0");
    let scene = |system: &str| {
        let path = dir.join(format!("{system}.toml"));
        std::fs::write(&path, format!("{base}\n[[system]]\nname = \"{system}\"\n")).unwrap();
        path.to_str().unwrap().to_string()
    };
    let fading = scene("dusk_fade");
    let leaky = scene("leaky_fade");

    let (server_io, client_io) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move {
        let server = WeftServer::for_game(game()).serve(server_io).await.unwrap();
        server.waiting().await.ok();
    });
    let client = ().serve(client_io).await.unwrap();

    let world = call(
        &client,
        "weft_inspect",
        json!({ "scene": fading, "ticks": 21 }),
    )
    .await;
    assert_eq!(world["tick"], 21);
    assert_eq!(world["environment"]["map_blend"], 0.5);

    let pass = call(&client, "weft_test", json!({ "scene": fading, "ticks": 5 })).await;
    assert_eq!(pass["status"], "pass", "{pass}");
    let fail = call(&client, "weft_test", json!({ "scene": leaky, "ticks": 5 })).await;
    assert_eq!(fail["status"], "fail");
    assert_eq!(fail["run_a"]["entities"], fail["run_b"]["entities"]);
    assert_ne!(
        fail["run_a"]["environment"]["map_blend"],
        fail["run_b"]["environment"]["map_blend"]
    );

    client.cancel().await.ok();
    std::fs::remove_dir_all(&dir).ok();
}
