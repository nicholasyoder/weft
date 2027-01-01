//! Live component edits (ADR-0080), through the stock `engine` binary:
//! a script returning part of a component merges it over the current
//! one, physics rebuilds a collider whose fields changed, an audio source
//! set not playing stops, and a write that would leave an entity without
//! what its components need fails the tick.

use assert_cmd::Command;
use serde_json::Value;

const SCENE: &str = "tests/fixtures/scenes/live_edits.toml";
const ASSETS_DIR: &str = "tests/fixtures/assets";

/// `engine <args> --format json`: the stdout JSON on success, the
/// `error` object from stderr on failure.
fn engine(args: &[&str]) -> Result<Value, Value> {
    let output = Command::cargo_bin("engine")
        .unwrap()
        .args(args)
        .args(["--format", "json"])
        .output()
        .unwrap();
    if output.status.success() {
        Ok(serde_json::from_slice(&output.stdout).unwrap())
    } else {
        let error: Value = serde_json::from_slice(&output.stderr).unwrap();
        Err(error["error"].clone())
    }
}

fn inspect(ticks: u32) -> Value {
    let ticks = ticks.to_string();
    engine(&[
        "inspect",
        "--scene",
        SCENE,
        "--assets-dir",
        ASSETS_DIR,
        "--ticks",
        &ticks,
    ])
    .unwrap()
}

fn components<'a>(world: &'a Value, name: &str) -> &'a Value {
    &world["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["components"]["SceneName"] == name)
        .unwrap_or_else(|| panic!("no entity '{name}'"))["components"]
}

fn vec(value: &Value) -> Vec<f64> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect()
}

#[test]
fn a_partial_transform_keeps_the_fields_it_leaves_out() {
    let world = inspect(10);
    let transform = &components(&world, "marker")["Transform"];
    assert_eq!(vec(&transform["position"]), [f64::from(0.9f32), 0.0, 0.0]);
    assert_eq!(
        vec(&transform["rotation"]),
        [0.0, f64::from(0.38268343f32), 0.0, f64::from(0.9238795f32)]
    );
    assert_eq!(vec(&transform["scale"]), [2.0, 2.0, 2.0]);
}

#[test]
fn a_trapdoor_made_a_sensor_drops_the_crate_and_keeps_its_other_fields() {
    let before = inspect(30);
    let crate_y = vec(&components(&before, "crate")["Transform"]["position"])[1];
    assert!((crate_y - 0.6).abs() < 0.01, "the crate rests: {crate_y}");

    let after = inspect(90);
    let trapdoor = &components(&after, "trapdoor")["Collider"];
    assert_eq!(trapdoor["sensor"], true);
    assert_eq!(trapdoor["friction"].as_f64().unwrap(), f64::from(0.8f32));
    assert_eq!(trapdoor["shape"]["kind"], "box");
    let crate_y = vec(&components(&after, "crate")["Transform"]["position"])[1];
    assert!(crate_y < -2.0, "the crate fell through: {crate_y}");
}

#[test]
fn a_source_switched_off_stops_being_heard() {
    let before = inspect(30);
    let hum = components(&before, "hum");
    assert!(hum["AudioHeard"].is_object(), "heard before: {hum}");

    let after = inspect(40);
    let hum = components(&after, "hum");
    assert_eq!(hum["AudioSource"]["playing"], false);
    assert_eq!(hum["AudioSource"]["volume"].as_f64().unwrap(), 0.5);
    assert!(hum.get("AudioHeard").is_none(), "not heard after: {hum}");
}

#[test]
fn the_live_edits_are_deterministic() {
    engine(&[
        "test",
        "--scene",
        SCENE,
        "--assets-dir",
        ASSETS_DIR,
        "--ticks",
        "90",
    ])
    .unwrap();
}

