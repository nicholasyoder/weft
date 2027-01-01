//! A respawn from a script (ADR-0128): it returns a `Teleport`, and the
//! body is there, looking the way it says, on the next tick.

use engine_cli::{Game, InspectRequest, Response, TestRequest};

fn scene(name: &str, teleport: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("engine-cli-teleport-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join(format!("{name}.lua"));
    let text = format!(
        "function on_tick(components, tick)\n  if tick == 5 then\n    return {{ Teleport = {teleport} }}\n  end\nend\n"
    );
    std::fs::write(&script, text).unwrap();
    let text = format!(
        "[[entity]]\nname = \"player\"\n\
         components.Transform = {{ position = [0, 1, 0] }}\n\
         components.RigidBody = {{ body_type = \"kinematic_position_based\" }}\n\
         components.Collider = {{ shape = {{ kind = \"capsule\", half_height = 0.6, radius = 0.3 }} }}\n\
         components.FirstPerson = {{}}\n\
         components.Script = {{ path = \"{}\", function = \"on_tick\" }}\n\
         [[system]]\nname = \"first_person\"\n[[system]]\nname = \"physics\"\n",
        script.display()
    );
    let path = dir.join(format!("{name}.toml"));
    std::fs::write(&path, text).unwrap();
    path
}

#[test]
fn a_script_respawns_the_player() {
    let scene = scene("respawn", "{ position = {30, 12, -4}, yaw = 1.5 }");
    let player = |ticks| {
        let request = InspectRequest {
            scene: Some(scene.clone()),
            ticks: Some(ticks),
            ..Default::default()
        };
        let dump = Game::engine().inspect_op(request).unwrap().into_json();
        dump["entities"][0]["components"].clone()
    };
    // Asked for at the end of the tick, there on the next, falling from
    // rest.
    assert!(player(6).get("Teleport").is_some());
    let there = player(7);
    assert!(there.get("Teleport").is_none());
    let at = &there["Transform"]["position"];
    assert_eq!((at[0].as_f64(), at[2].as_f64()), (Some(30.0), Some(-4.0)));
    assert!((at[1].as_f64().unwrap() - 12.0).abs() < 0.01, "{at}");
    assert_eq!(there["FirstPerson"]["yaw"], 1.5);

    let request = TestRequest {
        scene: Some(scene.clone()),
        ..Default::default()
    };
    let same = Game::engine().test_op(request).unwrap().into_json();
    assert_eq!(same["status"], "pass");
}

#[test]
fn a_bad_one_from_a_script_is_refused() {
    let request = InspectRequest {
        scene: Some(scene("bad", "{ position = {0, 1, 0}, roll = 1 }")),
        ..Default::default()
    };
    let error = Game::engine().inspect_op(request).unwrap_err();
    let error = serde_json::to_value(&error).unwrap();
    assert_eq!(error["code"], "SCRIPT_COMPONENT_ERROR", "{error}");
}
