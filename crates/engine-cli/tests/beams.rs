//! Beams (ADR-0127) from a scene file: a tracer that's over and a laser
//! that stays, aged by the `beams` system, and what's refused at load.

use engine_cli::{Game, InspectRequest, Response, TestRequest};

fn scene(name: &str, beams: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("engine-cli-beams-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.toml"));
    let text = format!("{beams}\n[[system]]\nname = \"beams\"\n");
    std::fs::write(&path, text).unwrap();
    path
}

#[test]
fn a_tracer_ages_and_goes_and_a_laser_stays() {
    let scene = scene(
        "both",
        "[[entity]]\nname = \"tracer\"\n\
         components.Beam = { start = [0, 1, 0], end = [0, 1, -40], color = [8, 5, 2], \
         duration = 0.1, despawn = true }\n\
         [[entity]]\nname = \"laser\"\n\
         components.Beam = { start = [0, 1, 0], end = [3, 0, -9] }\n",
    );
    let inspect = |ticks| {
        let request = InspectRequest {
            scene: Some(scene.clone()),
            ticks: Some(ticks),
            ..Default::default()
        };
        let dump = Game::engine().inspect_op(request).unwrap().into_json();
        let entities = dump["entities"].as_array().unwrap().clone();
        move |name: &str| {
            let found = entities
                .iter()
                .find(|e| e["components"]["SceneName"] == name);
            found.map(|e| e["components"]["Beam"].clone())
        }
    };
    let early = inspect(3);
    let age = early("tracer").unwrap()["age"].as_f64().unwrap();
    assert!((age - 0.05).abs() < 1e-6, "{age}");
    let late = inspect(8);
    assert!(late("tracer").is_none());
    assert_eq!(late("laser").unwrap()["age"], 0.0);
    assert!(late("laser").unwrap().get("duration").is_none());

    let request = TestRequest {
        scene: Some(scene.clone()),
        ..Default::default()
    };
    let same = Game::engine().test_op(request).unwrap().into_json();
    assert_eq!(same["status"], "pass");
}

#[test]
fn a_bad_one_is_refused_at_load() {
    for (name, fields, says) in [
        ("end", "start = [0, 1, 0]", "end"),
        (
            "width",
            "start = [0, 1, 0], end = [0, 0, 0], width = -1",
            "width",
        ),
        (
            "key",
            "start = [0, 1, 0], end = [0, 0, 0], colour = 1",
            "colour",
        ),
    ] {
        let text = format!("[[entity]]\nname = \"b\"\ncomponents.Beam = {{ {fields} }}\n");
        let request = InspectRequest {
            scene: Some(scene(name, &text)),
            ..Default::default()
        };
        let error = Game::engine().inspect_op(request).unwrap_err();
        let error = serde_json::to_value(&error).unwrap();
        assert_eq!(error["code"], "SCENE_COMPONENT_ERROR", "{error}");
        assert!(error["message"].as_str().unwrap().contains(says), "{error}");
    }
}
