//! The hiker binary is the engine's shared CLI and MCP server over the
//! game's registry (ADR-0029): the documented subcommands and tools load
//! the hiker's scene and fail with the same structured errors as
//! `engine`. No window or GPU needed: nothing here renders.
//!
//! Stepping the scene reads the ground's heightmap (ADR-0070) and the
//! hiker's clips from a store, so each run gets one holding the trail's
//! committed heightmap and the fixture store's skeleton and walk, walk
//! start and walk stop clips (`tests/fixtures/store`). The idle clip the
//! hiker stands in is 1.46 MB (hiker P13), too big for a fixture, so the
//! commands that step run a copy of the scene, written per test binary,
//! whose `idle` is the walk: standing, the hiker walks off, carried by
//! the clip (ADR-0088). Everything else is the real scene.

use std::path::{Path, PathBuf};

use assert_cmd::Command;
use rmcp::model::CallToolRequestParams;
use rmcp::transport::TokioChildProcess;
use rmcp::ServiceExt;
use serde_json::{json, Map, Value};

const ROOT: &str = env!("CARGO_MANIFEST_DIR");
const SCENE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/scenes/hiker.toml");
const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/store");
const IDLE: &str = "bc3a682f283acb412855e194b846d34187834330e6133ea5d183217cce8ba596";
const WALK: &str = "14e569ced992b94ed5480a6656bf25c5adb0383547ba139be5b359937a29a14d";
const SKELETON: &str = "e0aa18d348f09dd4dbde645158ab0235855b2d218daa96b0be5437fa98556d08";
const WALK_START: &str = "fd81f5f2923d586f18bae8e22bc2496d77ff26fc3d0bd67e0bdb35fbee455684";
const WALK_STOP: &str = "137ba95d734928b2f9d66dd936672bf9c1d66d3e5832b95d56cbe6a0ad532a5a";

fn scratch() -> &'static Path {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("hiker-cli-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    })
}

/// A store holding the ground's heightmap and the fixture's clips.
fn store() -> &'static str {
    static STORE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    STORE.get_or_init(|| {
        let dir = scratch().join("store");
        let store = engine_assets::AssetStore::new(&dir);
        let png = Path::new(ROOT).join("../trail/assets-src/hillside-height.png");
        engine_assets::import_heightmap(&png, &store).unwrap();
        for hash in [SKELETON, WALK, WALK_START, WALK_STOP] {
            let shard = dir.join(&hash[..2]);
            std::fs::create_dir_all(&shard).unwrap();
            std::fs::copy(
                Path::new(FIXTURE).join(&hash[..2]).join(hash),
                shard.join(hash),
            )
            .unwrap();
        }
        dir.to_str().unwrap().to_string()
    })
}

/// The scene with the Animator's `idle` clip swapped for the walk's hash,
/// its libraries by absolute path.
fn stepping_scene() -> &'static str {
    static SCENE_COPY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    SCENE_COPY.get_or_init(|| {
        let text = std::fs::read_to_string(SCENE).unwrap();
        let library = Path::new(ROOT).join("scenes/hillside.toml");
        let text = text
            .replace(
                r#"prefab_files = ["hillside.toml"]"#,
                &format!("prefab_files = [{:?}]", library.to_str().unwrap()),
            )
            .replace(&format!("idle = \"{IDLE}\""), &format!("idle = \"{WALK}\""));
        assert!(
            !text.contains(&format!("= \"{IDLE}\"")),
            "the idle is still played"
        );
        let path = scratch().join("hiker.toml");
        std::fs::write(&path, text).unwrap();
        path.to_str().unwrap().to_string()
    })
}

fn hiker(args: &[&str]) -> std::process::Output {
    Command::cargo_bin("hiker")
        .unwrap()
        .args(args)
        .output()
        .unwrap()
}

