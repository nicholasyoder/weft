//! Instanced scatter (ADR-0078) through the stock `engine` binary: a
//! `Scatter` dumps as a summary, not its placements; it reaches every part
//! of a prefab it places; `Grounded` settles each placement on the
//! terrain; `render` counts its cells; and every bad input fails the load
//! with a structured error.
//!
//! The terrain is the 45° ramp of `grounded.rs`: a 64 m square whose
//! height at `x` is `x + 32`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;
use serde_json::Value;

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "engine-cli-scatter-test-{}-{n}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A store in `dir` holding the ramp's heightmap, and its hash.
fn ramp_store(dir: &Path) -> (PathBuf, String) {
    let side = 65u32;
    let image = image::ImageBuffer::<image::Luma<u16>, Vec<u16>>::from_fn(side, side, |x, _| {
        image::Luma([(x * 65535 / (side - 1)) as u16])
    });
    let png = dir.join("ramp.png");
    image.save(&png).unwrap();
    let assets = dir.join("assets");
    let store = engine_assets::AssetStore::new(&assets);
    let imported = engine_assets::import_heightmap(&png, &store).unwrap();
    (assets, imported.hash)
}

fn terrain(hash: &str) -> String {
    format!(
        r#"[[entity]]
name = "ground"
components.Transform = {{}}
components.Terrain = {{ heightmap = "{hash}", size = [64.0, 64.0], height_range = [0.0, 64.0], layers = [{{}}] }}
"#
    )
}

/// `engine <command> --scene` of `scene` (written to `dir`) over `assets`:
/// stdout's JSON, or the error envelope.
fn engine(dir: &Path, assets: &Path, command: &str, scene: &str) -> Result<Value, Value> {
    let path = dir.join("scene.toml");
    std::fs::write(&path, scene).unwrap();
    let output = Command::cargo_bin("engine")
        .unwrap()
        .args([command, "--scene", path.to_str().unwrap()])
        .args(["--assets-dir", assets.to_str().unwrap()])
        .args(["--ticks", "2", "--format", "json"])
        .output()
        .unwrap();
    if output.status.success() {
        Ok(serde_json::from_slice(&output.stdout).unwrap())
    } else {
        let err: Value = serde_json::from_slice(&output.stderr)
            .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&output.stderr)));
        Err(err["error"].clone())
    }
}

fn inspect(scene: &str) -> Result<Value, Value> {
    let dir = scratch_dir();
    engine(&dir, &dir.join("assets"), "inspect", scene)
}

fn components<'a>(world: &'a Value, name: &str) -> &'a Value {
    &world["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["components"]["SceneName"] == name)
        .unwrap_or_else(|| panic!("no '{name}' in {world}"))["components"]
}

const FERNS: &str = r#"
[[entity]]
name = "ferns"
components.Transform = {}
components.MeshRef = { mesh = "cube" }
components.Material = { color = [0.4, 0.6, 0.3] }
components.Scatter = { placements = [[-3.0, 0.0, 2.0], [5.0, 1.0, -4.0, 1.5], [0.5, -2.0, 7.0, 0.25, 2.0]], cell = 16.0 }
"#;

#[test]
fn a_scatter_dumps_a_summary_not_its_placements() {
    let world = inspect(FERNS).unwrap();
    let scatter = &components(&world, "ferns")["Scatter"];
    let keys: Vec<&str> = scatter
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        ["bounds", "cell", "digest", "placements"],
        "{scatter}"
    );
    assert_eq!(scatter["placements"], 3);
    assert_eq!(scatter["cell"], 16.0);
    assert_eq!(
        scatter["bounds"]["min"],
        serde_json::json!([-3.0, -2.0, -4.0])
    );
    assert_eq!(scatter["bounds"]["max"], serde_json::json!([5.0, 1.0, 7.0]));
    assert_eq!(scatter["digest"].as_str().unwrap().len(), 16);

    // The same scene dumps the same digest; any placement's bit changes it.
    assert_eq!(inspect(FERNS).unwrap(), world);
    let moved =
        inspect(&FERNS.replace("[5.0, 1.0, -4.0, 1.5]", "[5.0, 1.0, -4.0, 1.5001]")).unwrap();
    assert_ne!(
        components(&moved, "ferns")["Scatter"]["digest"],
        scatter["digest"]
    );
}

#[test]
fn engine_test_passes_on_a_scatter() {
    let dir = scratch_dir();
    let out = engine(&dir, &dir.join("assets"), "test", FERNS).unwrap();
    assert_eq!(out["status"], "pass", "{out}");
}

/// Every part of a prefab placed by a scatter has the scatter: the parts
/// keep their own meshes and offsets, each drawn at every placement.
#[test]
fn a_scatter_reaches_every_part_of_a_prefab() {
    let scene = r#"
[[prefab.shrub.part]]
name = "stem"
components.Transform = { scale = [0.1, 1.0, 0.1] }
components.MeshRef = { mesh = "cube" }
components.Material = { color = [0.4, 0.6, 0.3] }
[[prefab.shrub.part]]
name = "crown"
components.Transform = { position = [0.0, 1.0, 0.0] }
components.MeshRef = { mesh = "sphere" }
components.Material = { color = [0.2, 0.5, 0.2] }

[[entity]]
name = "shrubs"
prefab = "shrub"
components.Transform = {}
components.Scatter = { placements = [[0.0, 0.0, 0.0], [4.0, 0.0, 4.0, 1.0]] }
"#;
    let world = inspect(scene).unwrap();
    let stem = &components(&world, "shrubs/stem")["Scatter"];
    let crown = &components(&world, "shrubs/crown")["Scatter"];
    assert_eq!(stem["placements"], 2);
    assert_eq!(stem, crown);
}