#[test]
fn a_script_leaving_a_mesh_without_a_material_fails_the_tick() {
    let error = engine(&[
        "run",
        "tests/fixtures/scenes/script_missing_component.toml",
        "--ticks",
        "1",
    ])
    .unwrap_err();
    assert_eq!(error["code"], "SCRIPT_MISSING_COMPONENT", "{error}");
    assert_eq!(error["context"]["tick"], 0);
    let failure = &error["context"]["errors"][0];
    assert_eq!(failure["entity"], "prop");
    assert!(
        failure["message"]
            .as_str()
            .unwrap()
            .contains("with a MeshRef but no Material"),
        "{error}"
    );
}

/// A script's write merges its fields over the component's dump and loads
/// the result (ADR-0080), so every component a scene can hold must load
/// back from its own dump unchanged, except those written whole. Checked
/// on every fixture scene that loads.
#[test]
fn every_component_loads_back_from_its_own_dump() {
    let components = engine_cli::registry::components();
    let systems = engine_cli::registry::systems();
    let mut checked = std::collections::BTreeSet::new();
    let mut scenes: Vec<_> = std::fs::read_dir("tests/fixtures/scenes")
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "toml"))
        .collect();
    scenes.sort();
    for scene in scenes {
        let Ok((sim, dumpers)) = engine_scene::load(&scene, 1, &components, &systems) else {
            continue;
        };
        for entity_ref in sim.world.iter() {
            for dumper in &dumpers {
                let Some((name, dumped)) = dumper(&entity_ref) else {
                    continue;
                };
                let Some(loader) = components.loader(name) else {
                    continue;
                };
                if components.is_written_whole(name) {
                    continue;
                }
                let mut builder = hecs::EntityBuilder::new();
                loader(dumped.clone(), &mut builder).unwrap_or_else(|e| {
                    panic!(
                        "{}: {name} doesn't load from its dump {dumped}: {e}",
                        scene.display()
                    )
                });
                let mut world = hecs::World::new();
                let entity = world.spawn(builder.build());
                let again = dumper(&world.entity(entity).unwrap()).unwrap().1;
                assert_eq!(again, dumped, "{}: {name}", scene.display());
                checked.insert(name);
            }
        }
    }
    // The fixtures' terrains are written by their tests, and its mesh colliders' meshes, so these
    // are checked from a written value: load it, dump, and the dump loads back.
    let hash = "0".repeat(64);
    let written = [
        (
            "Terrain",
            serde_json::json!({
                "heightmap": hash, "size": [32.0, 40.0], "height_range": [-1.0, 5.0],
                "layers": [{"texture": hash, "tile": 1.5},
                           {"texture": hash, "mask": hash, "height_blend": 0.7}],
            }),
        ),
        (
            "Grounded",
            serde_json::json!({"feet": [[0.5, 0.1, -0.5]], "sink": 0.03, "align": 0.5}),
        ),
        (
            "Collider",
            serde_json::json!({"shape": {"kind": "mesh", "mesh": hash}}),
        ),
    ];
    for (name, value) in written {
        let loader = components.loader(name).unwrap();
        let mut builder = hecs::EntityBuilder::new();
        loader(value, &mut builder).unwrap();
        let mut world = hecs::World::new();
        let entity = world.spawn(builder.build());
        let (sim, dumpers) = engine_scene::load(
            std::path::Path::new("tests/fixtures/scenes/live_edits.toml"),
            1,
            &components,
            &systems,
        )
        .unwrap();
        drop(sim);
        let dump = |world: &hecs::World, entity| {
            dumpers
                .iter()
                .find_map(|d| d(&world.entity(entity).unwrap()).filter(|(n, _)| *n == name))
                .unwrap()
                .1
        };
        let dumped = dump(&world, entity);
        let mut builder = hecs::EntityBuilder::new();
        loader(dumped.clone(), &mut builder).unwrap();
        let again = world.spawn(builder.build());
        assert_eq!(dump(&world, again), dumped, "{name}");
        checked.insert(name);
    }
    for name in [
        "Transform",
        "RigidBody",
        "Collider",
        "AudioSource",
        "MeshRef",
        "Material",
        "Terrain",
        "Grounded",
    ] {
        assert!(
            checked.contains(name),
            "no fixture scene has a {name}: {checked:?}"
        );
    }
}
