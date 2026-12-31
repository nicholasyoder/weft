//! Root motion (ADR-0088), through the real `engine` binary: a character
//! imported with clips whose root joint walks forward 2 m a second (and
//! one that turns a quarter turn), its ground motion reported by the
//! import, moving its own `Transform`, or a first-person capsule through
//! the character physics so a wall stops it; switching in step; and
//! every way of getting it wrong failing loudly in the structured
//! envelope.

use std::path::{Path, PathBuf};

use assert_cmd::Command;
use serde_json::{json, Value};

const FIXTURES: &str = "../engine-assets/tests/fixtures";

fn scratch_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("weft-root-motion-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The hand-built two-joint arm (`skinned.gltf`: a root joint at the
/// origin, a forearm 1 m up) made into a walker, with three clips on its
/// root joint: `walk`, the root 2 m along +Z over a second (with the
/// forearm's bend); `fast`, the same 2 m in half a second; and `turn`, a
/// quarter turn left about +Y over a second, on the spot.
fn walker(dir: &Path) -> PathBuf {
    let fixtures = Path::new(FIXTURES);
    let mut gltf: Value =
        serde_json::from_str(&std::fs::read_to_string(fixtures.join("skinned.gltf")).unwrap())
            .unwrap();
    gltf["nodes"][2]["name"] = "walker".into();
    let mut bin = std::fs::read(fixtures.join("skinned.bin")).unwrap();
    let mut accessor = |values: &[f32], kind: &str, count: usize, bin: &mut Vec<u8>| {
        let offset = bin.len();
        bin.extend(values.iter().flat_map(|v| v.to_le_bytes()));
        let views = gltf["bufferViews"].as_array_mut().unwrap();
        views.push(json!({ "buffer": 0, "byteOffset": offset, "byteLength": values.len() * 4 }));
        let view = views.len() - 1;
        let mut a =
            json!({ "bufferView": view, "componentType": 5126, "count": count, "type": kind });
        if kind == "SCALAR" {
            let max = values.iter().copied().fold(f32::MIN, f32::max);
            a["min"] = json!([0.0]);
            a["max"] = json!([max]);
        }
        let accessors = gltf["accessors"].as_array_mut().unwrap();
        accessors.push(a);
        accessors.len() - 1
    };
    let second = accessor(&[0.0, 1.0], "SCALAR", 2, &mut bin);
    let half = accessor(&[0.0, 0.5], "SCALAR", 2, &mut bin);
    let forward = accessor(&[0.0, 0.0, 0.0, 0.0, 0.0, 2.0], "VEC3", 2, &mut bin);
    let s = std::f32::consts::FRAC_1_SQRT_2;
    let quarter = accessor(&[0.0, 0.0, 0.0, 1.0, 0.0, s, 0.0, s], "VEC4", 2, &mut bin);
    let sampler =
        |input, output| json!({ "input": input, "interpolation": "LINEAR", "output": output });
    let channel = |sampler: usize, node: usize, path: &str| json!({ "sampler": sampler, "target": { "node": node, "path": path } });
    gltf["animations"] = json!([
        {
            "name": "walk",
            "samplers": [sampler(second, forward), sampler(6, 7)],
            "channels": [channel(0, 0, "translation"), channel(1, 1, "rotation")],
        },
        {
            "name": "fast",
            "samplers": [sampler(half, forward)],
            "channels": [channel(0, 0, "translation")],
        },
        {
            "name": "turn",
            "samplers": [sampler(second, quarter)],
            "channels": [channel(0, 0, "rotation")],
        },
    ]);
    gltf["buffers"][0]["byteLength"] = bin.len().into();
    gltf["buffers"][0]["uri"] = "walker.bin".into();
    std::fs::write(dir.join("walker.bin"), bin).unwrap();
    let path = dir.join("walker.gltf");
    std::fs::write(&path, gltf.to_string()).unwrap();
    path
}

fn engine(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::cargo_bin("engine")
        .unwrap()
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap()
}

fn ok_json(output: std::process::Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn error_of(output: &std::process::Output) -> Value {
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    let envelope: Value = serde_json::from_str(&stderr).unwrap_or_else(|e| panic!("{e}: {stderr}"));
    envelope["error"].clone()
}

/// Imports the walker into `dir/assets`, returning the import's JSON.
fn import(dir: &Path) -> Value {
    walker(dir);
    ok_json(engine(
        dir,
        &[
            "import",
            "walker.gltf",
            "--assets-dir",
            "assets",
            "--format",
            "json",
        ],
    ))
}

/// The walker as one entity: its mesh, the import's Animator with
/// `animator` (TOML fields) over it, and `extra` after it.
fn scene(json: &Value, transform: &str, animator: &str, extra: &str) -> String {
    let part = &json["parts"][0];
    let clips: Vec<String> = json["clips"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| format!("{} = {}", c["name"].as_str().unwrap(), c["hash"]))
        .collect();
    format!(
        "[[entity]]\nname = \"walker\"\n\
         components.Transform = {transform}\n\
         components.MeshRef = {{ mesh = {{ asset = {} }}, skin = {} }}\n\
         components.Material = {{ color = [1.0, 1.0, 1.0] }}\n\
         [entity.components.Animator]\nskeleton = {}\nclip = \"walk\"\n{animator}\n\
         [entity.components.Animator.clips]\n{}\n\n{extra}",
        part["mesh_hash"],
        json["skin_hashes"][0],
        json["skeleton_hash"],
        clips.join("\n")
    )
}

fn run(dir: &Path, command: &str, scene: &str, ticks: u64) -> std::process::Output {
    std::fs::write(dir.join("scene.toml"), scene).unwrap();
    let ticks = ticks.to_string();
    let mut args = vec![command, "--scene", "scene.toml"];
    if command == "run" {
        args = vec![command, "scene.toml"];
    }
    args.extend([
        "--ticks",
        &ticks,
        "--assets-dir",
        "assets",
        "--format",
        "json",
    ]);
    engine(dir, &args)
}

fn inspect(dir: &Path, scene: &str, ticks: u64) -> Value {
    ok_json(run(dir, "inspect", scene, ticks))
}

fn named<'a>(world: &'a Value, name: &str) -> &'a Value {
    world["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["components"]["SceneName"] == name)
        .map(|e| &e["components"])
        .unwrap_or_else(|| panic!("no entity '{name}'"))
}

fn vec3(value: &Value) -> [f64; 3] {
    [0, 1, 2].map(|i| value[i].as_f64().unwrap())
}

fn close(a: [f64; 3], b: [f64; 3], tolerance: f64) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() < tolerance)
}

