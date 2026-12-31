//! Subprocess-driven integration test: spawns the real `engine-mcp` binary
//! over stdio (not an in-process transport) and drives it with `rmcp`'s own
//! client machinery, the same "speak the real protocol to a real process"
//! posture `engine-cli/tests/watch.rs` already uses for `engine run
//! --watch`. Exercises every one of the seven tools once against a fixture
//! (reusing `engine-cli`'s own fixtures rather than duplicating them) plus
//! one deliberately bad input, turning Phase 5's own DoD — "an agent can
//! build a trivial scene, run it, inspect its state, and diagnose a
//! deliberately introduced bug using only the CLI/MCP surface" — into a
//! permanent regression test.

use rmcp::model::CallToolRequestParams;
use rmcp::transport::TokioChildProcess;
use rmcp::ServiceExt;
use serde_json::{json, Map, Value};
use tokio::process::Command;

const RUN_SCENE: &str = "../engine-cli/tests/fixtures/scenes/physics_demo.toml";
const RENDER_SCENE: &str = "../engine-cli/tests/fixtures/scenes/render_basic.toml";
// Deliberately the no-`Script` mix fixture: `Script.path` has no
// scene-relative resolution (it's resolved against the *process*'s CWD),
// so a scripted fixture would only work from `engine-cli`'s own CWD, not
// this crate's — see `games/sandbox/src/main.rs`'s doc comment for the
// same gotcha in a different caller. `engine-cli/tests/mix.rs` already
// covers the scripted one-shot path from its own CWD; this only needs to
// prove `weft_mix` itself works end-to-end.
const MIX_SCENE: &str = "../engine-cli/tests/fixtures/scenes/mix_no_script.toml";
const MIX_ASSETS_DIR: &str = "../engine-cli/tests/fixtures/assets";
const RECORDING: &str = "../engine-cli/tests/fixtures/basic.json";
const GLTF: &str = "../engine-cli/tests/fixtures/gltf/box_textured.gltf";

fn args(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("expected a JSON object, got {other}"),
    }
}

fn scratch_path(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("engine-mcp-test-{}-{name}", std::process::id()))
}

async fn connect() -> rmcp::service::RunningService<rmcp::RoleClient, ()> {
    let transport = TokioChildProcess::new(Command::new(env!("CARGO_BIN_EXE_engine-mcp")))
        .expect("failed to spawn engine-mcp");
    ().serve(transport)
        .await
        .expect("failed to complete MCP handshake with engine-mcp")
}