fn stdout_json(args: &[&str]) -> Value {
    let output = hiker(args);
    assert!(
        output.status.success(),
        "`hiker {}` failed: {}",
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

fn vec3(value: &Value) -> [f64; 3] {
    let v = value.as_array().unwrap();
    [0, 1, 2].map(|i| v[i].as_f64().unwrap())
}

/// The hiker is the import's three skinned parts on one skeleton with one
/// Animator (ADR-0087), on the body part, which the head and hair are
/// posed by, placed on the controller's body; the camera orbits it from
/// behind; the world is the trail's.
#[test]
fn inspect_shows_the_hiker_on_the_body_and_the_camera_behind() {
    let world = stdout_json(&[
        "inspect",
        "--scene",
        stepping_scene(),
        "--ticks",
        "5",
        "--assets-dir",
        store(),
        "--format",
        "json",
    ]);
    assert_eq!(world["tick"], 5);
    let player = &named(&world, "player")["components"];
    assert!(player.get("ThirdPerson").is_some(), "{player}");
    assert_eq!(player["ThirdPerson"]["model"], "hiker/body");
    let body = vec3(&player["Transform"]["position"]);
    let hiker = &named(&world, "hiker/body")["components"];
    assert_eq!(hiker["Locomotion"]["gait"], "idle");
    let animator = &hiker["Animator"];
    assert_eq!(animator["clip"], "idle");
    assert_eq!(animator["sampled"]["clip"], "idle");
    assert_eq!(
        animator["clips"]["idle"], WALK,
        "the copy's idle is the walk"
    );
    assert_eq!(animator["clips"].as_object().unwrap().len(), 14);
    // The clips carry the player's capsule (ADR-0088): the animator
    // leaves its motion, which the capsule is moved by.
    assert_eq!(animator["root_motion"], "controller");
    assert_eq!(player["MovedBy"]["animator"], "hiker/body");
    let motion = &hiker["RootMotion"];
    let forward = vec3(&motion["translation"]);
    let step = forward[0].hypot(forward[2]) * 60.0;
    assert!(
        (0.5..2.5).contains(&step),
        "the copy's idle walks: {motion}"
    );
    for part in ["body", "head", "hair"] {
        let c = &named(&world, &format!("hiker/{part}"))["components"];
        assert_eq!(c["ScenePrefab"], "hiker");
        assert!(c["MeshRef"]["skin"].is_string(), "{part} isn't skinned");
        if part != "body" {
            assert!(c.get("Locomotion").is_none() && c.get("Animator").is_none());
            assert_eq!(c["PosedBy"]["animator"], "hiker/body", "{part}");
            assert_eq!(c["Transform"], hiker["Transform"], "{part}");
            assert_eq!(c["JointPalette"], hiker["JointPalette"], "{part}");
        }
        let feet = vec3(&c["Transform"]["position"]);
        assert!(
            (feet[1] - (body[1] - 0.915)).abs() < 1e-4,
            "{part} at {feet:?}"
        );
    }
    let camera = &named(&world, "camera")["components"];
    assert!(camera.get("ThirdPersonCamera").is_some());
    let eye = vec3(&camera["Transform"]["position"]);
    // Behind (the view looks up the trail, toward -Z) and above.
    assert!(
        eye[2] > body[2] + 3.0 && eye[1] > body[1],
        "{eye:?} vs {body:?}"
    );
    // The trail's hillside, its sky and its sun.
    assert!(named(&world, "terrain")["components"]
        .get("Terrain")
        .is_some());
    assert!(world["environment"]["map"].is_string());
}

#[test]
fn run_and_test_use_the_game_registry() {
    let run = stdout_json(&[
        "run",
        stepping_scene(),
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
        "--scene",
        stepping_scene(),
        "--ticks",
        "30",
        "--assets-dir",
        store(),
        "--format",
        "json",
    ]);
    assert_eq!(test["status"], "pass");
}

/// Without the idle clip in the store, the real scene fails on it, with
/// the entity named: what the copy above works around.
#[test]
fn the_real_scene_needs_the_idle_clip() {
    let output = hiker(&[
        "inspect",
        "--ticks",
        "1",
        "--assets-dir",
        store(),
        "--format",
        "json",
    ]);
    assert!(!output.status.success());
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["error"]["code"], "ASSET_NOT_FOUND", "{error}");
    assert!(error["error"]["message"].as_str().unwrap().contains(IDLE));
}

#[test]
fn errors_keep_the_structured_envelope() {
    let output = hiker(&["run", "does-not-exist.toml", "--format", "json"]);
    assert!(!output.status.success());
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["error"]["code"], "SCENE_READ_ERROR");
}