/// The root joint's place in the pose (its skinning matrix's translation,
/// its inverse bind being the identity), in the entity's space.
fn root_in_pose(components: &Value) -> [f64; 3] {
    vec3(&components["JointPalette"]["matrices"][0][3])
}

/// The import reports each clip's ground motion, and the fragment's clip
/// table says how far each moves and turns.
#[test]
fn import_reports_each_clips_ground_motion() {
    let dir = scratch_dir("import");
    let json = import(&dir);
    let clips = json["clips"].as_array().unwrap();
    let motion =
        |name: &str| clips.iter().find(|c| c["name"] == name).unwrap()["root_motion"].clone();
    let walk = motion("walk");
    assert!((walk["z"].as_f64().unwrap() - 2.0).abs() < 1e-5, "{walk}");
    assert!(walk["x"].as_f64().unwrap().abs() < 1e-5, "{walk}");
    assert!((walk["distance"].as_f64().unwrap() - 2.0).abs() < 1e-5);
    assert!((walk["speed"].as_f64().unwrap() - 2.0).abs() < 1e-5);
    assert!((motion("fast")["speed"].as_f64().unwrap() - 4.0).abs() < 1e-4);
    let turn = motion("turn");
    assert!((turn["turn"].as_f64().unwrap() - std::f64::consts::FRAC_PI_2).abs() < 1e-4);
    assert!(turn["distance"].as_f64().unwrap() < 1e-5, "{turn}");
    let fragment = json["fragment"].as_str().unwrap();
    assert!(fragment.contains("# 1.000 s, moves 2.00 m\n"), "{fragment}");
    assert!(fragment.contains("# 0.500 s, moves 2.00 m\n"), "{fragment}");
    assert!(fragment.contains("# 1.000 s, turns 90°\n"), "{fragment}");
}