#[tokio::test]
async fn every_tool_succeeds_against_a_fixture() {
    let client = connect().await;

    let run = client
        .call_tool(
            CallToolRequestParams::new("weft_run")
                .with_arguments(args(json!({ "scene": RUN_SCENE, "ticks": 5 }))),
        )
        .await
        .unwrap();
    assert_ne!(run.is_error, Some(true), "weft_run: {run:?}");
    assert_eq!(run.structured_content.unwrap()["status"], "ok");

    let test = client
        .call_tool(
            CallToolRequestParams::new("weft_test")
                .with_arguments(args(json!({ "scenario": "basic" }))),
        )
        .await
        .unwrap();
    assert_ne!(test.is_error, Some(true), "weft_test: {test:?}");
    assert_eq!(test.structured_content.unwrap()["status"], "pass");

    let inspect = client
        .call_tool(
            CallToolRequestParams::new("weft_inspect")
                .with_arguments(args(json!({ "recording": RECORDING }))),
        )
        .await
        .unwrap();
    assert_ne!(inspect.is_error, Some(true), "weft_inspect: {inspect:?}");
    assert!(inspect.structured_content.unwrap()["entities"].is_array());

    let replay = client
        .call_tool(
            CallToolRequestParams::new("weft_replay")
                .with_arguments(args(json!({ "recording": RECORDING }))),
        )
        .await
        .unwrap();
    assert_ne!(replay.is_error, Some(true), "weft_replay: {replay:?}");
    // The fixture recording sets `dump_every`, so replay returns snapshots
    // rather than a single final `world`.
    assert!(replay.structured_content.unwrap()["snapshots"].is_array());

    let render_to = scratch_path("render.png");
    let render = client
        .call_tool(
            CallToolRequestParams::new("weft_render").with_arguments(args(json!({
                "scene": RENDER_SCENE,
                "to": render_to.to_str().unwrap(),
                "width": 32,
                "height": 32,
                "frames": 3,
                "moving": true,
            }))),
        )
        .await
        .unwrap();
    assert_ne!(render.is_error, Some(true), "weft_render: {render:?}");
    let render = render.structured_content.unwrap();
    assert_eq!(render["status"], "ok");
    // What the frame drew (ADR-0055), as `engine render --format json`.
    assert!(render["stats"]["main"]["draws"].as_u64().unwrap() >= 1);
    // And how long it took (ADR-0075), the same shape too.
    let timing = &render["stats"]["timing"];
    assert_eq!(timing["frames"], 3, "{timing}");
    assert_eq!(timing["measured"], 2, "{timing}");
    assert_eq!(timing["moving"], true, "{timing}");
    assert!(
        timing["cpu_ms"]["total"].as_f64().unwrap() > 0.0,
        "{timing}"
    );
    assert_eq!(
        timing["gpu_ms"].is_null(),
        timing["gpu_timestamps"].is_null()
    );
    assert!(render_to.exists(), "weft_render should have written a PNG");
    std::fs::remove_file(&render_to).ok();

    let mix_to = scratch_path("mix.wav");
    let mix = client
        .call_tool(
            CallToolRequestParams::new("weft_mix").with_arguments(args(json!({
                "scene": MIX_SCENE,
                "to": mix_to.to_str().unwrap(),
                "assets_dir": MIX_ASSETS_DIR,
                "ticks": 10,
            }))),
        )
        .await
        .unwrap();
    assert_ne!(mix.is_error, Some(true), "weft_mix: {mix:?}");
    assert_eq!(mix.structured_content.unwrap()["status"], "ok");
    assert!(mix_to.exists(), "weft_mix should have written a WAV file");
    std::fs::remove_file(&mix_to).ok();

    let import_assets_dir = scratch_path("import-assets");
    let import = client
        .call_tool(
            CallToolRequestParams::new("weft_import").with_arguments(args(json!({
                "input": GLTF,
                "assets_dir": import_assets_dir.to_str().unwrap(),
            }))),
        )
        .await
        .unwrap();
    assert_ne!(import.is_error, Some(true), "weft_import: {import:?}");
    let import_content = import.structured_content.unwrap();
    assert_eq!(import_content["status"], "ok");
    assert!(import_content["fragment"]
        .as_str()
        .unwrap()
        .contains("MeshRef"));
    // The parts by name, with bounds (ADR-0057), as the CLI's JSON has them.
    assert!(import_content["parts"][0]["bounds"]["min"].is_array());

    let kit = client
        .call_tool(
            CallToolRequestParams::new("weft_import").with_arguments(args(json!({
                "input": "../engine-assets/tests/fixtures/kit.gltf",
                "assets_dir": import_assets_dir.to_str().unwrap(),
                "kit": true,
            }))),
        )
        .await
        .unwrap();
    assert_ne!(kit.is_error, Some(true), "weft_import kit: {kit:?}");
    let kit = kit.structured_content.unwrap();
    assert_eq!(kit["parts"][1]["prefab"], "wall_window_01");
    assert_eq!(kit["parts"][1]["primitive"], "glass");
    assert!(kit["fragment"]
        .as_str()
        .unwrap()
        .contains("[[prefab.wall_window_01.part]]"));

    // Levels of detail (ADR-0068): asked for, but a 12-triangle cube is
    // too small to have any.
    let lod = client
        .call_tool(
            CallToolRequestParams::new("weft_import").with_arguments(args(json!({
                "input": "../engine-assets/tests/fixtures/kit.gltf",
                "assets_dir": import_assets_dir.to_str().unwrap(),
                "kit": true,
                "lod": true,
            }))),
        )
        .await
        .unwrap();
    assert_ne!(lod.is_error, Some(true), "weft_import lod: {lod:?}");
    let lod = lod.structured_content.unwrap();
    assert_eq!(lod["parts"][0]["triangles"], 12);
    assert!(lod["parts"][0]["lod"].is_null());

    // A texture cap (ADR-0103).
    let capped = client
        .call_tool(
            CallToolRequestParams::new("weft_import").with_arguments(args(json!({
                "input": "../engine-assets/tests/fixtures/figure.glb",
                "assets_dir": import_assets_dir.to_str().unwrap(),
                "max_texture_size": 16,
            }))),
        )
        .await
        .unwrap();
    assert_ne!(capped.is_error, Some(true), "weft_import cap: {capped:?}");
    let capped = capped.structured_content.unwrap();
    assert_eq!(capped["resized_textures"][0]["from"], json!([64, 32]));
    assert_eq!(capped["resized_textures"][0]["to"], json!([16, 8]));

    // Compressed textures (ADR-0106).
    let compressed = client
        .call_tool(
            CallToolRequestParams::new("weft_import").with_arguments(args(json!({
                "input": "../engine-assets/tests/fixtures/normal_checker.png",
                "assets_dir": import_assets_dir.to_str().unwrap(),
                "compress_textures": true,
                "texture_use": "normal",
            }))),
        )
        .await
        .unwrap();
    assert_ne!(
        compressed.is_error,
        Some(true),
        "weft_import compressed: {compressed:?}"
    );
    let compressed = compressed.structured_content.unwrap();
    assert_eq!(compressed["compressed_textures"][0]["use"], "normal");
    assert_eq!(
        compressed["compressed_textures"][0]["hash"],
        compressed["texture_hash"]
    );

    // A heightmap (ADR-0070): a terrain's heights, and a terrain to paste.
    let heightmap = client
        .call_tool(
            CallToolRequestParams::new("weft_import").with_arguments(args(json!({
                "input": "../engine-assets/tests/fixtures/heightmap.png",
                "assets_dir": import_assets_dir.to_str().unwrap(),
                "heightmap": true,
            }))),
        )
        .await
        .unwrap();
    assert_ne!(
        heightmap.is_error,
        Some(true),
        "weft_import heightmap: {heightmap:?}"
    );
    let heightmap = heightmap.structured_content.unwrap();
    assert_eq!(heightmap["heightmap_samples"], json!([17, 17]));
    assert!(heightmap["fragment"]
        .as_str()
        .unwrap()
        .contains(heightmap["heightmap_hash"].as_str().unwrap()));
    std::fs::remove_dir_all(&import_assets_dir).ok();

    client.cancel().await.ok();
}

