//! Every operation through both surfaces (ADR-0081): each case is one MCP
//! tool call, run as is against an in-process `engine-mcp` server and, as
//! the matching command line, against the `engine-testbed` binary, over
//! the same game. The CLI's `--format json` output and the tool's
//! `structuredContent` must be the same JSON, success or error. The command
//! line is derived from the tool's arguments by name (`sample_rate` is
//! `--sample-rate`), so the two surfaces' parameter names are held together
//! too.
//!
//! The only differences allowed are the documented ones: the CLI's
//! `import` adds `out` (null here), and `render`'s `stats.timing` is
//! measured, so it's dropped from both.

use std::path::PathBuf;
use std::process::Command;

use rmcp::model::CallToolRequestParams;
use rmcp::ServiceExt;
use serde_json::{json, Value};

const BASIC: &str = "tests/fixtures/scenes/basic.toml";
const RENDER: &str = "tests/fixtures/scenes/render_basic.toml";
const TWO_CAMERAS: &str = "tests/fixtures/scenes/render_two_cameras.toml";
const MIX: &str = "tests/fixtures/scenes/mix_no_script.toml";
const MIX_ASSETS: &str = "tests/fixtures/assets";
const RECORDING: &str = "tests/fixtures/basic.json";
const BAD_RECORDING: &str = "tests/fixtures/recording_invalid_source.json";
const GLTF: &str = "tests/fixtures/gltf/box_textured.gltf";
const PNG: &str = "../engine-assets/tests/fixtures/CesiumLogoFlat.png";
const FIGURE: &str = "../engine-assets/tests/fixtures/figure.glb";
const WALK: &str = "tests/fixtures/recordings/walk.toml";
const KEYS: &str = "tests/fixtures/recordings/reads_key_held.json";
const SCENARIO: &str = "tests/fixtures/recordings/scenario.toml";
const UNKNOWN_KEY: &str = "tests/fixtures/recordings/unknown_key.toml";

