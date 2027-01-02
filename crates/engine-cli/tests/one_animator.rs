//! One animator per skeleton, and clips by name (ADR-0087), through the
//! real `engine` binary: a character imported with two skinned nodes on one
//! skin (a body and its jacket) gets one `Animator` holding every clip by
//! the name the import gave it; the scene's expansion puts it on the first
//! skinned part and poses the other by it; and every way of getting that
//! wrong fails loudly in the structured envelope.

use std::path::{Path, PathBuf};

use assert_cmd::Command;
use serde_json::Value;

const FIXTURES: &str = "../engine-assets/tests/fixtures";

/// A fresh directory for one test.
fn scratch_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("weft-one-animator-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The hand-built two-joint arm (`skinned.gltf`) made into a character:
/// its skinned node renamed `body`, a second node `jacket` with its own
/// mesh on the same skin, and two clips, `bend` (the forearm to +90
/// degrees about Z over a second) and `wave` (to -90).
fn character(dir: &Path) -> PathBuf {
    let fixtures = Path::new(FIXTURES);
    let mut gltf: Value =
        serde_json::from_str(&std::fs::read_to_string(fixtures.join("skinned.gltf")).unwrap())
            .unwrap();
    gltf["nodes"][2]["name"] = "body".into();
    let jacket = gltf["meshes"][0].clone();
    gltf["meshes"].as_array_mut().unwrap().push(jacket);
    gltf["nodes"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({ "name": "jacket", "mesh": 1, "skin": 0 }));
    gltf["scenes"][0]["nodes"]
        .as_array_mut()
        .unwrap()
        .push(3.into());
    let mut wave = gltf["animations"][0].clone();
    wave["name"] = "wave".into();
    gltf["animations"][0]["name"] = "bend".into();
    let output = wave["samplers"][0]["output"].as_u64().unwrap() as usize;
    gltf["animations"].as_array_mut().unwrap().push(wave);
    // `wave`'s keys: the same rotations about -Z, read from a copy of
    // `bend`'s output accessor over the end of the buffer.
    let bin = std::fs::read(fixtures.join("skinned.bin")).unwrap();
    let view =
        &gltf["bufferViews"][gltf["accessors"][output]["bufferView"].as_u64().unwrap() as usize];
    let start = view["byteOffset"].as_u64().unwrap_or(0) as usize
        + gltf["accessors"][output]["byteOffset"]
            .as_u64()
            .unwrap_or(0) as usize;
    let count = gltf["accessors"][output]["count"].as_u64().unwrap() as usize;
    let mut keys: Vec<f32> = bin[start..start + count * 16]
        .chunks(4)
        .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
        .collect();
    for q in keys.chunks_mut(4) {
        q[2] = -q[2]; // the z of each rotation about Z
    }
    let mut bin = bin;
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let offset = bin.len();
    bin.extend(keys.iter().flat_map(|v| v.to_le_bytes()));
    gltf["buffers"][0]["byteLength"] = bin.len().into();
    gltf["buffers"][0]["uri"] = "character.bin".into();
    let views = gltf["bufferViews"].as_array_mut().unwrap();
    views.push(serde_json::json!({ "buffer": 0, "byteOffset": offset, "byteLength": count * 16 }));
    let new_view = views.len() - 1;
    let mut accessor = gltf["accessors"][output].clone();
    accessor["bufferView"] = new_view.into();
    accessor.as_object_mut().unwrap().remove("byteOffset");
    gltf["accessors"].as_array_mut().unwrap().push(accessor);
    let new_accessor = gltf["accessors"].as_array().unwrap().len() - 1;
    gltf["animations"][1]["samplers"][0]["output"] = new_accessor.into();

    std::fs::write(dir.join("character.bin"), bin).unwrap();
    let path = dir.join("character.gltf");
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

/// `engine import <character> [args]` into the directory's store.
fn import(dir: &Path, args: &[&str]) -> Value {
    let mut all = vec!["import", "character.gltf"];
    all.extend(args);
    all.extend(["--assets-dir", "assets", "--format", "json"]);
    let character = character(dir);
    assert!(character.is_file());
    ok_json(engine(dir, &all))
}

/// `engine inspect` of `scene` (written to the directory) after `ticks`.
fn inspect(dir: &Path, scene: &str, ticks: &str) -> std::process::Output {
    std::fs::write(dir.join("scene.toml"), scene).unwrap();
    engine(
        dir,
        &[
            "inspect",
            "--scene",
            "scene.toml",
            "--ticks",
            ticks,
            "--assets-dir",
            "assets",
            "--format",
            "json",
        ],
    )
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

/// The forearm's skinning translation's x: `sin` of its angle about Z.
fn forearm_x(components: &Value) -> f64 {
    components["JointPalette"]["matrices"][1][3][0]
        .as_f64()
        .unwrap()
}

/// `--prefab`: one Animator for the prefab, with both clips by name; an
/// instance plays one by name, and the jacket is posed by the body.
#[test]
fn a_characters_parts_share_one_animator_playing_clips_by_name() {
    let dir = scratch_dir("prefab");
    let json = import(&dir, &["--prefab", "rig"]);
    let fragment = json["fragment"].as_str().unwrap();
    assert_eq!(
        fragment.matches(".Animator]").count(),
        1,
        "one Animator:\n{fragment}"
    );
    assert!(fragment.contains("[prefab.rig.components.Animator]\n"));
    assert!(fragment.contains("clip = \"bend\"\n"));
    let clips = json["clips"].as_array().unwrap();
    for clip in clips {
        let line = format!(
            "{} = {}  # 1.000 s",
            clip["name"].as_str().unwrap(),
            clip["hash"]
        );
        assert!(fragment.contains(&line), "no '{line}' in:\n{fragment}");
    }
    let parts: Vec<&str> = json["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(parts, ["body", "jacket"]);

    let scene = format!(
        "{fragment}\n\
         [[entity]]\nname = \"rig\"\nprefab = \"rig\"\n\
         components.Transform = {{ position = [1.0, 0.0, 0.0] }}\n\
         components.Animator = {{ clip = \"wave\" }}\n\n\
         [[system]]\nname = \"animation\"\n"
    );
    let world = ok_json(inspect(&dir, &scene, "30"));
    let body = named(&world, "rig/body");
    let jacket = named(&world, "rig/jacket");
    assert_eq!(body["Animator"]["clip"], "wave", "the instance's clip");
    assert_eq!(body["Animator"]["clips"]["bend"], clips[0]["hash"]);
    assert_eq!(body["Animator"]["clips"]["wave"], clips[1]["hash"]);
    assert!(jacket.get("Animator").is_none(), "{jacket}");
    assert_eq!(jacket["PosedBy"]["animator"], "rig/body");
    // "wave" at 0.5 s: the forearm at -45 degrees, on both.
    let x = forearm_x(body);
    assert!((x + std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-3, "{x}");
    assert_eq!(jacket["JointPalette"], body["JointPalette"]);
    assert_eq!(jacket["Transform"], body["Transform"]);
    assert_eq!(
        body["Transform"]["position"],
        serde_json::json!([1.0, 0.0, 0.0])
    );

    // Deterministic, posed parts and all.
    let test = ok_json(engine(
        &dir,
        &[
            "test",
            "--scene",
            "scene.toml",
            "--ticks",
            "30",
            "--assets-dir",
            "assets",
            "--format",
            "json",
        ],
    ));
    assert_eq!(test["status"], "pass");
    std::fs::remove_dir_all(&dir).ok();
}

/// The default layout: an entity per part, the first skinned one with the
/// Animator and the others posed by it by name.
#[test]
fn imported_entities_are_posed_by_the_first_skinned_one() {
    let dir = scratch_dir("entities");
    let json = import(&dir, &[]);
    let fragment = json["fragment"].as_str().unwrap();
    assert!(fragment.contains("[entity.components.PosedBy]\nanimator = \"body\"\n"));
    let scene = format!("{fragment}\n[[system]]\nname = \"animation\"\n");
    let world = ok_json(inspect(&dir, &scene, "30"));
    let body = named(&world, "body");
    let jacket = named(&world, "jacket");
    assert_eq!(body["Animator"]["clip"], "bend");
    let x = forearm_x(body);
    assert!((x - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-3, "{x}");
    assert_eq!(jacket["JointPalette"], body["JointPalette"]);
    std::fs::remove_dir_all(&dir).ok();
}

/// Each way of getting it wrong, and the code it fails with.
#[test]
fn bad_animators_and_poses_fail_loudly() {
    let dir = scratch_dir("errors");
    let json = import(&dir, &["--prefab", "rig"]);
    let fragment = json["fragment"].as_str().unwrap();
    let place = |extra: &str| {
        format!(
            "{fragment}\n[[entity]]\nname = \"rig\"\nprefab = \"rig\"\n\
             components.Transform = {{}}\n{extra}\n[[system]]\nname = \"animation\"\n"
        )
    };

    // A clip name the set doesn't have, at load.
    let error = error_of(&inspect(
        &dir,
        &place("components.Animator = { clip = \"run\" }"),
        "1",
    ));
    assert_eq!(error["code"], "SCENE_COMPONENT_ERROR", "{error}");
    assert_eq!(error["context"]["entity"], "rig/body", "{error}");
    let message = error["message"].as_str().unwrap();
    assert!(
        message.contains("no clip named 'run' (clips: bend, wave)"),
        "{error}"
    );

    // A part can't have its own say over the placement's Animator.
    let error = error_of(&inspect(
        &dir,
        &place("[entity.parts.jacket.components.Animator]\nclip = \"wave\""),
        "1",
    ));
    assert_eq!(error["code"], "SCENE_PREFAB_INSTANCE_ERROR", "{error}");

    // A script writing a name the set doesn't have.
    std::fs::write(
        dir.join("run.lua"),
        "function on_tick(c) return { Animator = { clip = \"run\" } } end\n",
    )
    .unwrap();
    let scripted = format!(
        "{fragment}\n[[entity]]\nname = \"rig\"\nprefab = \"rig\"\n\
         components.Transform = {{}}\n\
         [entity.parts.body.components.Script]\npath = \"run.lua\"\nfunction = \"on_tick\"\n\n\
         [[system]]\nname = \"animation\"\n"
    );
    let error = error_of(&inspect(&dir, &scripted, "2"));
    assert_eq!(error["code"], "SCRIPT_COMPONENT_ERROR", "{error}");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("no clip named 'run'"),
        "{error}"
    );

    // A PosedBy naming no animator, and one beside an Animator.
    let mesh = json["parts"][1]["mesh_hash"].as_str().unwrap();
    let skin = json["skin_hashes"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .as_str()
        .unwrap();
    let orphan = |extra: &str| {
        format!(
            "[[entity]]\nname = \"jacket\"\ncomponents.Transform = {{}}\n\
             components.MeshRef = {{ mesh = {{ asset = \"{mesh}\" }}, skin = \"{skin}\" }}\n\
             components.Material = {{ color = [1, 1, 1] }}\n\
             components.PosedBy = {{ animator = \"nobody\" }}\n{extra}\n\
             [[system]]\nname = \"animation\"\n"
        )
    };
    let error = error_of(&inspect(&dir, &orphan(""), "1"));
    assert_eq!(error["code"], "ANIMATION_UNKNOWN_ANIMATOR", "{error}");
    assert_eq!(error["context"]["entity"], "jacket", "{error}");
    assert_eq!(error["context"]["system"], "animation", "{error}");
    assert!(
        error["message"].as_str().unwrap().contains("'nobody'"),
        "{error}"
    );

    let skeleton = json["skeleton_hash"].as_str().unwrap();
    let both = orphan(&format!(
        "components.Animator = {{ skeleton = \"{skeleton}\", clip = \"bend\", clips = {{ bend = \"{}\" }} }}",
        json["clip_hash"].as_str().unwrap()
    ));
    let error = error_of(&inspect(&dir, &both, "1"));
    assert_eq!(error["code"], "SCENE_COMPONENT_CONFLICT", "{error}");
    assert_eq!(error["context"]["component"], "PosedBy", "{error}");
    std::fs::remove_dir_all(&dir).ok();
}

/// `AttachedTo` (ADR-0098): a rigid mesh on a joint of the character, as a
/// part of its prefab, which leaves out the animator for the expansion to
/// name. It's on the forearm as the clip turns it, in the same dump.
#[test]
fn a_part_is_held_by_a_joint_by_name() {
    let dir = scratch_dir("attached");
    let json = import(&dir, &["--prefab", "rig"]);
    assert_eq!(json["joints"], serde_json::json!(["root", "forearm"]));
    let fragment = json["fragment"].as_str().unwrap();
    let scene = |attached: &str, extra: &str| {
        format!(
            "{fragment}\n[[prefab.rig.part]]\nname = \"lamp\"\n\
             components.MeshRef = {{ mesh = \"cube\" }}\n\
             components.Material = {{ color = [1, 1, 1] }}\n\
             components.AttachedTo = {{ {attached} }}\n{extra}\n\
             [[entity]]\nname = \"rig\"\nprefab = \"rig\"\n\
             components.Transform = {{ position = [1.0, 0.0, 0.0] }}\n\n\
             [[system]]\nname = \"animation\"\n"
        )
    };
    let offset = "offset = { position = [0.0, 1.0, 0.0], scale = [0.5, 0.5, 0.5] }";
    let held = scene(&format!("joint = \"forearm\", {offset}"), "");
    let world = ok_json(inspect(&dir, &held, "30"));
    let lamp = named(&world, "rig/lamp");
    assert_eq!(lamp["AttachedTo"]["animator"], "rig/body");
    assert!(lamp.get("Animator").is_none() && lamp.get("PosedBy").is_none());
    // The forearm is at (1, 1, 0), 45 degrees about Z: a metre along its y.
    let near = |value: &Value, want: [f64; 4]| {
        let got: Vec<f64> = value
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect();
        assert!(
            got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-3),
            "{got:?}"
        );
    };
    let half = std::f64::consts::FRAC_1_SQRT_2;
    let transform = &lamp["Transform"];
    near(&transform["position"], [1.0 - half, 1.0 + half, 0.0, 0.0]);
    let eighth = std::f64::consts::FRAC_PI_8;
    near(
        &transform["rotation"],
        [0.0, 0.0, eighth.sin(), eighth.cos()],
    );
    near(&transform["scale"], [0.5, 0.5, 0.5, 0.0]);
    let test = ok_json(engine(
        &dir,
        &[
            "test",
            "--scene",
            "scene.toml",
            "--ticks",
            "30",
            "--assets-dir",
            "assets",
            "--format",
            "json",
        ],
    ));
    assert_eq!(test["status"], "pass");

    // A joint the skeleton hasn't, and an animator the scene hasn't.
    let fail = |attached: &str, extra: &str, code: &str, needle: &str| {
        let error = error_of(&inspect(&dir, &scene(attached, extra), "1"));
        assert_eq!(error["code"], code, "{error}");
        assert_eq!(error["context"]["entity"], "rig/lamp", "{error}");
        assert!(
            error["message"].as_str().unwrap().contains(needle),
            "{error}"
        );
    };
    let names = "no joint named 'hand' (joints: root, forearm)";
    fail("joint = \"hand\"", "", "ANIMATION_UNKNOWN_JOINT", names);
    let nobody = "joint = \"root\", animator = \"nobody\"";
    fail(nobody, "", "ANIMATION_UNKNOWN_ANIMATOR", "'nobody'");
    fail("offset = {}", "", "SCENE_COMPONENT_ERROR", "joint");
    let body = "components.RigidBody = { body_type = \"fixed\" }\n\
                components.Collider = { shape = { kind = \"sphere\", radius = 1.0 } }";
    fail(
        "joint = \"root\"",
        body,
        "SCENE_COMPONENT_CONFLICT",
        "AttachedTo",
    );
    // Kinematic with non-zero filter also conflicts; only query-only (`filter = 0`)
    // kinematic hitboxes are allowed on AttachedTo (ADR-0098 revisit).
    let solid_kinematic = "components.RigidBody = { body_type = \"kinematic_position_based\" }\n\
                           components.Collider = { shape = { kind = \"sphere\", radius = 0.2 } }";
    fail(
        "joint = \"root\"",
        solid_kinematic,
        "SCENE_COMPONENT_CONFLICT",
        "AttachedTo",
    );
    let query_hitbox = "components.RigidBody = { body_type = \"kinematic_position_based\" }\n\
                        components.Collider = { shape = { kind = \"sphere\", radius = 0.2 }, membership = 8, filter = 0 }";
    let hitbox_scene = format!(
        "{}\n[[system]]\nname = \"physics\"\n",
        scene("joint = \"forearm\"", query_hitbox)
    );
    let hb_world = ok_json(inspect(&dir, &hitbox_scene, "10"));
    assert_eq!(
        named(&hb_world, "rig/lamp")["AttachedTo"]["joint"],
        "forearm"
    );

    // A script moving it to a joint there isn't.
    std::fs::write(
        dir.join("drop.lua"),
        "function on_tick(c) return { AttachedTo = { joint = \"\" } } end\n",
    )
    .unwrap();
    let script = "components.Script = { path = \"drop.lua\", function = \"on_tick\" }";
    let error = error_of(&inspect(&dir, &scene("joint = \"root\"", script), "2"));
    assert_eq!(error["code"], "SCRIPT_COMPONENT_ERROR", "{error}");

    // Without a Transform there's nothing to place.
    let bare = "[[entity]]\nname = \"lamp\"\n\
                components.AttachedTo = { animator = \"rig/body\", joint = \"root\" }\n";
    let error = error_of(&inspect(&dir, bare, "1"));
    assert_eq!(error["code"], "SCENE_MISSING_COMPONENT", "{error}");
    std::fs::remove_dir_all(&dir).ok();
}

/// A skeleton stored without joint names says so (ADR-0098).
#[test]
fn a_nameless_skeleton_says_to_import_it_again() {
    let dir = scratch_dir("nameless");
    let json = import(&dir, &["--prefab", "rig"]);
    let store = engine_assets::AssetStore::new(dir.join("assets"));
    let hash = json["skeleton_hash"].as_str().unwrap();
    let mut skeleton = engine_assets::skeleton::decode(&store.get(hash).unwrap()).unwrap();
    skeleton.joints.iter_mut().for_each(|j| j.name = None);
    let old = store
        .put(&engine_assets::skeleton::encode(&skeleton).unwrap())
        .unwrap();
    let scene = format!(
        "{}\n[[entity]]\nname = \"rig\"\nprefab = \"rig\"\ncomponents.Transform = {{}}\n\n\
         [[entity]]\nname = \"lamp\"\ncomponents.Transform = {{}}\n\
         components.AttachedTo = {{ animator = \"rig/body\", joint = \"forearm\" }}\n\n\
         [[system]]\nname = \"animation\"\n",
        json["fragment"].as_str().unwrap().replace(hash, &old)
    );
    let error = error_of(&inspect(&dir, &scene, "1"));
    assert_eq!(error["code"], "ANIMATION_UNKNOWN_JOINT", "{error}");
    let message = error["message"].as_str().unwrap();
    assert!(message.contains("without joint names") && message.contains("import it again"));
    std::fs::remove_dir_all(&dir).ok();
}

/// Layers (ADR-0099) as a scene writes them: on an instance, over its clip,
/// for every part the animator poses; the same dump every run; and each way
/// of getting one wrong.
#[test]
fn layers_go_over_the_clip_and_bad_ones_fail_loudly() {
    let dir = scratch_dir("layers");
    let json = import(&dir, &["--prefab", "rig"]);
    let fragment = json["fragment"].as_str().unwrap();
    let scene = |layers: &str, extra: &str| {
        format!(
            "{fragment}\n[[entity]]\nname = \"rig\"\nprefab = \"rig\"\n\
             components.Transform = {{}}\n\
             components.Animator = {{ layers = [{layers}] }}\n{extra}\n\
             [[system]]\nname = \"animation\"\n"
        )
    };
    // At 0.5 s "bend" has the forearm at 45 degrees and "wave" at -45.
    let half = std::f64::consts::FRAC_1_SQRT_2;
    for (layer, want) in [
        ("{ clip = \"wave\", joint = \"forearm\" }", half),
        ("{ clip = \"wave\", weight = 0.5 }", 0.0),
        ("{ clip = \"wave\", weight = 0.0 }", -half),
        ("{ clip = \"wave\", mode = \"additive\" }", 0.0),
        ("{ clip = \"bend\", mode = \"additive\" }", -1.0),
    ] {
        let world = ok_json(inspect(&dir, &scene(layer, ""), "30"));
        let body = named(&world, "rig/body");
        let matrix = &body["JointPalette"]["matrices"][1];
        // The x of the forearm's own y axis: minus the sine of its angle.
        let x = matrix[1][0].as_f64().unwrap();
        assert!((x - want).abs() < 1e-3, "{layer}: {x}, not {want}");
        assert_eq!(
            named(&world, "rig/jacket")["JointPalette"],
            body["JointPalette"]
        );
        let sampled = &body["Animator"]["layers"][0]["sampled"];
        assert!((sampled["time"].as_f64().unwrap() - 0.5).abs() < 1e-5);
    }
    let test = ok_json(engine(
        &dir,
        &[
            "test",
            "--scene",
            "scene.toml",
            "--ticks",
            "30",
            "--assets-dir",
            "assets",
            "--format",
            "json",
        ],
    ));
    assert_eq!(test["status"], "pass");

    for (layer, code, needle) in [
        (
            "{ clip = \"run\" }",
            "SCENE_COMPONENT_ERROR",
            "layers[0]: the Animator has no clip named 'run' (clips: bend, wave)",
        ),
        (
            "{ clip = \"wave\", weight = 1.5 }",
            "SCENE_COMPONENT_ERROR",
            "weight must be from 0 to 1",
        ),
        (
            "{ clip = \"wave\", mask = \"forearm\" }",
            "SCENE_COMPONENT_ERROR",
            "mask",
        ),
        (
            "{ clip = \"wave\", joint = \"hand\" }",
            "ANIMATION_UNKNOWN_JOINT",
            "(joints: root, forearm)",
        ),
    ] {
        let error = error_of(&inspect(&dir, &scene(layer, ""), "1"));
        assert_eq!(error["code"], code, "{error}");
        assert_eq!(error["context"]["entity"], "rig/body", "{error}");
        let message = error["message"].as_str().unwrap();
        assert!(message.contains(needle), "{error}");
    }

    std::fs::write(
        dir.join("layer.lua"),
        "function on_tick(c) return { Animator = { layers = { { clip = \"wave\", fade = -1 } } } } end\n",
    )
    .unwrap();
    let script =
        "[entity.parts.body.components.Script]\npath = \"layer.lua\"\nfunction = \"on_tick\"\n";
    let error = error_of(&inspect(&dir, &scene("", script), "2"));
    assert_eq!(error["code"], "SCRIPT_COMPONENT_ERROR", "{error}");
    assert!(
        error["message"].as_str().unwrap().contains("fade must be"),
        "{error}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Footsteps (ADR-0101) through the binary: heard in the dump and in the
/// mix, at the speed they play; and what's wrong with them said.
#[test]
fn footsteps_are_heard_and_bad_ones_fail_loudly() {
    let dir = scratch_dir("footsteps");
    let json = import(&dir, &["--prefab", "rig"]);
    let fragment = json["fragment"].as_str().unwrap();
    // 0.2 s of a square wave, 16-bit mono at 44.1 kHz.
    let samples: Vec<u8> = (0..8820)
        .flat_map(|i| (if i / 50 % 2 == 0 { 8000i16 } else { -8000 }).to_le_bytes())
        .collect();
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + samples.len() as u32).to_le_bytes());
    wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    wav.extend(44100u32.to_le_bytes());
    wav.extend(88200u32.to_le_bytes());
    wav.extend(b"\x02\0\x10\0data");
    wav.extend((samples.len() as u32).to_le_bytes());
    wav.extend(&samples);
    let step = engine_assets::AssetStore::new(dir.join("assets"))
        .put(&wav)
        .unwrap();
    let scene = |steps: &str| {
        format!(
            "{fragment}\n[[entity]]\nname = \"rig\"\nprefab = \"rig\"\n\
             components.Transform = {{}}\n\
             components.Animator = {{ events = {{ bend = [{{ name = \"tap\", at = 0.25 }}] }} }}\n\
             [entity.parts.body.components.AudioSpatial]\n\
             [entity.parts.body.components.Footsteps]\n{steps}\n\
             [[entity]]\nname = \"camera\"\ncomponents.Transform = {{ position = [0, 0, 1] }}\n\
             components.Camera = {{ target = [0, 0, 0] }}\n\
             [[system]]\nname = \"animation\"\n[[system]]\nname = \"footsteps\"\n\
             [[system]]\nname = \"audio\"\n"
        )
    };
    let with = |feet: &str, pitch: &str| {
        format!(
            "feet = {{ tap = \"{feet}\" }}\nsurfaces = {{ floor = [\"{step}\"] }}\n\
             default = \"floor\"\npitch = [{pitch}, {pitch}]"
        )
    };

    let world = ok_json(inspect(&dir, &scene(&with("forearm", "1.0")), "60"));
    let last = &named(&world, "rig/body")["Footsteps"]["last"];
    assert_eq!(last["event"], "tap", "{last}");
    assert_eq!(last["surface"], "floor");
    assert_eq!(last["clip"], step.as_str());
    let common = [
        "--ticks",
        "60",
        "--assets-dir",
        "assets",
        "--format",
        "json",
    ];
    let test = ok_json(engine(
        &dir,
        &[&["test", "--scene", "scene.toml"], &common[..]].concat(),
    ));
    assert_eq!(test["status"], "pass");

    // Heard for 0.2 s as recorded, 0.1 s at twice the speed.
    for (pitch, want) in [("1.0", 0.2), ("2.0", 0.1)] {
        std::fs::write(dir.join("scene.toml"), scene(&with("forearm", pitch))).unwrap();
        ok_json(engine(
            &dir,
            &[&["mix", "scene.toml", "--to", "out.wav"], &common[..]].concat(),
        ));
        let mixed = std::fs::read(dir.join("out.wav")).unwrap();
        // Past the header; stereo, 16 bits.
        let loud = mixed[64..]
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|f| i16::from_le_bytes([f[0], f[1]]).unsigned_abs() > 50)
            .count() as f64
            / 44100.0;
        assert!((loud - want).abs() < 0.02, "at {pitch}: {loud} s");
    }

    for (steps, ticks, code, needle) in [
        (
            with("forearm", "9.0"),
            "1",
            "SCENE_COMPONENT_ERROR",
            "pitch must be",
        ),
        (
            with("forearm", "1.0") + "\nloud = 1",
            "1",
            "SCENE_COMPONENT_ERROR",
            "loud",
        ),
        (
            with("hand", "1.0"),
            "60",
            "ANIMATION_UNKNOWN_JOINT",
            "(joints: root, forearm)",
        ),
    ] {
        let error = error_of(&inspect(&dir, &scene(&steps), ticks));
        assert_eq!(error["code"], code, "{error}");
        assert_eq!(error["context"]["entity"], "rig/body", "{error}");
        assert!(
            error["message"].as_str().unwrap().contains(needle),
            "{error}"
        );
    }
    let bare = format!(
        "[[entity]]\nname = \"box\"\ncomponents.Transform = {{}}\n\
         [entity.components.Footsteps]\n{}\n",
        with("forearm", "1.0")
    );
    let error = error_of(&inspect(&dir, &bare, "1"));
    assert_eq!(error["code"], "SCENE_MISSING_COMPONENT", "{error}");
    assert_eq!(
        error["context"]["missing"][0], "Animator|LeggedLocomotion",
        "{error}"
    );
    std::fs::remove_dir_all(&dir).ok();
}