/// The hiker draws at detail 0.8 unless told otherwise (ADR-XXXX): its
/// 50° camera would choose every level 1.24× further out than the trail's
/// 60°. `render` and `play` default to it, and their help says so.
#[test]
fn render_and_play_default_to_detail_0_8() {
    assert_eq!(hiker::game().detail, engine_cli::Detail::Scale(0.8));
    for sub in ["render", "play"] {
        let output = hiker(&[sub, "--help"]);
        assert!(output.status.success());
        let help = String::from_utf8_lossy(&output.stdout);
        assert!(
            help.contains("[default: 0.8]"),
            "`hiker {sub} --help`: {help}"
        );
    }
}

fn args(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("expected a JSON object, got {other}"),
    }
}

#[tokio::test]
async fn mcp_subcommand_serves_the_tools_over_the_game_registry() {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_hiker"));
    command.arg("mcp");
    let transport = TokioChildProcess::new(command).expect("failed to spawn hiker mcp");
    let client = ().serve(transport).await.expect("MCP handshake failed");
    let instructions = client
        .peer_info()
        .and_then(|i| i.instructions.clone())
        .unwrap_or_default();
    assert!(instructions.contains("hiker"), "{instructions}");
    assert!(
        instructions.contains("Default detail (weft_render's `detail` when none is given): 0.8."),
        "{instructions}"
    );

    let inspect = client
        .call_tool(
            CallToolRequestParams::new("weft_inspect").with_arguments(args(json!({
                "scene": stepping_scene(),
                "ticks": 2,
                "assets_dir": store(),
            }))),
        )
        .await
        .unwrap();
    assert_ne!(inspect.is_error, Some(true), "{inspect:?}");
    named(&inspect.structured_content.unwrap(), "hiker/body");
    client.cancel().await.ok();
}

/// The world is the trail's: the scene's libraries are links to the
/// trail's generated files, not copies (ADR-0086).
#[test]
fn the_hillside_is_the_trails() {
    let root = Path::new(ROOT);
    for (ours, trails) in [
        ("scenes/hillside.toml", "../trail/scenes/hillside.toml"),
        ("scenes/kit", "../trail/scenes/kit"),
    ] {
        let link = root.join(ours);
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink(),
            "{ours} isn't a link"
        );
        assert_eq!(
            link.canonicalize().unwrap(),
            root.join(trails).canonicalize().unwrap()
        );
    }
}

/// The fixture store holds the skeleton and the walk, walk start and walk
/// stop clips, the hashes the scene plays, and nothing else, so a
/// re-imported hiker with new hashes fails here first.
#[test]
fn the_fixture_store_holds_the_skeleton_and_the_walk() {
    let scene = std::fs::read_to_string(SCENE).unwrap();
    let mut files = 0;
    for shard in std::fs::read_dir(FIXTURE).unwrap() {
        for blob in std::fs::read_dir(shard.unwrap().path()).unwrap() {
            let name = blob.unwrap().file_name().into_string().unwrap();
            assert!(
                scene.contains(&format!("\"{name}\"")),
                "{name} isn't the scene's"
            );
            files += 1;
        }
    }
    assert_eq!(files, 4);
    assert!(scene.contains(&format!("walk = \"{WALK}\"")));
    assert!(scene.contains(&format!("walk_start = \"{WALK_START}\"")));
    assert!(scene.contains(&format!("walk_stop = \"{WALK_STOP}\"")));
    assert!(scene.contains(&format!("skeleton = \"{SKELETON}\"")));
    assert!(scene.contains(&format!("idle = \"{IDLE}\"")));
}

/// `hiker package` ships NOTES.md as the package's credits (ADR-0044): the
/// Rocketbox character with its MIT notice, and every Poly Haven asset
/// the trail's manifest fetches into the hiker's store, by its page.
#[test]
fn notes_credit_every_fetched_asset() {
    let root = Path::new(ROOT);
    let notes =
        std::fs::read_to_string(hiker::game().notes.expect("hiker packages its notes")).unwrap();
    let rocketbox = std::fs::read_to_string(root.join("assets-src/rocketbox.toml")).unwrap();
    assert!(rocketbox.contains("license = \"MIT\""));
    for needle in [
        "https://github.com/microsoft/Microsoft-Rocketbox",
        "Copyright (c) Microsoft Corporation.",
        "Permission is hereby granted, free of charge",
        "THE SOFTWARE IS PROVIDED \"AS IS\"",
    ] {
        assert!(notes.contains(needle), "NOTES.md lacks {needle:?}");
    }
    let polyhaven =
        std::fs::read_to_string(root.join("../trail/assets-src/polyhaven.toml")).unwrap();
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