fn scratch(name: &str) -> String {
    let dir = std::env::temp_dir().join(format!("engine-cli-parity-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name).display().to_string()
}

/// Every operation, each with a success and at least one error.
fn cases() -> Vec<(&'static str, Value)> {
    let png = scratch("render.png");
    let wav = scratch("mix.wav");
    let store = scratch("store");
    vec![
        ("weft_run", json!({ "scene": BASIC, "ticks": 5, "seed": 7 })),
        ("weft_run", json!({ "scene": BASIC })),
        ("weft_run", json!({ "scene": BASIC, "ticks": 0 })),
        ("weft_run", json!({ "scene": "does-not-exist.toml" })),
        ("weft_test", json!({ "scenario": "basic", "ticks": 10 })),
        ("weft_test", json!({ "scene": BASIC })),
        ("weft_test", json!({})),
        ("weft_test", json!({ "scenario": "does-not-exist" })),
        ("weft_test", json!({ "scenario": "basic", "ticks": 0 })),
        ("weft_inspect", json!({ "scene": BASIC, "ticks": 3 })),
        ("weft_inspect", json!({ "scenario": "basic", "seed": 9 })),
        ("weft_inspect", json!({ "recording": RECORDING })),
        ("weft_inspect", json!({ "recording": BAD_RECORDING })),
        ("weft_inspect", json!({ "scenario": "basic", "ticks": 0 })),
        ("weft_replay", json!({ "recording": RECORDING })),
        ("weft_replay", json!({ "recording": BAD_RECORDING })),
        // Recordings with input (ADR-0091), through every operation.
        ("weft_run", json!({ "recording": WALK })),
        (
            "weft_run",
            json!({ "recording": WALK, "ticks": 45, "seed": 2 }),
        ),
        ("weft_run", json!({ "recording": SCENARIO })),
        ("weft_run", json!({ "recording": "does-not-exist.toml" })),
        ("weft_test", json!({ "recording": WALK, "ticks": 50 })),
        ("weft_inspect", json!({ "recording": WALK, "ticks": 41 })),
        ("weft_inspect", json!({ "recording": UNKNOWN_KEY })),
        ("weft_replay", json!({ "recording": KEYS })),
        (
            "weft_render",
            json!({ "recording": WALK, "to": png, "width": 16, "height": 16, "ticks": 50,
                    "gpu_times": false }),
        ),
        (
            "weft_mix",
            json!({ "recording": WALK, "to": wav, "ticks": 20 }),
        ),
        (
            "weft_render",
            json!({ "scene": RENDER, "to": png, "width": 32, "height": 24, "ticks": 2,
                    "frames": 2, "moving": true, "gpu_times": false }),
        ),
        (
            "weft_render",
            json!({ "scene": RENDER, "to": png, "width": 32, "height": 24, "detail": 0.5 }),
        ),
        (
            "weft_render",
            json!({ "scene": RENDER, "to": png, "width": 32, "height": 24, "detail": "resolution" }),
        ),
        (
            "weft_render",
            json!({ "scene": RENDER, "to": png, "detail": "fast" }),
        ),
        (
            "weft_render",
            json!({ "scene": RENDER, "to": png, "detail": 0 }),
        ),
        // Alternate viewpoints (`camera`, ADR-0093): named camera, shorthand,
        // structured object, relative_to, camera-less scene, and errors.
        (
            "weft_render",
            json!({ "scene": TWO_CAMERAS, "to": png, "width": 16, "height": 16, "ticks": 1,
                    "camera": "camera-b", "gpu_times": false }),
        ),
        (
            "weft_render",
            json!({ "scene": TWO_CAMERAS, "to": png, "width": 16, "height": 16, "ticks": 1,
                    "camera": "missing-cam" }),
        ),
        (
            "weft_render",
            json!({ "scene": RENDER, "to": png, "width": 16, "height": 16, "ticks": 1,
                    "camera": "-2.5,2,4@0,0,0@45", "gpu_times": false }),
        ),
        (
            "weft_render",
            json!({ "scene": RENDER, "to": png, "width": 16, "height": 16, "ticks": 1,
                    "camera": { "position": [-2.5, 2.0, 4.0], "target": [0.0, 0.0, 0.0], "fov_y_degrees": 45.0 },
                    "gpu_times": false }),
        ),
        (
            "weft_render",
            json!({ "scene": RENDER, "to": png, "width": 16, "height": 16, "ticks": 1,
                    "camera": { "position": [0.0, 1.5, 4.0], "target": [0.0, 0.0, 0.0], "relative_to": "cube" },
                    "gpu_times": false }),
        ),
        (
            "weft_render",
            json!({ "scene": RENDER, "to": png, "width": 16, "height": 16, "ticks": 1,
                    "camera": { "position": [1.0, 1.0, 1.0], "target": [0.0, 0.0, 0.0], "relative_to": "ghost" } }),
        ),
        (
            "weft_render",
            json!({ "scene": RENDER, "to": png, "camera": "1,2@0,0,0" }),
        ),
        (
            "weft_render",
            json!({ "scene": RENDER, "to": png, "camera": { "position": [0.0, 0.0, 0.0], "target": [0.0, 0.0, 0.0] } }),
        ),
        (
            "weft_render",
            json!({ "scene": BASIC, "to": png, "width": 16, "height": 16, "ticks": 1,
                    "camera": "0,2,5@0,0,0", "gpu_times": false }),
        ),
        (
            "weft_render",
            json!({ "scene": RENDER, "to": png, "frames": 0 }),
        ),
        (
            "weft_render",
            json!({ "scene": RENDER, "to": png, "ticks": 0 }),
        ),
        // A run's frames (ADR-0129).
        (
            "weft_render",
            json!({ "scene": RENDER, "to": png, "width": 16, "height": 16, "ticks": 6,
                    "from": 2, "every": 2, "gpu_times": false }),
        ),
        (
            "weft_render",
            json!({ "scene": RENDER, "to": png, "ticks": 6, "every": 0 }),
        ),
        (
            "weft_render",
            json!({ "scene": RENDER, "to": png, "ticks": 6, "from": 7 }),
        ),
        (
            "weft_render",
            json!({ "scene": BASIC, "to": png, "ticks": 1 }),
        ),
        (
            "weft_mix",
            json!({ "scene": MIX, "to": wav, "assets_dir": MIX_ASSETS, "ticks": 10, "sample_rate": 22050 }),
        ),
        (
            "weft_mix",
            json!({ "scene": MIX, "to": wav, "sample_rate": 0 }),
        ),
        ("weft_mix", json!({ "scene": MIX, "to": wav, "ticks": 0 })),
        ("weft_import", json!({ "input": GLTF, "assets_dir": store })),
        (
            "weft_import",
            json!({ "input": GLTF, "assets_dir": store, "prefab": "box" }),
        ),
        (
            "weft_import",
            json!({ "input": GLTF, "assets_dir": store, "kit": true, "prefab": "box" }),
        ),
        (
            "weft_import",
            json!({ "input": "Cargo.toml", "assets_dir": store }),
        ),
        (
            "weft_import",
            json!({ "input": GLTF, "assets_dir": store, "like": store }),
        ),
        (
            "weft_import",
            json!({ "input": GLTF, "assets_dir": store, "like": "no/such/store" }),
        ),
        (
            "weft_import",
            json!({ "input": GLTF, "assets_dir": store, "max_texture_size": 100 }),
        ),
        (
            "weft_import",
            json!({ "input": GLTF, "assets_dir": store, "max_texture_size": 0 }),
        ),
        (
            "weft_import",
            json!({ "input": FIGURE, "assets_dir": store, "lod": true, "max_texture_size": 32 }),
        ),
        (
            "weft_import",
            json!({ "input": FIGURE, "assets_dir": store, "compress_textures": true }),
        ),
        (
            "weft_import",
            json!({ "input": PNG, "assets_dir": store, "compress_textures": true, "texture_use": "normal" }),
        ),
        (
            "weft_import",
            json!({ "input": PNG, "assets_dir": store, "texture_use": "normal" }),
        ),
    ]
}

/// The command line for a tool call: the subcommand, the positional
/// argument, then every other argument as its `--flag`.
fn command_line(tool: &str, args: &Value) -> Vec<String> {
    let subcommand = tool.strip_prefix("weft_").unwrap();
    let positional = match subcommand {
        "run" | "render" | "mix" => Some("scene"),
        "replay" => Some("recording"),
        "import" => Some("input"),
        _ => None,
    };
    let mut line = vec![subcommand.to_string()];
    let args = args.as_object().unwrap();
    if let Some(value) = positional.and_then(|key| args.get(key)) {
        line.push(value.as_str().unwrap().to_string());
    }
    for (key, value) in args {
        if Some(key.as_str()) == positional {
            continue;
        }
        let flag = format!("--{}", key.replace('_', "-"));
        match (key.as_str(), value) {
            ("gpu_times", Value::Bool(true)) => {}
            ("gpu_times", Value::Bool(false)) => line.push("--no-gpu-times".into()),
            (_, Value::Bool(true)) => line.push(flag),
            (_, Value::Bool(false)) => {}
            (_, Value::String(s)) => line.extend([flag, s.clone()]),
            (_, other) => line.extend([flag, other.to_string()]),
        }
    }
    line.extend(["--format".into(), "json".into()]);
    line
}

/// What the CLI answered: its JSON, and whether it succeeded.
fn cli(line: &[String]) -> (Value, bool) {
    let output = Command::new(env!("CARGO_BIN_EXE_engine-testbed"))
        .args(line)
        .output()
        .unwrap();
    let stream = if output.status.success() {
        &output.stdout
    } else {
        &output.stderr
    };
    // A driver may warn on stderr first (radv: "not a conformant Vulkan
    // implementation"): the answer is the JSON after it.
    let text = String::from_utf8_lossy(stream);
    let text = text
        .find("\n{")
        .filter(|_| !text.starts_with('{'))
        .map_or(&*text, |at| &text[at + 1..]);
    let json = serde_json::from_str(text)
        .unwrap_or_else(|e| panic!("{line:?} printed no JSON ({e}): {text}"));
    (json, output.status.success())
}

type Client = rmcp::service::RunningService<rmcp::RoleClient, ()>;

/// An in-process MCP server over `game`, and a client connected to it.
async fn connect(game: engine_cli::Game) -> Client {
    let (client_io, server_io) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move {
        let server = engine_mcp::WeftServer::for_game(game);
        server
            .serve(server_io)
            .await
            .unwrap()
            .waiting()
            .await
            .unwrap();
    });
    ().serve(client_io).await.unwrap()
}

/// What the tool answered: its structured content, and whether it
/// succeeded.
async fn call(client: &Client, tool: &'static str, args: &Value) -> (Value, bool) {
    let result = client
        .call_tool(
            CallToolRequestParams::new(tool).with_arguments(args.as_object().unwrap().clone()),
        )
        .await
        .unwrap();
    let ok = result.is_error != Some(true);
    (result.structured_content.unwrap(), ok)
}

/// Drops what's allowed to differ: `render`'s measured times, and the
/// CLI's own `out` on `import`.
fn comparable(tool: &str, mut json: Value) -> Value {
    if let Some(stats) = json.get_mut("stats").and_then(Value::as_object_mut) {
        stats.remove("timing");
    }
    if tool == "weft_import" {
        if let Some(object) = json.as_object_mut() {
            if let Some(out) = object.remove("out") {
                assert!(out.is_null(), "no --out was given: {out}");
            }
        }
    }
    json
}

#[tokio::test(flavor = "multi_thread")]
async fn every_operation_answers_the_same_through_the_cli_and_mcp() {
    let client = connect(engine_cli::testbed::game()).await;
    let (mut successes, mut errors) = (0, 0);
    for (tool, args) in cases() {
        let line = command_line(tool, &args);
        let (from_cli, cli_ok) = tokio::task::spawn_blocking({
            let line = line.clone();
            move || cli(&line)
        })
        .await
        .unwrap();
        let (from_mcp, mcp_ok) = call(&client, tool, &args).await;
        assert_eq!(
            cli_ok, mcp_ok,
            "{tool} {args}: cli {from_cli}, mcp {from_mcp}"
        );
        assert_eq!(
            comparable(tool, from_cli),
            comparable(tool, from_mcp),
            "{tool} {args} as `{}`",
            line.join(" ")
        );
        if mcp_ok {
            successes += 1;
        } else {
            errors += 1;
        }
    }
    assert!(
        successes >= 10 && errors >= 10,
        "{successes} ok, {errors} errors"
    );
    client.cancel().await.ok();
}

/// MCP's `scene` falls back to the game's default scene, as the CLI's
/// positional `scene` does (ADR-0081); with no default, leaving it out is
/// `INVALID_PARAMS`.
#[tokio::test(flavor = "multi_thread")]
async fn mcp_scene_defaults_to_the_games_default_scene() {
    let game = engine_cli::testbed::game().with_default_scene(RENDER);
    let client = connect(game).await;

    let (default, ok) = call(&client, "weft_run", &json!({ "ticks": 2 })).await;
    assert!(ok, "{default}");
    let (given, _) = call(&client, "weft_run", &json!({ "scene": RENDER, "ticks": 2 })).await;
    assert_eq!(default, given);
    assert_eq!(default["scene"], RENDER);

    let png = scratch("default-scene.png");
    let args = json!({ "to": png, "width": 16, "height": 16, "ticks": 1, "gpu_times": false });
    let (render, ok) = call(&client, "weft_render", &args).await;
    assert!(ok, "{render}");
    assert_eq!(render["scene"], RENDER);
    assert!(PathBuf::from(&png).exists());

    let wav = scratch("default-scene.wav");
    let (mix, ok) = call(&client, "weft_mix", &json!({ "to": wav, "ticks": 2 })).await;
    assert!(ok, "{mix}");
    assert_eq!(mix["scene"], RENDER);
    client.cancel().await.ok();

    let client = connect(engine_cli::testbed::game()).await;
    for (tool, args) in [
        ("weft_run", json!({})),
        ("weft_render", json!({ "to": png })),
        ("weft_mix", json!({ "to": wav })),
    ] {
        let (error, ok) = call(&client, tool, &args).await;
        assert!(!ok, "{tool}: {error}");
        assert_eq!(error["error"]["code"], "INVALID_PARAMS", "{tool}: {error}");
        let message = error["error"]["message"].as_str().unwrap();
        assert!(message.contains("scene"), "{tool}: {message}");
    }
    client.cancel().await.ok();
}
