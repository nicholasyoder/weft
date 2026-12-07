//! A visibility switch for drawables (ADR-0060), through the stock
//! `engine` binary: scripts hide a key and show a curtain by writing
//! `MeshRef.visible`, the dump shows it, a hidden mesh draws nothing (its
//! shadow included) while keeping its `MeshRef`, and the run is
//! deterministic.

use assert_cmd::Command;
use serde_json::Value;

const SCENE: &str = "tests/fixtures/scenes/visibility.toml";

/// `engine <args> --format json`'s stdout JSON.
fn engine(args: &[&str]) -> Value {
    let output = Command::cargo_bin("engine")
        .unwrap()
        .args(args)
        .args(["--format", "json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

/// Each mesh's `MeshRef.visible`, by name, at `ticks`.
fn visible(ticks: u64) -> Vec<(String, bool)> {
    let world = engine(&["inspect", "--scene", SCENE, "--ticks", &ticks.to_string()]);
    world["entities"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| {
            let c = &e["components"];
            let visible = c["MeshRef"]["visible"].as_bool()?;
            Some((c["SceneName"].as_str().unwrap().to_string(), visible))
        })
        .collect()
}

#[test]
fn scripts_hide_and_show_meshes_and_the_dump_shows_it() {
    let names = |v: &[(&str, bool)]| -> Vec<(String, bool)> {
        v.iter().map(|&(n, b)| (n.to_string(), b)).collect()
    };
    // A script's write in tick N (0-based, ADR-0073) shows in the dump
    // after N + 1 ticks.
    assert_eq!(
        visible(30),
        names(&[("ground", true), ("key", true), ("curtain", false)])
    );
    assert_eq!(
        visible(31),
        names(&[("ground", true), ("key", false), ("curtain", false)])
    );
    assert_eq!(
        visible(61),
        names(&[("ground", true), ("key", false), ("curtain", true)])
    );
}

#[test]
fn a_hidden_mesh_draws_nothing_and_casts_no_shadow() {
    let dir = std::env::temp_dir().join(format!("engine-cli-visibility-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let stats = |ticks: u64| {
        let to = dir.join(format!("{ticks}.png"));
        let out = engine(&[
            "render",
            SCENE,
            "--ticks",
            &ticks.to_string(),
            "--to",
            to.to_str().unwrap(),
            "--width",
            "64",
            "--height",
            "64",
        ]);
        out["stats"].clone()
    };
    // The ground and the key, then the ground alone, then the ground and
    // the curtain. Every mesh keeps its MeshRef, so `drawables` stays 3.
    for (ticks, shown) in [(10, 2), (40, 1), (70, 2)] {
        let s = stats(ticks);
        assert_eq!(s["drawables"], 3, "tick {ticks}");
        let main = &s["main"];
        let candidates = main["instances"].as_u64().unwrap() + main["culled"].as_u64().unwrap();
        assert_eq!(candidates, shown, "tick {ticks}: {main}");
        // The sun's four cascades draw each visible caster at most once.
        let shadow = &s["shadow"];
        let casters = shadow["instances"].as_u64().unwrap() + shadow["culled"].as_u64().unwrap();
        assert_eq!(casters, 4 * shown, "tick {ticks}: {shadow}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn hiding_and_showing_is_deterministic() {
    let out = engine(&["test", "--scene", SCENE, "--ticks", "90"]);
    assert_eq!(out["status"], "pass");
}