/// Asserts `call_tool(name, arguments)` fails with the given structured
/// `error.code`, on a caller-supplied client (so callers can share one
/// connection across several assertions instead of spawning a subprocess
/// per case).
async fn assert_tool_error(
    client: &rmcp::service::RunningService<rmcp::RoleClient, ()>,
    name: &'static str,
    arguments: Value,
    expected_code: &str,
) {
    let result = client
        .call_tool(CallToolRequestParams::new(name).with_arguments(args(arguments)))
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(true), "{name}: {result:?}");
    assert_eq!(
        result.structured_content.unwrap()["error"]["code"],
        expected_code,
        "{name}"
    );
}

#[tokio::test]
async fn structured_errors_survive_the_mcp_boundary() {
    let client = connect().await;

    assert_tool_error(
        &client,
        "weft_run",
        json!({ "scene": "does-not-exist.toml" }),
        "SCENE_READ_ERROR",
    )
    .await;
    assert_tool_error(
        &client,
        "weft_test",
        json!({ "scenario": "does-not-exist" }),
        "SCENARIO_NOT_FOUND",
    )
    .await;

    // A scenario/scene pair given together conflicts the same way for any
    // tool that accepts both — `weft_test` is representative.
    assert_tool_error(
        &client,
        "weft_test",
        json!({ "scenario": "basic", "scene": RUN_SCENE }),
        "SIM_SOURCE_CONFLICT",
    )
    .await;

    // A recording given with a scenario or scene conflicts too, rather
    // than silently winning.
    assert_tool_error(
        &client,
        "weft_inspect",
        json!({ "recording": "../engine-cli/tests/fixtures/basic.json", "scenario": "basic" }),
        "SIM_SOURCE_CONFLICT",
    )
    .await;
    assert_tool_error(
        &client,
        "weft_mix",
        json!({ "scene": MIX_SCENE, "to": scratch_path("rate-0.wav").to_str().unwrap(), "sample_rate": 0 }),
        "INVALID_SAMPLE_RATE",
    )
    .await;

    // `ticks: 0` is rejected identically by every tool that accepts ticks —
    // cheap enough to check all five rather than just one representative.
    assert_tool_error(
        &client,
        "weft_run",
        json!({ "scene": RUN_SCENE, "ticks": 0 }),
        "INVALID_TICKS",
    )
    .await;
    assert_tool_error(
        &client,
        "weft_test",
        json!({ "scenario": "basic", "ticks": 0 }),
        "INVALID_TICKS",
    )
    .await;
    assert_tool_error(
        &client,
        "weft_inspect",
        json!({ "scenario": "basic", "ticks": 0 }),
        "INVALID_TICKS",
    )
    .await;
    assert_tool_error(
        &client,
        "weft_render",
        json!({ "scene": RENDER_SCENE, "to": scratch_path("invalid-ticks.png").to_str().unwrap(), "ticks": 0 }),
        "INVALID_TICKS",
    )
    .await;
    assert_tool_error(
        &client,
        "weft_render",
        json!({ "scene": RENDER_SCENE, "to": scratch_path("invalid-frames.png").to_str().unwrap(), "frames": 0 }),
        "INVALID_FRAMES",
    )
    .await;
    assert_tool_error(
        &client,
        "weft_mix",
        json!({ "scene": MIX_SCENE, "to": scratch_path("invalid-ticks.wav").to_str().unwrap(), "ticks": 0 }),
        "INVALID_TICKS",
    )
    .await;

    // One error path each for the four tools the above cases don't touch,
    // reusing fixtures `engine-cli`'s own test suite already established
    // for the same underlying errors.
    assert_tool_error(
        &client,
        "weft_replay",
        json!({ "recording": "../engine-cli/tests/fixtures/recording_invalid_source.json" }),
        "RECORDING_INVALID_SOURCE",
    )
    .await;
    // `RUN_SCENE` (physics_demo.toml) has no Camera entity — same fixture
    // `engine-cli/tests/render.rs`'s no-camera test uses.
    assert_tool_error(
        &client,
        "weft_render",
        json!({ "scene": RUN_SCENE, "to": scratch_path("no-camera.png").to_str().unwrap() }),
        "RENDER_NO_CAMERA",
    )
    .await;
    assert_tool_error(
        &client,
        "weft_mix",
        json!({ "scene": "does-not-exist.toml", "to": scratch_path("no-scene.wav").to_str().unwrap() }),
        "SCENE_READ_ERROR",
    )
    .await;
    assert_tool_error(
        &client,
        "weft_import",
        json!({ "input": "Cargo.toml", "assets_dir": scratch_path("import-unsupported").to_str().unwrap() }),
        "IMPORT_UNSUPPORTED_EXTENSION",
    )
    .await;
    assert_tool_error(
        &client,
        "weft_import",
        json!({ "input": "../engine-assets/tests/fixtures/kit.gltf", "kit": true, "prefab": "x",
                "assets_dir": scratch_path("import-conflict").to_str().unwrap() }),
        "IMPORT_INVALID_OPTIONS",
    )
    .await;
    assert_tool_error(
        &client,
        "weft_import",
        json!({ "input": "../engine-assets/tests/fixtures/kit.gltf", "max_texture_size": 0,
                "assets_dir": scratch_path("import-no-texels").to_str().unwrap() }),
        "IMPORT_INVALID_OPTIONS",
    )
    .await;

    client.cancel().await.ok();
}