/// Off (the default), the clip plays as authored: the root walks away
/// from the entity in the pose. With `transform`, the entity walks and the
/// pose stays over it, along the way the entity faces, accumulating over
/// the loop; the `RootMotion` it leaves is the last tick's.
#[test]
fn transform_mode_moves_the_entity_and_keeps_the_pose_over_it() {
    let dir = scratch_dir("transform");
    let json = import(&dir);
    // Facing +X: a quarter turn left.
    let facing_x = "{ position = [1.0, 0.0, 0.0], rotation = [0.0, 0.70710677, 0.0, 0.70710677] }";

    let off = inspect(
        &dir,
        &scene(&json, facing_x, "", "[[system]]\nname = \"animation\"\n"),
        30,
    );
    let walker = named(&off, "walker");
    assert!(close(
        vec3(&walker["Transform"]["position"]),
        [1.0, 0.0, 0.0],
        1e-6
    ));
    assert!(
        close(root_in_pose(walker), [0.0, 0.0, 1.0], 1e-4),
        "{:?}",
        root_in_pose(walker)
    );
    assert!(walker.get("RootMotion").is_none());
    assert!(
        walker["Animator"].get("root_motion").is_none(),
        "off isn't dumped"
    );

    let moving = scene(
        &json,
        facing_x,
        "root_motion = \"transform\"",
        "[[system]]\nname = \"animation\"\n",
    );
    let world = inspect(&dir, &moving, 30);
    let walker = named(&world, "walker");
    // Half a second at 2 m/s, along +X.
    let at = vec3(&walker["Transform"]["position"]);
    assert!(close(at, [2.0, 0.0, 0.0], 1e-4), "{at:?}");
    assert!(
        close(root_in_pose(walker), [0.0, 0.0, 0.0], 1e-4),
        "{:?}",
        root_in_pose(walker)
    );
    assert_eq!(walker["Animator"]["root_motion"], "transform");
    let step = vec3(&walker["RootMotion"]["translation"]);
    assert!(close(step, [2.0 / 60.0, 0.0, 0.0], 1e-5), "{step:?}");

    // A loop and a half: 3 m, across the clip's wrap.
    let world = inspect(&dir, &moving, 90);
    let at = vec3(&named(&world, "walker")["Transform"]["position"]);
    assert!(close(at, [4.0, 0.0, 0.0], 1e-3), "{at:?}");

    // The turn turns the entity, on the spot.
    let turning = moving.replace("clip = \"walk\"", "clip = \"turn\"");
    let world = inspect(&dir, &turning, 30);
    let walker = named(&world, "walker");
    let rotation = &walker["Transform"]["rotation"];
    // A quarter turn plus half of one: 135° about +Y.
    let angle = 2.0
        * rotation[1]
            .as_f64()
            .unwrap()
            .atan2(rotation[3].as_f64().unwrap());
    assert!((angle.to_degrees() - 135.0).abs() < 0.1, "{rotation}");
    assert!(close(
        vec3(&walker["Transform"]["position"]),
        [1.0, 0.0, 0.0],
        1e-5
    ));
}

