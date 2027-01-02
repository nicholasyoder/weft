use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use engine_core::inspect::sim_to_json;
use engine_core::scheduler::{SystemArgs, SystemError};
use engine_scene::{ComponentRegistry, SystemRegistry};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct Position {
    x: f32,
    y: f32,
}

fn load_position(
    v: serde_json::Value,
    b: &mut hecs::EntityBuilder,
) -> Result<(), serde_json::Error> {
    b.add(serde_json::from_value::<Position>(v)?);
    Ok(())
}

fn dump_position(e: &hecs::EntityRef) -> Option<(&'static str, serde_json::Value)> {
    e.get::<&Position>()
        .map(|p| ("Position", serde_json::to_value(&*p).unwrap()))
}

fn nudge(args: &mut SystemArgs) -> Result<(), SystemError> {
    for (_e, pos) in args.world.query::<&mut Position>().iter() {
        pos.x += 1.0;
    }
    Ok(())
}

fn registries() -> (ComponentRegistry, SystemRegistry) {
    let mut components = ComponentRegistry::new();
    components.register("Position", load_position, dump_position);
    let mut systems = SystemRegistry::new();
    systems.register("nudge", nudge);
    (components, systems)
}

/// Writes `contents` to a uniquely-named scratch file and returns its path.
/// Left on disk in the OS temp dir rather than cleaned up — these are tiny
/// text fixtures, not worth RAII ceremony for a test helper.
fn write_fixture(contents: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let path =
        std::env::temp_dir().join(format!("engine-scene-test-{}-{n}.toml", std::process::id()));
    std::fs::write(&path, contents).unwrap();
    path
}

#[test]
fn loads_entities_in_file_order_and_runs_systems() {
    let path = write_fixture(
        r#"
        [[entity]]
        name = "a"
        [entity.components.Position]
        x = 0.0
        y = 0.0

        [[entity]]
        name = "b"
        [entity.components.Position]
        x = 10.0
        y = 0.0

        [[system]]
        name = "nudge"
        "#,
    );
    let (components, systems) = registries();
    let (mut sim, dumpers) = engine_scene::load(&path, 1, &components, &systems).unwrap();
    sim.run(1).unwrap();

    let json = sim_to_json(&sim, 1, &dumpers);
    let entities = json["entities"].as_array().unwrap();
    assert_eq!(entities.len(), 2);
    assert_eq!(entities[0]["components"]["SceneName"], "a");
    assert_eq!(entities[0]["components"]["Position"]["x"], 1.0);
    assert_eq!(entities[1]["components"]["SceneName"], "b");
    assert_eq!(entities[1]["components"]["Position"]["x"], 11.0);
}

#[test]
fn meta_dt_defaults_to_sixtieth_of_a_second() {
    let path = write_fixture("");
    let (components, systems) = registries();
    let (sim, _) = engine_scene::load(&path, 1, &components, &systems).unwrap();
    assert_eq!(sim.dt, 1.0 / 60.0);
}

#[test]
fn meta_dt_must_be_finite_and_positive() {
    let (components, systems) = registries();
    for dt in ["0.0", "-0.016", "inf", "nan"] {
        let path = write_fixture(&format!("[meta]\ndt = {dt}\n"));
        let err = engine_scene::load(&path, 1, &components, &systems)
            .err()
            .unwrap_or_else(|| panic!("dt = {dt} should fail to load"));
        assert_eq!(err.code(), "SCENE_PARSE_ERROR", "dt = {dt}");
        assert!(err.to_string().contains("dt"), "dt = {dt}: {err}");
    }
    let path = write_fixture("[meta]\ndt = 0.02\n");
    let (sim, _) = engine_scene::load(&path, 1, &components, &systems).unwrap();
    assert_eq!(sim.dt, 0.02);
}

#[test]
fn unknown_component_is_a_structured_error_not_a_panic() {
    let path = write_fixture(
        r#"
        [[entity]]
        name = "a"
        [entity.components.NoSuchComponent]
        x = 0.0
        "#,
    );
    let (components, systems) = registries();
    let err = match engine_scene::load(&path, 1, &components, &systems) {
        Err(e) => e,
        Ok(_) => panic!("expected an error"),
    };
    assert_eq!(err.code(), "SCENE_UNKNOWN_COMPONENT");
}

#[test]
fn unknown_system_is_a_structured_error_not_a_panic() {
    let path = write_fixture(
        r#"
        [[system]]
        name = "no-such-system"
        "#,
    );
    let (components, systems) = registries();
    let err = match engine_scene::load(&path, 1, &components, &systems) {
        Err(e) => e,
        Ok(_) => panic!("expected an error"),
    };
    assert_eq!(err.code(), "SCENE_UNKNOWN_SYSTEM");
}

#[test]
fn audio_table_loads_ambience_and_reverb_and_rejects_bad_ranges() {
    let dir = std::env::temp_dir().join(format!("weft-scene-audio-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let ok_path = dir.join("ok.toml");
    std::fs::write(
        &ok_path,
        r#"
[audio]
master = 0.8
music = 0.5
sfx = 0.9
ambience = 0.7
reverb = 0.25
reverb_room = 0.6
reverb_damping = 0.4
"#,
    )
    .unwrap();
    let (sim, _) = engine_scene::load(
        &ok_path,
        1,
        &ComponentRegistry::new(),
        &SystemRegistry::new(),
    )
    .unwrap();
    let audio = sim.resources.get::<engine_core::AudioSettings>().unwrap();
    assert_eq!(audio.ambience, 0.7);
    assert_eq!(audio.reverb, 0.25);
    assert_eq!(audio.reverb_room, 0.6);
    assert_eq!(audio.reverb_damping, 0.4);
    assert_eq!(audio.reverb_settings(), Some((0.25, 0.6, 0.4)));

    let bad_path = dir.join("bad.toml");
    std::fs::write(&bad_path, "[audio]\nreverb_room = 1.5\n").unwrap();
    let err = match engine_scene::load(
        &bad_path,
        1,
        &ComponentRegistry::new(),
        &SystemRegistry::new(),
    ) {
        Err(e) => e,
        Ok(_) => panic!("expected parse error for reverb_room > 0.98"),
    };
    assert_eq!(err.code(), "SCENE_PARSE_ERROR");
    let _ = std::fs::remove_dir_all(&dir);
}