/// Probes what happens when `rmcp`'s own JSON-schema deserialization
/// rejects a call *before* a tool body runs — `RenderRequest.to` is
/// required, so an empty arguments object never reaches the `render` tool
/// at all. `WeftServer::call_tool` (see its doc comment) intercepts this
/// shape and re-wraps it as a `CliError`, so it should look exactly like
/// any other tool-body failure to a caller.
#[tokio::test]
async fn missing_required_field_is_rejected_before_the_tool_body_runs() {
    let client = connect().await;

    let result = client
        .call_tool(CallToolRequestParams::new("weft_render").with_arguments(args(json!({}))))
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(true), "{result:?}");
    let error = &result.structured_content.unwrap()["error"];
    assert_eq!(error["code"], "INVALID_PARAMS");
    let message = error["message"].as_str().unwrap();
    assert!(
        message.contains("`to`"),
        "expected the rejection message to mention the missing field, got: {message}",
    );

    client.cancel().await.ok();
}

#[tokio::test]
async fn a_panicking_tool_call_answers_with_internal_panic_and_the_server_lives_on() {
    let scene = scratch_path("panic.toml");
    std::fs::write(&scene, "[[system]]\nname = \"panic\"\n").unwrap();
    let (client_io, server_io) = tokio::io::duplex(1 << 16);
    tokio::spawn(async move {
        let server = engine_mcp::WeftServer::for_game(engine_cli::testbed::game());
        server
            .serve(server_io)
            .await
            .unwrap()
            .waiting()
            .await
            .unwrap();
    });
    let client = ().serve(client_io).await.unwrap();

    for _ in 0..2 {
        let result = client
            .call_tool(
                CallToolRequestParams::new("weft_run")
                    .with_arguments(args(json!({ "scene": scene.to_str().unwrap() }))),
            )
            .await
            .unwrap();
        assert_eq!(result.is_error, Some(true));
        let error = &result.structured_content.unwrap()["error"];
        assert_eq!(error["code"], "INTERNAL_PANIC", "{error}");
    }
    client.cancel().await.unwrap();
}