/// With `sync`, a clip switched to starts at the old one's phase; the
/// entity moves by each clip in turn, and a crossfade blends the two
/// motions.
#[test]
fn switching_in_step_and_crossfading_blend_the_motion() {
    let dir = scratch_dir("sync");
    let json = import(&dir);
    std::fs::write(
        dir.join("fast.lua"),
        "function on_tick(components, tick)\n\
           if tick ~= 30 then return nil end\n\
           return { Animator = { clip = \"fast\" } }\n\
         end\n",
    )
    .unwrap();
    let script = "[entity.components.Script]\npath = \"fast.lua\"\nfunction = \"on_tick\"\n\n\
                  [[system]]\nname = \"animation\"\n";
    let cut = scene(
        &json,
        "{}",
        "root_motion = \"transform\"\nsync = true",
        script,
    );
    let world = inspect(&dir, &cut, 61);
    let walker = named(&world, "walker");
    // 31 ticks of the walk (the script's write takes at tick 31), at
    // phase 31/60, so the fast clip starts 31/120 s in; then 30 ticks of
    // it at 4 m/s.
    let time = walker["Animator"]["time"].as_f64().unwrap();
    assert!(
        (time - (31.0 / 120.0 + 30.0 / 60.0) % 0.5).abs() < 1e-4,
        "{time}"
    );
    let z = vec3(&walker["Transform"]["position"])[2];
    let want = 31.0 * 2.0 / 60.0 + 30.0 * 4.0 / 60.0;
    assert!((z - want).abs() < 1e-3, "{z} vs {want}");
    assert!(walker["Animator"]["sync"].as_bool().unwrap());

    let faded = scene(
        &json,
        "{}",
        "root_motion = \"transform\"\nfade = 0.5",
        script,
    );
    let z_faded = vec3(&named(&inspect(&dir, &faded, 61), "walker")["Transform"]["position"])[2];
    let walk_only = 61.0 * 2.0 / 60.0;
    assert!(
        z_faded > walk_only + 0.1 && z_faded < want - 0.1,
        "{z_faded}: between {walk_only} and {want}"
    );
}

/// The walker's floor, a wall 3 m ahead along +Z, and a first-person
/// capsule moved by the walker's clips (`MovedBy`), which walks into it.
fn carried(json: &Value, wall: bool, root_motion: &str, moved_by: &str) -> String {
    let wall = if wall {
        "[[entity]]\nname = \"wall\"\ncomponents.Transform = { position = [0.0, 1.0, 3.0] }\n\
         components.RigidBody = { body_type = \"fixed\" }\n\
         components.Collider = { shape = { kind = \"box\", half_extents = [5.0, 1.0, 0.1] } }\n\n"
    } else {
        ""
    };
    scene(
        json,
        "{}",
        &format!("root_motion = \"{root_motion}\""),
        &format!(
            "[[entity]]\nname = \"floor\"\ncomponents.Transform = {{ position = [0.0, -0.1, 0.0] }}\n\
             components.RigidBody = {{ body_type = \"fixed\" }}\n\
             components.Collider = {{ shape = {{ kind = \"box\", half_extents = [20.0, 0.1, 20.0] }} }}\n\n\
             {wall}\
             [[entity]]\nname = \"player\"\ncomponents.Transform = {{ position = [0.0, 0.92, 0.0] }}\n\
             components.RigidBody = {{ body_type = \"kinematic_position_based\" }}\n\
             components.Collider = {{ shape = {{ kind = \"capsule\", half_height = 0.6, radius = 0.3 }} }}\n\
             components.FirstPerson = {{}}\n\
             components.MovedBy = {{ animator = \"{moved_by}\" }}\n\n\
             [[system]]\nname = \"first_person\"\n[[system]]\nname = \"physics\"\n\
             [[system]]\nname = \"animation\"\n"
        ),
    )
}

