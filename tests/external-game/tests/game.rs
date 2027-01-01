//! What a game in another repository needs to hold: it builds against weft's
//! own hecs, its components and systems run, and it draws.

use engine_cli::ops::{RenderRequest, RunRequest, TestRequest};
use engine_core::hecs;

/// Only weft's hecs has change stamps (ADR-0077): with crates.io's, neither
/// this nor engine-render compiles.
#[test]
fn hecs_is_wefts_own() {
    assert!(hecs::fresh_change_stamp() < hecs::fresh_change_stamp());
}

#[test]
fn its_own_system_moves_its_own_component() {
    let run = external_game::game()
        .run_op(RunRequest {
            ticks: Some(60),
            ..Default::default()
        })
        .unwrap();
    let riser = run.world["entities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| &e["components"])
        .find(|c| c["SceneName"] == "riser")
        .unwrap();
    assert_eq!(riser["Riser"]["speed"], 1.0);
    let y = riser["Transform"]["position"][1].as_f64().unwrap();
    assert!((y - 1.0).abs() < 1e-3, "{y}");
}

#[test]
fn it_runs_the_same_twice() {
    external_game::game()
        .test_op(TestRequest::default())
        .unwrap();
}

/// Offscreen, so it needs a Vulkan driver (lavapipe will do) and no window.
#[test]
fn it_renders() {
    let to = std::env::temp_dir().join(format!("external-game-{}.png", std::process::id()));
    external_game::game()
        .render_op(RenderRequest {
            to: to.clone(),
            ticks: Some(1),
            ..Default::default()
        })
        .unwrap();
    assert!(std::fs::metadata(&to).unwrap().len() > 0);
    std::fs::remove_file(to).unwrap();
}