/// With `Grounded`, each placement is settled on the terrain: its height
/// becomes the ground's under it, less `sink`. The rows' heights (and the
/// entity's own `Transform`) don't matter.
#[test]
fn grounded_settles_every_placement_on_the_terrain() {
    let dir = scratch_dir();
    let (assets, hash) = ramp_store(&dir);
    let scene = format!(
        r#"{}
[[entity]]
name = "ferns"
components.Transform = {{ position = [0.0, 50.0, 0.0] }}
components.MeshRef = {{ mesh = "cube" }}
components.Material = {{ color = [0.4, 0.6, 0.3] }}
components.Scatter = {{ placements = [[-10.0, 99.0, 3.0], [10.0, -99.0, -3.0, 0.7]] }}
components.Grounded = {{ sink = 0.5 }}
"#,
        terrain(&hash)
    );
    let world = engine(&dir, &assets, "inspect", &scene).unwrap();
    let ferns = components(&world, "ferns");
    assert!(ferns.get("Grounded").is_none(), "consumed: {ferns}");
    let bounds = &ferns["Scatter"]["bounds"];
    let y = |end: &str| bounds[end][1].as_f64().unwrap();
    assert!((y("min") - 21.5).abs() < 1e-3, "{bounds}");
    assert!((y("max") - 41.5).abs() < 1e-3, "{bounds}");

    // A placement off the terrain is named by its index.
    let off = scene.replace("[10.0, -99.0, -3.0, 0.7]", "[100.0, 0.0, -3.0]");
    let err = engine(&dir, &assets, "inspect", &off).unwrap_err();
    assert_eq!(err["code"], "SCENE_GROUND_OFF_TERRAIN", "{err}");
    assert_eq!(err["context"]["entity"], "ferns");
    assert_eq!(err["context"]["placement"], 1);
}

#[test]
fn render_counts_a_scatters_cells_like_entities() {
    let dir = scratch_dir();
    let scene = format!(
        r#"
[[entity]]
name = "camera"
components.Transform = {{ position = [0.0, 12.0, 20.0] }}
components.Camera = {{ target = [0.0, 0.0, 0.0] }}

[[entity]]
name = "sun"
components.Transform = {{}}
components.Light = {{ type = "directional", direction = [-0.5, -1.0, -0.3], color = [1.0, 1.0, 1.0], intensity = 1.0, casts_shadow = true }}
{FERNS}"#
    );
    let path = dir.join("scene.toml");
    std::fs::write(&path, scene).unwrap();
    let to = dir.join("shot.png");
    let output = Command::cargo_bin("engine")
        .unwrap()
        .args([
            "render",
            path.to_str().unwrap(),
            "--to",
            to.to_str().unwrap(),
        ])
        .args(["--width", "64", "--height", "64", "--format", "json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let out: Value = serde_json::from_slice(&output.stdout).unwrap();
    let stats = &out["stats"];
    // 16 m cells on the world grid: each placement is in a cell of its own
    // (x, z of -3, 2 and 0.5, 7 are either side of x = 0).
    assert_eq!(stats["scatter_cells"], 3, "{stats}");
    assert_eq!(stats["drawables"], 3, "{stats}");
    let main = &stats["main"];
    assert_eq!(main["instances"], 3, "{main}");
}

#[test]
fn bad_placements_fail_the_load() {
    for (scatter, says) in [
        ("{ placements = [] }", "1 to"),
        (
            "{ placements = [[1.0, 2.0]] }",
            "placements[0] has 2 numbers",
        ),
        ("{ placements = [[0.0, 0.0, 0.0, 0.0, 0.0]] }", "positive"),
        ("{ placements = [[0.0, 0.0, 0.0]], cell = 0.5 }", "cell"),
        ("{ placements = [[0.0, 0.0, 0.0]], cells = 8.0 }", "cells"),
    ] {
        let scene = format!(
            r#"[[entity]]
name = "ferns"
components.Transform = {{}}
components.MeshRef = {{ mesh = "cube" }}
components.Material = {{ color = [0.4, 0.6, 0.3] }}
components.Scatter = {scatter}
"#
        );
        let err = inspect(&scene).unwrap_err();
        assert_eq!(err["code"], "SCENE_COMPONENT_ERROR", "{scatter}: {err}");
        assert_eq!(err["context"]["component"], "Scatter", "{err}");
        let message = err["message"].as_str().unwrap();
        assert!(message.contains(says), "{scatter}: {message}");
    }
}

#[test]
fn a_scatter_without_a_mesh_or_with_a_body_fails_the_load() {
    let err = inspect(
        r#"[[entity]]
name = "ferns"
components.Transform = {}
components.Scatter = { placements = [[0.0, 0.0, 0.0]] }
"#,
    )
    .unwrap_err();
    assert_eq!(err["code"], "SCENE_MISSING_COMPONENT", "{err}");
    assert_eq!(err["context"]["component"], "Scatter");
    assert_eq!(err["context"]["missing"], serde_json::json!(["MeshRef"]));

    let err = inspect(&format!(
        r#"{FERNS}components.RigidBody = {{ body_type = "fixed" }}
components.Collider = {{ shape = {{ kind = "box", half_extents = [0.5, 0.5, 0.5] }} }}
"#
    ))
    .unwrap_err();
    assert_eq!(err["code"], "SCENE_COMPONENT_CONFLICT", "{err}");
    assert_eq!(err["context"]["entity"], "ferns");
    assert_eq!(err["context"]["component"], "Scatter");
    assert_eq!(
        err["context"]["conflicts"],
        serde_json::json!(["RigidBody", "Collider"])
    );
}