/// With `controller`, the motion is left in `RootMotion` and the pose is
/// drawn ahead by it; a `MovedBy` capsule moves by it the next tick,
/// through the character physics: on open ground it keeps pace with the
/// clip, and a wall stops it.
#[test]
fn a_capsule_moved_by_the_clips_walks_and_a_wall_stops_it() {
    let dir = scratch_dir("controller");
    let json = import(&dir);

    let world = inspect(&dir, &carried(&json, false, "controller", "walker"), 60);
    let walker = named(&world, "walker");
    // The animator stays put; its pose is drawn ahead by the motion it
    // left, one tick at 2 m/s.
    assert!(close(
        vec3(&walker["Transform"]["position"]),
        [0.0; 3],
        1e-6
    ));
    let step = vec3(&walker["RootMotion"]["translation"]);
    assert!(close(step, [0.0, 0.0, 2.0 / 60.0], 1e-5), "{step:?}");
    assert!(close(root_in_pose(walker), [0.0, 0.0, 2.0 / 60.0], 1e-4));
    // The capsule went where the clip did, a tick behind: 59 ticks' worth,
    // less what rapier's character controller loses moving along ground
    // it's pulled into (a few percent, as at a plain walking speed; ~7%
    // here, placed 2 mm up, inside its skin, with the floor seen from the
    // first tick: ADR-0090).
    let player = vec3(&named(&world, "player")["Transform"]["position"]);
    let clip = 59.0 * 2.0 / 60.0;
    assert!(
        (clip * 0.92..=clip + 1e-3).contains(&player[2]) && player[0].abs() < 1e-3,
        "{player:?}"
    );

    // Three seconds toward a wall 3 m on: it stops against the wall's
    // face (2.9 m), short by its radius.
    let world = inspect(&dir, &carried(&json, true, "controller", "walker"), 180);
    let player = vec3(&named(&world, "player")["Transform"]["position"]);
    assert!((2.55..2.61).contains(&player[2]), "{player:?}");

    // And it's deterministic: `test` runs it twice and diffs.
    let test = ok_json(run(
        &dir,
        "test",
        &carried(&json, true, "controller", "walker"),
        120,
    ));
    assert_eq!(test["status"], "pass", "{test}");
}

/// Every way of getting root motion wrong fails in the envelope.
#[test]
fn root_motion_mistakes_fail_loudly() {
    let dir = scratch_dir("errors");
    let json = import(&dir);

    let error = error_of(&run(
        &dir,
        "inspect",
        &carried(&json, false, "controller", "nobody"),
        2,
    ));
    assert_eq!(error["code"], "ANIMATION_UNKNOWN_ANIMATOR", "{error}");
    assert_eq!(error["context"]["entity"], "player");

    let error = error_of(&run(
        &dir,
        "inspect",
        &carried(&json, false, "off", "walker"),
        2,
    ));
    assert_eq!(error["code"], "ANIMATION_ROOT_MOTION_MODE", "{error}");
    assert_eq!(error["context"]["entity"], "player");
    assert!(
        error["message"].as_str().unwrap().contains("\"off\""),
        "{error}"
    );

    let error = error_of(&run(
        &dir,
        "inspect",
        &scene(&json, "{}", "root_motion = \"sideways\"", ""),
        1,
    ));
    assert_eq!(error["code"], "SCENE_COMPONENT_ERROR", "{error}");
    assert!(
        error["message"].as_str().unwrap().contains("sideways"),
        "{error}"
    );

    // A MovedBy only moves a FirstPerson body.
    let lone = format!(
        "{}[[entity]]\nname = \"crate\"\ncomponents.MovedBy = {{ animator = \"walker\" }}\n",
        scene(&json, "{}", "root_motion = \"controller\"", "")
    );
    let error = error_of(&run(&dir, "inspect", &lone, 1));
    assert_eq!(error["code"], "SCENE_MISSING_COMPONENT", "{error}");

    // A clip stored before root motion (the committed fixture store's
    // arm) can't move anything.
    let fixtures = std::fs::canonicalize("tests/fixtures/assets").unwrap();
    let legacy = std::fs::read_to_string("tests/fixtures/scenes/animation_demo.toml")
        .unwrap()
        .replace(
            "clip = \"bend\"",
            "clip = \"bend\"\nroot_motion = \"transform\"",
        );
    std::fs::write(dir.join("legacy.toml"), legacy).unwrap();
    let error = error_of(&engine(
        &dir,
        &[
            "inspect",
            "--scene",
            "legacy.toml",
            "--ticks",
            "1",
            "--assets-dir",
            fixtures.to_str().unwrap(),
            "--format",
            "json",
        ],
    ));
    assert_eq!(error["code"], "ANIMATION_NO_ROOT_MOTION", "{error}");
    assert_eq!(error["context"]["entity"], "arm");
}

