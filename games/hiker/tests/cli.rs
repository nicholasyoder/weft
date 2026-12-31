//! The hiker binary is the engine's shared CLI and MCP server over the
//! game's registry (ADR-0029): the documented subcommands and tools load
//! the hiker's scene and fail with the same structured errors as
//! `engine`. No window or GPU needed: nothing here renders.
//!
//! Stepping the scene reads the ground's heightmap (ADR-0070) and the
//! hiker's clips from a store, so each run gets one holding the trail's
//! committed heightmap and the fixture store: the skeleton, every clip and
//! every mesh the scene names, quantized (`tests/fixtures/store`, ADR-0097).

mod support;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use rmcp::model::CallToolRequestParams;
use rmcp::transport::TokioChildProcess;
use rmcp::ServiceExt;
use serde_json::{json, Map, Value};

const ROOT: &str = env!("CARGO_MANIFEST_DIR");
const SCENE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/scenes/hiker.toml");
const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/store");
const IDLE: &str = "ce0c989b539dca2a7e5c2c5657f8b8a4c8785c659e33687bc6b23c80387914c6";
const SKELETON: &str = "006cad011751081809e9aaaa9210c018838ae76c9df86592dcc8419f78bb692b";

fn scratch() -> &'static Path {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("hiker-cli-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    })
}

/// A store holding what the scene's simulation reads.
fn store() -> &'static str {
    static STORE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    STORE.get_or_init(|| {
        let dir = scratch().join("store");
        support::fill_store(&dir);
        dir.to_str().unwrap().to_string()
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
        SCENE,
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
    assert_eq!(hiker["StateMachine"]["state"], "idle");
    let animator = &hiker["Animator"];
    assert_eq!(animator["clip"], "idle");
    assert_eq!(hiker["StateMachine"]["playing"][0]["state"], "idle");
    assert_eq!(animator["clips"]["idle"], IDLE);
    assert_eq!(animator["clips"].as_object().unwrap().len(), 21);
    // The clips carry the player's capsule (ADR-0088): the animator
    // leaves its motion, which the capsule is moved by.
    assert_eq!(animator["root_motion"], "controller");
    assert_eq!(player["MovedBy"]["animator"], "hiker/body");
    let motion = &hiker["RootMotion"];
    let forward = vec3(&motion["translation"]);
    let step = forward[0].hypot(forward[2]) * 60.0;
    assert!(step < 0.01, "standing, it stays put: {motion}");
    for part in ["body", "head", "hair"] {
        let c = &named(&world, &format!("hiker/{part}"))["components"];
        assert_eq!(c["ScenePrefab"], "hiker");
        assert!(c["MeshRef"]["skin"].is_string(), "{part} isn't skinned");
        if part != "body" {
            assert!(c.get("StateMachine").is_none() && c.get("Animator").is_none());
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
        "--scene",
        SCENE,
        "--ticks",
        "30",
        "--assets-dir",
        store(),
        "--format",
        "json",
    ]);
    assert_eq!(test["status"], "pass");
}

/// Without the clips in the store, the scene fails on the first it plays,
/// by hash.
#[test]
fn a_store_without_the_clips_fails_on_the_idle() {
    let bare = scratch().join("bare");
    let kept = bare.join(&SKELETON[..2]);
    std::fs::create_dir_all(&kept).unwrap();
    std::fs::copy(
        Path::new(store()).join(&SKELETON[..2]).join(SKELETON),
        kept.join(SKELETON),
    )
    .unwrap();
    let png = Path::new(ROOT).join("../trail/assets-src/hillside-height.png");
    engine_assets::import_heightmap(&png, &engine_assets::AssetStore::new(&bare)).unwrap();
    let output = hiker(&[
        "inspect",
        "--ticks",
        "1",
        "--assets-dir",
        bare.to_str().unwrap(),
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
                "scene": SCENE,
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

/// Every hash in `value`.
fn hashes(value: &toml::Value, out: &mut BTreeSet<String>) {
    match value {
        toml::Value::String(s) if s.len() == 64 => {
            out.insert(s.clone());
        }
        toml::Value::Array(a) => a.iter().for_each(|v| hashes(v, out)),
        toml::Value::Table(t) => t.values().for_each(|v| hashes(v, out)),
        _ => {}
    }
}

/// The fixture store holds the skeleton and the 21 clips the scene names,
/// each under its own hash in the quantized form (ADR-0097), and every
/// mesh, level, skin and tangent, which another Blender build may not
/// make again, and nothing else, so a re-imported hiker with new hashes
/// fails here first.
#[test]
fn the_fixture_store_holds_the_scenes_rig_and_meshes() {
    let scene = std::fs::read_to_string(SCENE).unwrap();
    let animator = &scene[scene
        .find("[prefab.hiker.components.Animator]")
        .expect("the hiker's Animator")..];
    let parsed: toml::Value = toml::from_str(&scene).unwrap();
    let mut meshes = BTreeSet::new();
    for part in parsed["prefab"]["hiker"]["part"].as_array().unwrap() {
        hashes(&part["components"]["MeshRef"], &mut meshes);
    }
    assert!(!meshes.is_empty());
    let store = engine_assets::AssetStore::new(FIXTURE);
    let scratch = engine_assets::AssetStore::new(scratch().join("fixture"));
    let (mut skeletons, mut clips) = (0, 0);
    for shard in std::fs::read_dir(FIXTURE).unwrap() {
        for blob in std::fs::read_dir(shard.unwrap().path()).unwrap() {
            let name = blob.unwrap().file_name().into_string().unwrap();
            if meshes.remove(&name) {
                assert_eq!(scratch.put(&store.get(&name).unwrap()).unwrap(), name);
                continue;
            }
            assert!(
                animator.contains(&format!("= \"{name}\"")),
                "{name} isn't the scene's"
            );
            let bytes = store.get(&name).unwrap();
            // Decoded and stored again, it's the same blob.
            let again = if name == SKELETON {
                skeletons += 1;
                engine_assets::skeleton::encode(&engine_assets::skeleton::decode(&bytes).unwrap())
            } else {
                clips += 1;
                engine_assets::animation::encode(&engine_assets::animation::decode(&bytes).unwrap())
            };
            assert_eq!(scratch.put(&again.unwrap()).unwrap(), name);
        }
    }
    assert_eq!((skeletons, clips), (1, 21));
    assert!(meshes.is_empty(), "not in the fixture store: {meshes:?}");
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
    // The sounds the scene plays: its own steps, and the trail's wind.
    let scene = std::fs::read_to_string(root.join("scenes/hiker.toml")).unwrap();
    let mut credited = 0;
    for manifest in ["assets-src/audio.toml", "../trail/assets-src/audio.toml"] {
        let manifest: toml::Value =
            toml::from_str(&std::fs::read_to_string(root.join(manifest)).unwrap()).unwrap();
        let mut source = "";
        for asset in manifest["asset"].as_array().unwrap() {
            // A clip `from` an entry above shares its download and source.
            if let Some(page) = asset.get("source") {
                source = page.as_str().unwrap();
                assert_eq!(asset["license"].as_str(), Some("CC0-1.0"));
            }
            let made = asset.get("clip").or(asset.get("loop"));
            let clip = made.unwrap_or(asset);
            let hash = clip.get("sha256").and_then(|h| h.as_str()).unwrap();
            if scene.contains(hash) {
                assert!(notes.contains(source), "NOTES.md doesn't credit {source}");
                credited += 1;
            }
        }
    }
    assert_eq!(credited, 21);
}
