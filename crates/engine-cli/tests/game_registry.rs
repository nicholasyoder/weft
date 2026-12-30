//! A game's own registry through the shared operations (ADR-0029): a
//! component and a system that only a test `Game` registers load, run, and
//! dump through the same `Game` methods every CLI command and MCP tool call,
//! and the stock `engine` binary rejects the same scene with a structured
//! error instead of silently dropping the unknown component.

use std::path::Path;

use assert_cmd::Command;
use engine_cli::registry::{dump, load, Named};
use engine_cli::{DeterminismResult, Game, SimSource};
use engine_core::scheduler::{SystemArgs, SystemError};
use engine_scene::{ComponentRegistry, SystemRegistry};
use serde::{Deserialize, Serialize};

const GAME_SCENE: &str = "tests/fixtures/scenes/game_component.toml";

#[derive(Serialize, Deserialize)]
struct Health {
    hp: u32,
}

impl Named for Health {
    const NAME: &'static str = "Health";
}

fn regen(args: &mut SystemArgs) -> Result<(), SystemError> {
    for (_, health) in args.world.query_mut::<&mut Health>() {
        health.hp += 1;
    }
    Ok(())
}

fn components() -> ComponentRegistry {
    let mut components = engine_cli::registry::components();
    components.register("Health", load::<Health>, dump::<Health>);
    components
}

fn systems() -> SystemRegistry {
    let mut systems = engine_cli::registry::systems();
    systems.register("regen", regen);
    systems
}

fn game() -> Game {
    Game::new("testgame", components, systems)
}

fn hero_hp(world: &serde_json::Value) -> u64 {
    world["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["components"]["SceneName"] == "hero")
        .expect("no 'hero' entity")["components"]["Health"]["hp"]
        .as_u64()
        .expect("Health.hp missing from the dump")
}

#[test]
fn game_component_and_system_load_run_and_dump() {
    let world = game()
        .run_and_dump(
            SimSource::Scene(GAME_SCENE.into()),
            1,
            5,
            Path::new("assets"),
        )
        .unwrap();
    assert_eq!(hero_hp(&world), 15, "{world}");
}

#[test]
fn game_scene_is_deterministic_and_snapshots_through_the_game() {
    let game = game();
    match game.verify_determinism(
        SimSource::Scene(GAME_SCENE.into()),
        7,
        3,
        Path::new("assets"),
    ) {
        Ok(world) => assert_eq!(hero_hp(&world), 13),
        Err(DeterminismResult::Error(e)) => panic!("{e:?}"),
        Err(DeterminismResult::Mismatch(_)) => panic!("nondeterministic"),
    }
    let snapshots = game
        .run_and_dump_snapshots(
            SimSource::Scene(GAME_SCENE.into()),
            1,
            4,
            2,
            Path::new("assets"),
        )
        .unwrap();
    let hps: Vec<u64> = snapshots.iter().map(hero_hp).collect();
    assert_eq!(hps, [12, 14]);
}

#[test]
fn engine_registry_rejects_the_game_scene_in_process() {
    let err = engine_cli::run_and_dump(SimSource::Scene(GAME_SCENE.into()), 1, 5).unwrap_err();
    assert_eq!(err.code, "SCENE_UNKNOWN_COMPONENT");
}

#[test]
fn stock_engine_binary_rejects_the_game_scene_with_a_structured_error() {
    for args in [
        vec!["run", GAME_SCENE],
        vec!["inspect", "--scene", GAME_SCENE],
        vec!["test", "--scene", GAME_SCENE],
    ] {
        let output = Command::cargo_bin("engine")
            .unwrap()
            .args(&args)
            .args(["--format", "json"])
            .output()
            .unwrap();
        assert!(!output.status.success(), "`engine {args:?}` succeeded");
        let stderr = String::from_utf8_lossy(&output.stderr);
        let json: serde_json::Value = serde_json::from_str(&stderr)
            .unwrap_or_else(|e| panic!("stderr was not JSON ({e}): {stderr}"));
        assert_eq!(json["error"]["code"], "SCENE_UNKNOWN_COMPONENT", "{json}");
        assert_eq!(json["error"]["context"]["component"], "Health", "{json}");
    }
}

#[test]
fn stock_engine_has_no_built_in_mcp_server() {
    let output = Command::cargo_bin("engine")
        .unwrap()
        .arg("mcp")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).starts_with("error[MCP_UNAVAILABLE]:"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A game's default detail (ADR-XXXX) is what `render_op` uses when the
/// request gives none, checked like a given one, before anything renders.
#[test]
fn a_games_default_detail_is_checked_when_render_uses_it() {
    let request = || engine_cli::RenderRequest {
        scene: Some("tests/fixtures/scenes/render_basic.toml".into()),
        to: std::env::temp_dir().join("game-detail-unused.png"),
        ..Default::default()
    };
    let bad = game().with_detail(engine_cli::Detail::Scale(0.0));
    let error = bad.render_op(request()).unwrap_err();
    assert_eq!(error.code, "RENDER_INVALID_DETAIL");
    assert_eq!(error.context, serde_json::json!({ "detail": 0.0 }));
    // A request's own detail wins over the game's, so this one is checked
    // instead, and fails on its own value.
    let error = bad
        .render_op(engine_cli::RenderRequest {
            detail: Some(engine_cli::DetailParam::parse("fast")),
            ..request()
        })
        .unwrap_err();
    assert_eq!(error.context, serde_json::json!({ "detail": "fast" }));
}