/// Turning on the spot (ADR-0096) through the `engine` binary: a figure
/// standing 90 degrees off the camera's yaw is turned there by its clip,
/// the dump carries the scene's fields, and mistakes fail in the envelope.
#[test]
fn a_standing_figure_turns_on_the_spot_by_its_clip() {
    let dir = scratch_dir("turning");
    let json = import(&dir);
    let scene = |mode: &str, locomotion: &str, yaw: f32| {
        scene(
            &json,
            "{}",
            &format!("root_motion = \"{mode}\""),
            &format!(
                "[entity.components.Locomotion]\nidle = \"still\"\nrun = \"fast\"\n{locomotion}\n\n\
                 [[entity]]\nname = \"floor\"\ncomponents.Transform = {{}}\n\
                 components.RigidBody = {{ body_type = \"fixed\" }}\n\
                 components.Collider = {{ shape = {{ kind = \"half_space\" }} }}\n\n\
                 [[entity]]\nname = \"player\"\ncomponents.Transform = {{ position = [0.0, 0.92, 0.0] }}\n\
                 components.RigidBody = {{ body_type = \"kinematic_position_based\" }}\n\
                 components.Collider = {{ shape = {{ kind = \"capsule\", half_height = 0.6, radius = 0.3 }} }}\n\
                 components.ThirdPerson = {{ model = \"walker\" }}\n\n\
                 [[entity]]\nname = \"camera\"\ncomponents.Transform = {{}}\n\
                 components.Camera = {{ target = [0.0, 0.0, -1.0] }}\n\
                 components.ThirdPersonCamera = {{ yaw = {yaw:?} }}\n\n\
                 [[system]]\nname = \"third_person\"\n[[system]]\nname = \"physics\"\n\
                 [[system]]\nname = \"animation\"\n"
            ),
        )
        // The set has no idle: the walk stands in, moving nothing (no
        // MovedBy).
        .replace("clip = \"walk\"", "clip = \"still\"\nspeed = 1.0")
        .replace(
            "[entity.components.Animator.clips]\n",
            &format!("[entity.components.Animator.clips]\nstill = {}\n", json["clips"][0]["hash"]),
        )
    };
    let turning = "turn_left_90 = \"turn\"\nturn_threshold = 0.5\nturn_delay = 0.1";
    let quarter = std::f32::consts::FRAC_PI_2;
    let text = scene("controller", turning, quarter);

    let mid = inspect(&dir, &text, 30);
    let locomotion = &named(&mid, "walker")["Locomotion"];
    assert_eq!(locomotion["gait"], "turn_left_90", "{locomotion}");
    assert_eq!(locomotion["turn_left_90"], "turn");
    assert_eq!(locomotion["turn_threshold"], 0.5);
    assert!(locomotion.get("turn_right_90").is_none(), "{locomotion}");
    let end = inspect(&dir, &text, 90);
    assert_eq!(named(&end, "walker")["Locomotion"]["gait"], "idle");
    let facing = named(&end, "player")["ThirdPerson"]["facing"]
        .as_f64()
        .unwrap();
    assert!((facing - f64::from(quarter)).abs() < 0.01, "{facing}");
    let test = ok_json(run(&dir, "test", &text, 90));
    assert_eq!(test["status"], "pass", "{test}");

    for (scene, code, entity) in [
        (
            scene("off", turning, quarter),
            "CONTROLLER_TURN_CLIP",
            "walker",
        ),
        (
            scene("controller", "turn_right_90 = \"turn\"", -quarter),
            "CONTROLLER_TURN_CLIP",
            "walker",
        ),
        (
            scene("controller", "turn_left_90 = \"spin\"", 0.0),
            "ANIMATION_UNKNOWN_CLIP",
            "walker",
        ),
        (
            scene("controller", "turn_threshold = 4.0", 0.0),
            "SCENE_COMPONENT_ERROR",
            "walker",
        ),
        (
            scene("controller", "turn_left_45 = \"turn\"", 0.0),
            "SCENE_COMPONENT_ERROR",
            "walker",
        ),
    ] {
        let error = error_of(&run(&dir, "inspect", &scene, 30));
        assert_eq!(error["code"], code, "{error}");
        assert_eq!(error["context"]["entity"], entity, "{error}");
    }
}

/// A state machine (ADR-0100) through the `engine` binary: started by its
/// parameters, a one-shot handing over when it ends, its events in the
/// dump, a third-person body turned by the clip of a `steer = "clip"` state,
/// the same twice; and every mistake in the envelope.
#[test]
fn a_state_machine_plays_from_a_scene_and_mistakes_fail_loudly() {
    let dir = scratch_dir("machine");
    let json = import(&dir);
    let machine = |body: &str, systems: &str| {
        let text = scene(
            &json,
            "{}",
            "root_motion = \"transform\"\nevents = { walk = [{ name = \"step\", at = 0.5 }] }",
            &format!("{body}\n{systems}[[system]]\nname = \"animation\"\n"),
        );
        assert!(text.contains("events"), "{text}");
        text
    };
    let good = "[entity.components.StateMachine]\nstate = \"hurry\"\nparameters = { speed = 2.0 }\n\
                [entity.components.StateMachine.states]\n\
                hurry = { clip = \"fast\", looping = false, transitions = [{ to = \"walk\", when = [\"ended\"] }] }\n\
                walk = { blend = { parameter = \"speed\", match_speed = [0.5, 2.0], clips = [{ clip = \"walk\", at = 2.0 }] } }\n";
    let text = machine(good, "");
    // 0.5 s of `fast` is 30 ticks; the walk's step comes 0.5 s after.
    let world = inspect(&dir, &text, 20);
    assert_eq!(named(&world, "walker")["StateMachine"]["state"], "hurry");
    let world = inspect(&dir, &text, 60);
    let walker = named(&world, "walker");
    let playing = &walker["StateMachine"]["playing"][0];
    assert_eq!(playing["state"], "walk", "{playing}");
    assert_eq!(walker["Animator"]["clip"], "walk");
    let stepped: Vec<Value> = (55..65)
        .map(|t| named(&inspect(&dir, &text, t), "walker")["AnimationEvents"]["fired"].clone())
        .filter(|fired| fired.as_array().is_some_and(|f| !f.is_empty()))
        .collect();
    let step = json!([{ "name": "step", "clip": "walk", "weight": 1.0 }]);
    assert_eq!(stepped, [step]);
    let test = ok_json(run(&dir, "test", &text, 90));
    assert_eq!(test["status"], "pass", "{test}");

    std::fs::write(
        dir.join("bad.lua"),
        "function on_tick() return { StateMachine = { state = \"fly\" } } end",
    )
    .unwrap();
    for (from, to, code, says) in [
        ("state = \"hurry\"", "state = \"fly\"", "SCENE_COMPONENT_ERROR", "fly"),
        ("[\"ended\"]", "[\"ended?\"]", "SCENE_COMPONENT_ERROR", "ended?"),
        ("\"ended\"", "\"tired\"", "ANIMATION_UNKNOWN_PARAMETER", "tired"),
        ("clip = \"fast\"", "clip = \"slow\"", "ANIMATION_UNKNOWN_CLIP", "slow"),
        ("events = { walk", "events = { stroll", "SCENE_COMPONENT_ERROR", "stroll"),
        ("at = 0.5", "at = 1.5", "SCENE_COMPONENT_ERROR", "step"),
        (
            "[entity.components.StateMachine]",
            "[entity.components.Locomotion]\n[entity.components.StateMachine]",
            "SCENE_COMPONENT_CONFLICT",
            "StateMachine",
        ),
        (
            "[entity.components.StateMachine]",
            "[entity.components.Script]\npath = \"bad.lua\"\nfunction = \"on_tick\"\n[entity.components.StateMachine]",
            "SCRIPT_COMPONENT_ERROR",
            "fly",
        ),
    ] {
        assert!(text.contains(from), "{from}");
        let error = error_of(&run(&dir, "inspect", &text.replacen(from, to, 1), 3));
        assert_eq!(error["code"], code, "{to}: {error}");
        // A script's says it for each it wrote.
        let context = match &error["context"]["errors"][0] {
            Value::Null => &error["context"],
            script => script,
        };
        assert_eq!(context["entity"], "walker", "{to}: {error}");
        assert!(error["message"].as_str().unwrap().contains(says), "{error}");
    }
    // It needs an Animator.
    let lone = "[[entity]]\nname = \"walker\"\n[entity.components.StateMachine]\nstate = \"a\"\nstates.a.clip = \"x\"\n";
    let error = error_of(&run(&dir, "inspect", lone, 1));
    assert_eq!(error["code"], "SCENE_MISSING_COMPONENT", "{error}");

    // A third-person body, 90 degrees off the camera: `turn` says so, and the
    // state's clip turns it there.
    let turning = |mode: &str, clip: &str| {
        machine(
            &format!(
                "[entity.components.StateMachine]\nstate = \"stand\"\n\
                 [entity.components.StateMachine.states]\n\
                 stand = {{ clip = \"walk\", carry = false, steer = \"hold\", transitions = [{{ to = \"turn\", when = [\"grounded\", \"turn > 1\"], after = 0.1 }}] }}\n\
                 turn = {{ clip = \"{clip}\", looping = false, steer = \"clip\", transitions = [{{ to = \"stand\", when = [\"ended\"] }}] }}\n\n\
                 [[entity]]\nname = \"floor\"\ncomponents.Transform = {{}}\n\
                 components.RigidBody = {{ body_type = \"fixed\" }}\n\
                 components.Collider = {{ shape = {{ kind = \"half_space\" }} }}\n\n\
                 [[entity]]\nname = \"player\"\ncomponents.Transform = {{ position = [0.0, 0.92, 0.0] }}\n\
                 components.RigidBody = {{ body_type = \"kinematic_position_based\" }}\n\
                 components.Collider = {{ shape = {{ kind = \"capsule\", half_height = 0.6, radius = 0.3 }} }}\n\
                 components.ThirdPerson = {{ model = \"walker\" }}\n\n\
                 [[entity]]\nname = \"camera\"\ncomponents.Transform = {{}}\n\
                 components.Camera = {{ target = [0.0, 0.0, -1.0] }}\n\
                 components.ThirdPersonCamera = {{ yaw = 1.4 }}\n"
            ),
            "[[system]]\nname = \"third_person\"\n[[system]]\nname = \"physics\"\n",
        )
        .replace("root_motion = \"transform\"", &format!("root_motion = \"{mode}\""))
    };
    let text = turning("controller", "turn");
    let world = inspect(&dir, &text, 40);
    assert_eq!(named(&world, "walker")["StateMachine"]["state"], "turn");
    let world = inspect(&dir, &text, 90);
    assert_eq!(named(&world, "walker")["StateMachine"]["state"], "stand");
    let facing = named(&world, "player")["ThirdPerson"]["facing"].as_f64();
    assert!((facing.unwrap() - 1.4).abs() < 0.01, "{facing:?}");
    for text in [turning("off", "turn"), turning("controller", "fast")] {
        let error = error_of(&run(&dir, "inspect", &text, 30));
        assert_eq!(error["code"], "CONTROLLER_TURN_CLIP", "{error}");
        assert_eq!(error["context"]["entity"], "walker", "{error}");
    }
}
