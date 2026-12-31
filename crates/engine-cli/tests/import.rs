use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;

const BOX_TEXTURED: &str = "tests/fixtures/gltf/box_textured.gltf";

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("engine-cli-import-test-{}-{n}", std::process::id()))
}

fn count_files_recursive(dir: &std::path::Path) -> usize {
    if !dir.exists() {
        return 0;
    }
    let mut count = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        for entry in std::fs::read_dir(&current).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                stack.push(entry.path());
            } else {
                count += 1;
            }
        }
    }
    count
}

#[test]
fn import_emits_a_pasteable_scene_fragment() {
    let dir = scratch_dir();
    let assets_dir = dir.join("assets");
    let out = dir.join("fragment.toml");

    Command::cargo_bin("engine")
        .unwrap()
        .args([
            "import",
            BOX_TEXTURED,
            "--assets-dir",
            assets_dir.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ])
        .assert()
        .success();

    let fragment = std::fs::read_to_string(&out).unwrap();
    assert!(fragment.contains("[entity.components.MeshRef]"));
    assert!(fragment.contains("mesh = { asset = \""));
    assert!(fragment.contains("[entity.components.Material]"));
    assert!(fragment.contains("texture = \""));

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn reimporting_the_same_file_produces_no_spurious_diff_or_churn() {
    let dir = scratch_dir();
    let assets_dir = dir.join("assets");
    let out = dir.join("fragment.toml");

    let run_import = || {
        Command::cargo_bin("engine")
            .unwrap()
            .args([
                "import",
                BOX_TEXTURED,
                "--assets-dir",
                assets_dir.to_str().unwrap(),
                "--out",
                out.to_str().unwrap(),
            ])
            .assert()
            .success();
    };

    run_import();
    let first_fragment = std::fs::read_to_string(&out).unwrap();
    let first_file_count = count_files_recursive(&assets_dir);

    run_import();
    let second_fragment = std::fs::read_to_string(&out).unwrap();
    let second_file_count = count_files_recursive(&assets_dir);

    assert_eq!(
        first_fragment, second_fragment,
        "re-importing must produce byte-identical output"
    );
    assert_eq!(
        first_file_count, second_file_count,
        "re-importing must not add or change any files in the asset store"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn importing_a_multi_mesh_gltf_emits_one_entity_per_part() {
    let dir = scratch_dir();
    let assets_dir = dir.join("assets");
    let out = dir.join("fragment.toml");

    Command::cargo_bin("engine")
        .unwrap()
        .args([
            "import",
            "../engine-assets/tests/fixtures/multi_mesh.gltf",
            "--assets-dir",
            assets_dir.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ])
        .assert()
        .success();

    let fragment = std::fs::read_to_string(&out).unwrap();
    assert_eq!(fragment.matches("[[entity]]").count(), 2);
    // The nodes are unnamed, so the parts are named after their meshes
    // (ADR-0057).
    assert_eq!(fragment.matches("name = \"MeshA\"").count(), 1);
    assert_eq!(fragment.matches("name = \"MeshB\"").count(), 1);

    let hashes: Vec<&str> = fragment
        .lines()
        .filter_map(|l| l.strip_prefix("mesh = { asset = \""))
        .filter_map(|l| l.strip_suffix("\" }"))
        .collect();
    assert_eq!(hashes.len(), 2);
    assert_ne!(
        hashes[0], hashes[1],
        "the two meshes have distinct baked transforms, so distinct content hashes"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn importing_an_audio_file_emits_a_pasteable_scene_fragment() {
    let dir = scratch_dir();
    let assets_dir = dir.join("assets");
    let out = dir.join("fragment.toml");

    Command::cargo_bin("engine")
        .unwrap()
        .args([
            "import",
            "../engine-assets/tests/fixtures/sample.wav",
            "--assets-dir",
            assets_dir.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ])
        .assert()
        .success();

    let fragment = std::fs::read_to_string(&out).unwrap();
    assert!(fragment.contains("[entity.components.AudioSource]"));
    assert!(fragment.contains("clip = \""));

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn importing_an_unsupported_extension_is_a_structured_error() {
    let dir = scratch_dir();
    Command::cargo_bin("engine")
        .unwrap()
        .args([
            "import",
            "Cargo.toml",
            "--assets-dir",
            dir.join("assets").to_str().unwrap(),
        ])
        .assert()
        .failure()
        .stderr(predicates::str::contains("IMPORT_UNSUPPORTED_EXTENSION"));
}

/// A textured primitive without TEXCOORD_0 fails in the error envelope,
/// its context naming the node, primitive, material and textures.
#[test]
fn a_textured_primitive_without_uvs_fails_with_its_context() {
    let dir = scratch_dir();
    let src = dir.join("src");
    std::fs::create_dir_all(&src).unwrap();
    for file in ["BoxTextured0.bin", "CesiumLogoFlat.png"] {
        std::fs::copy(format!("tests/fixtures/gltf/{file}"), src.join(file)).unwrap();
    }
    let mut gltf: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(BOX_TEXTURED).unwrap()).unwrap();
    gltf["meshes"][0]["primitives"][0]["attributes"]
        .as_object_mut()
        .unwrap()
        .remove("TEXCOORD_0");
    let path = src.join("no_uvs.gltf");
    std::fs::write(&path, serde_json::to_string(&gltf).unwrap()).unwrap();

    let output = Command::cargo_bin("engine")
        .unwrap()
        .args([
            "import",
            path.to_str().unwrap(),
            "--assets-dir",
            dir.join("assets").to_str().unwrap(),
            "--format",
            "json",
        ])
        .assert()
        .failure()
        .get_output()
        .stderr
        .clone();
    let json: serde_json::Value = serde_json::from_slice(&output).unwrap();
    let error = &json["error"];
    assert_eq!(error["code"], "ASSET_GLTF_MISSING_UVS", "{json}");
    assert_eq!(error["context"]["node_index"], 1, "{json}");
    assert_eq!(error["context"]["primitive"], 0, "{json}");
    assert_eq!(
        error["context"]["textures"],
        serde_json::json!(["base_color"])
    );
    assert!(error["context"]["material"].is_string(), "{json}");
    std::fs::remove_dir_all(&dir).ok();
}

// ADR-0057: named parts, prefab and kit layouts, structured JSON.

const KIT: &str = "../engine-assets/tests/fixtures/kit.gltf";
const MULTI_MESH: &str = "../engine-assets/tests/fixtures/multi_mesh.gltf";

fn import_json(args: &[&str], assets_dir: &std::path::Path) -> serde_json::Value {
    let output = Command::cargo_bin("engine")
        .unwrap()
        .arg("import")
        .args(args)
        .args([
            "--assets-dir",
            assets_dir.to_str().unwrap(),
            "--format",
            "json",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    serde_json::from_slice(&output).unwrap()
}

fn inspect_names(scene: &std::path::Path) -> Vec<String> {
    let output = Command::cargo_bin("engine")
        .unwrap()
        .args([
            "inspect",
            "--scene",
            scene.to_str().unwrap(),
            "--ticks",
            "1",
        ])
        .args(["--format", "json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let dump: serde_json::Value = serde_json::from_slice(&output).unwrap();
    dump["entities"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["components"]["SceneName"].as_str().map(String::from))
        .collect()
}

#[test]
fn import_json_reports_every_hash_and_each_part_by_name_with_bounds() {
    let dir = scratch_dir();
    let json = import_json(&[KIT], &dir.join("assets"));
    assert_eq!(json["status"], "ok");
    assert_eq!(json["mesh_hashes"].as_array().unwrap().len(), 8);
    assert!(json["skin_hashes"].as_array().unwrap().is_empty());
    assert!(json.get("texture_hash").is_some() && json.get("audio_hash").is_some());
    let parts = json["parts"].as_array().unwrap();
    let names: Vec<&str> = parts.iter().map(|p| p["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        [
            "wall_window_01_frame",
            "wall_window_01_glass",
            "wall_window_02_frame",
            "wall_window_02_glass",
            "trim_end",
            "trim_end_2",
            "Cube_001",
            "node_5",
        ]
    );
    let first = &parts[0];
    assert_eq!(first["node"], "wall_window_01");
    assert_eq!(first["primitive"], "frame");
    assert_eq!(first["prefab"], serde_json::Value::Null);
    assert_eq!(first["material_name"], "kit_frame");
    assert_eq!(first["mesh_hash"], json["mesh_hashes"][0]);
    assert_eq!(
        first["bounds"]["min"],
        serde_json::json!([-3.5, -0.5, -0.5])
    );
    assert_eq!(first["bounds"]["max"], serde_json::json!([-2.5, 0.5, 0.5]));
    assert_eq!(
        first["node_transform"]["translation"],
        serde_json::json!([-3.0, 0.0, 0.0])
    );
    // The fragment names the entities the same way.
    let fragment = json["fragment"].as_str().unwrap();
    assert!(fragment.contains("name = \"wall_window_01_frame\""));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_kit_import_is_a_prefab_library_of_modules_at_their_origins() {
    let dir = scratch_dir();
    let assets_dir = dir.join("assets");
    let json = import_json(&[KIT, "--kit"], &assets_dir);
    let parts = json["parts"].as_array().unwrap();
    // Node space: every copy of the cube is one stored mesh, at its origin.
    assert!(parts
        .iter()
        .all(|p| p["mesh_hash"] == parts[0]["mesh_hash"]));
    assert!(parts
        .iter()
        .all(|p| p["bounds"]["min"] == serde_json::json!([-0.5, -0.5, -0.5])));
    assert_eq!(parts[0]["prefab"], "wall_window_01");
    let fragment = json["fragment"].as_str().unwrap();
    assert!(fragment.contains("[[prefab.wall_window_01.part]]\nname = \"glass\""));
    assert!(fragment.contains("[prefab.trim_end_2.components.MeshRef]"));
    assert!(!fragment.contains("[[entity]]\nname"));

    // It loads as a library: a scene places modules by name.
    std::fs::write(dir.join("kit.toml"), fragment).unwrap();
    let scene = dir.join("scene.toml");
    std::fs::write(
        &scene,
        r#"prefab_files = ["kit.toml"]

[[entity]]
name = "w"
prefab = "wall_window_02"
components.Transform = { position = [3.0, 0.0, 0.0] }

[[entity]]
name = "t"
prefab = "trim_end"
components.Transform = { position = [0.0, 3.0, 0.0] }
"#,
    )
    .unwrap();
    assert_eq!(inspect_names(&scene), ["w/frame", "w/glass", "t"]);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_prefab_import_is_one_prefab_with_the_default_imports_meshes() {
    let dir = scratch_dir();
    let assets_dir = dir.join("assets");
    let default = import_json(&[MULTI_MESH], &assets_dir);
    let prefab = import_json(&[MULTI_MESH, "--prefab", "pair"], &assets_dir);
    assert_eq!(default["mesh_hashes"], prefab["mesh_hashes"]);
    assert_eq!(prefab["parts"][1]["prefab"], "pair");
    let fragment = prefab["fragment"].as_str().unwrap();
    assert!(fragment.contains("[[prefab.pair.part]]\nname = \"MeshA\""));

    std::fs::write(dir.join("lib.toml"), fragment).unwrap();
    let scene = dir.join("scene.toml");
    std::fs::write(
        &scene,
        "prefab_files = [\"lib.toml\"]\n\n[[entity]]\nname = \"p\"\nprefab = \"pair\"\ncomponents.Transform = {}\n",
    )
    .unwrap();
    assert_eq!(inspect_names(&scene), ["p/MeshA", "p/MeshB"]);

    // A one-part file's prefab has no parts.
    let single = import_json(&[BOX_TEXTURED, "--prefab", "crate"], &assets_dir);
    let fragment = single["fragment"].as_str().unwrap();
    assert!(fragment.contains("[prefab.crate.components.MeshRef]"));
    assert!(!fragment.contains("[[prefab.crate.part]]"));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn import_layout_options_that_cant_apply_are_structured_errors() {
    let dir = scratch_dir();
    let assets_dir = dir.join("assets");
    const WAV: &str = "../engine-assets/tests/fixtures/sample.wav";
    const PNG: &str = "../engine-assets/tests/fixtures/CesiumLogoFlat.png";
    const HEIGHTS: &str = "../engine-assets/tests/fixtures/heightmap.png";
    let cases: [&[&str]; 15] = [
        &[KIT, "--kit", "--prefab", "x"],
        &[KIT, "--prefab", "two words"],
        &[KIT, "--prefab", ""],
        &["../engine-assets/tests/fixtures/sample.wav", "--kit"],
        &["../engine-assets/tests/fixtures/sample.wav", "--like", "x"],
        &[KIT, "--max-texture-size", "0"],
        &[
            "../engine-assets/tests/fixtures/sample.wav",
            "--max-texture-size",
            "64",
        ],
        &["no-such-sky.hdr", "--max-texture-size", "64"],
        &[WAV, "--compress-textures"],
        &["no-such-sky.hdr", "--compress-textures"],
        &[HEIGHTS, "--heightmap", "--compress-textures"],
        // A glTF's materials say what its textures hold.
        &[KIT, "--compress-textures", "--texture-use", "data"],
        &[WAV, "--compress-textures", "--texture-use", "data"],
        // Alone it would change nothing.
        &[PNG, "--texture-use", "data"],
        &[
            "../engine-assets/tests/fixtures/heightmap.png",
            "--heightmap",
            "--max-texture-size",
            "64",
        ],
    ];
    for args in cases {
        let output = Command::cargo_bin("engine")
            .unwrap()
            .arg("import")
            .args(args)
            .args([
                "--assets-dir",
                assets_dir.to_str().unwrap(),
                "--format",
                "json",
            ])
            .assert()
            .failure()
            .get_output()
            .stderr
            .clone();
        let error: serde_json::Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(error["error"]["code"], "IMPORT_INVALID_OPTIONS", "{args:?}");
        assert!(error["error"]["context"]["options"].is_array(), "{args:?}");
    }
    // Nothing was imported by any of them.
    assert!(!assets_dir.exists());
    std::fs::remove_dir_all(&dir).ok();
}

const FIGURE: &str = "../engine-assets/tests/fixtures/figure.glb";

/// `--max-texture-size` (ADR-0103) caps what's stored, says what it made
/// smaller, and leaves everything else, and an import without it, alone.
#[test]
fn a_texture_cap_changes_only_the_textures_over_it() {
    let dir = scratch_dir();
    let assets_dir = dir.join("assets");
    let plain = import_json(&[FIGURE], &assets_dir);
    let capped = import_json(&[FIGURE, "--max-texture-size", "32"], &assets_dir);
    let roomy = import_json(&[FIGURE, "--max-texture-size", "64"], &assets_dir);
    assert_eq!(roomy, plain);
    assert_eq!(plain["resized_textures"], serde_json::json!([]));
    assert_eq!(capped["mesh_hashes"], plain["mesh_hashes"]);
    let resized = capped["resized_textures"].as_array().unwrap();
    assert!(!resized.is_empty());
    for texture in resized {
        assert_eq!(texture["from"], serde_json::json!([64, 32]));
        assert_eq!(texture["to"], serde_json::json!([32, 16]));
        let hash = texture["hash"].as_str().unwrap();
        let stored = image::load_from_memory(
            &std::fs::read(assets_dir.join(&hash[..2]).join(hash)).unwrap(),
        )
        .unwrap();
        assert_eq!((stored.width(), stored.height()), (32, 16));
        assert!(capped["fragment"].as_str().unwrap().contains(hash));
    }

    // A loose image too.
    let image = dir.join("wide.png");
    image::RgbaImage::from_fn(300, 90, |x, _| image::Rgba([x as u8, 0, 0, 255]))
        .save(&image)
        .unwrap();
    let json = import_json(
        &[image.to_str().unwrap(), "--max-texture-size", "100"],
        &assets_dir,
    );
    assert_eq!(
        json["resized_textures"][0]["to"],
        serde_json::json!([100, 30])
    );
    assert_eq!(json["resized_textures"][0]["hash"], json["texture_hash"]);
    std::fs::remove_dir_all(&dir).ok();
}

/// `--compress-textures` (ADR-0106) stores a glTF's textures as BC7, says
/// so, and changes nothing else; the fragment draws. A loose image is
/// compressed as what it's said to hold, and drawn as anything else fails.
#[test]
fn compressed_textures_are_listed_and_draw() {
    let dir = scratch_dir();
    let assets_dir = dir.join("assets");
    let plain = import_json(&[FIGURE], &assets_dir);
    assert_eq!(plain["compressed_textures"], serde_json::json!([]));
    let json = import_json(&[FIGURE, "--compress-textures"], &assets_dir);
    assert_eq!(
        import_json(&[FIGURE, "--compress-textures"], &assets_dir),
        json
    );
    assert_eq!(json["mesh_hashes"], plain["mesh_hashes"]);
    assert_eq!(json["resized_textures"], serde_json::json!([]));
    let textures = json["compressed_textures"].as_array().unwrap();
    assert!(!textures.is_empty());
    let fragment = json["fragment"].as_str().unwrap();
    for texture in textures {
        assert!(texture["size"]
            .as_array()
            .unwrap()
            .iter()
            .all(|side| side == 64 || side == 32));
        assert_eq!(texture["use"], "color");
        assert!(fragment.contains(texture["hash"].as_str().unwrap()));
    }

    let image = dir.join("odd.png");
    image::RgbaImage::from_fn(70, 30, |x, _| image::Rgba([x as u8, 90, 0, 255]))
        .save(&image)
        .unwrap();
    let data = import_json(
        &[
            image.to_str().unwrap(),
            "--compress-textures",
            "--texture-use",
            "data",
        ],
        &assets_dir,
    );
    let hash = data["texture_hash"].as_str().unwrap();
    assert_eq!(
        data["compressed_textures"],
        serde_json::json!([{ "hash": hash, "size": [68, 28], "use": "data" }])
    );
    assert_eq!(
        data["resized_textures"],
        serde_json::json!([{ "hash": hash, "from": [70, 30], "to": [68, 28] }])
    );

    let view =
        "\n[[entity]]\nname = \"camera\"\ncomponents.Transform = { position = [1.0, 1.5, 3.0] }\n\
                components.Camera = { target = [0.0, 0.8, 0.0] }\n";
    let render = |name: &str, scene: String| {
        let path = dir.join(name);
        std::fs::write(&path, scene).unwrap();
        Command::cargo_bin("engine")
            .unwrap()
            .args(["render", path.to_str().unwrap(), "--ticks", "1", "--to"])
            .arg(dir.join("out.png"))
            .args(["--width", "32", "--height", "32", "--format", "json"])
            .arg("--assets-dir")
            .arg(&assets_dir)
            .assert()
    };
    render("figure.toml", format!("{fragment}{view}")).success();
    let cube = |slot: &str| {
        format!(
            "[[entity]]\nname = \"cube\"\ncomponents.Transform = {{}}\ncomponents.MeshRef = {{ mesh = \"cube\" }}\n\
             components.Material = {{ color = [1.0, 1.0, 1.0], {slot} = \"{hash}\" }}\n{view}"
        )
    };
    render("data.toml", cube("metallic_roughness_texture")).success();
    let stderr = render("color.toml", cube("texture"))
        .failure()
        .get_output()
        .stderr
        .clone();
    let error: serde_json::Value = serde_json::from_slice(&stderr).unwrap();
    assert_eq!(error["error"]["code"], "RENDER_TEXTURE_USE_MISMATCH");
    assert_eq!(
        error["error"]["context"],
        serde_json::json!({ "hash": hash, "stored": "data", "used": "color" })
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A skinned import's levels (ADR-0102) name each level's own joints and
/// weights, in the answer and in a fragment that loads and draws them; a
/// level that has a mesh but not those fails the load.
#[test]
fn a_skinned_import_with_levels_pastes_and_draws() {
    let dir = scratch_dir();
    let assets_dir = dir.join("assets");
    let json = import_json(&[FIGURE, "--lod"], &assets_dir);
    let fragment = json["fragment"].as_str().unwrap();
    let lod = &json["parts"][0]["lod"];
    assert!(lod["impostor"].is_null(), "{lod}");
    let levels = lod["levels"].as_array().unwrap();
    assert!(!levels.is_empty());
    for level in levels {
        let skin = level["skin_hash"].as_str().unwrap();
        assert!(
            fragment.contains(&format!("skin = \"{skin}\"")),
            "{fragment}"
        );
    }

    let scene = dir.join("figure.toml");
    let write = |fragment: &str, distance: f32| {
        std::fs::write(
            &scene,
            format!(
                "[[entity]]\nname = \"camera\"\n[entity.components.Transform]\nposition = [0.0, 1.0, {distance}]\n\
                 [entity.components.Camera]\ntarget = [0.0, 1.0, 0.0]\nfar = 1000.0\n\n{fragment}\n\n\
                 [[system]]\nname = \"animation\"\n"
            ),
        )
        .unwrap();
    };
    write(fragment, 3.0);
    let near = render_stats(&scene, &assets_dir);
    assert_eq!(near["main"]["levels"][0], 3, "{near}");
    write(fragment, 400.0);
    let far = render_stats(&scene, &assets_dir);
    // The hair is too small to have levels.
    assert_eq!(far["main"]["levels"][0], 1, "{far}");
    assert_eq!(far["main"]["levels"][levels.len()], 2, "{far}");

    let skin = levels[0]["skin_hash"].as_str().unwrap();
    write(
        &fragment.replacen(&format!(", skin = \"{skin}\""), "", 1),
        3.0,
    );
    let output = Command::cargo_bin("engine")
        .unwrap()
        .args(["inspect", "--format", "json", "--scene"])
        .arg(&scene)
        .assert()
        .failure()
        .get_output()
        .stderr
        .clone();
    let error: serde_json::Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(error["error"]["code"], "SCENE_COMPONENT_ERROR", "{error}");
    std::fs::remove_dir_all(&dir).ok();
}

/// `--like` (ADR-0097) keeps an earlier import's skeleton and clips where
/// this one's are the same but for their floats' last bits, and stores
/// what was changed. A store that isn't there fails.
#[test]
fn like_keeps_the_hashes_of_a_rig_whose_last_bits_moved() {
    let dir = scratch_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let fixtures = std::path::Path::new("../engine-assets/tests/fixtures");
    let skinned = fixtures.join("skinned.gltf");
    let first = import_json(&[skinned.to_str().unwrap()], &dir.join("first"));

    // The same file with the second key's turn, 45° about Z halved, moved:
    // `by` is added to each component's bits.
    let gltf = std::fs::read_to_string(&skinned).unwrap();
    let bytes = std::fs::read(fixtures.join("skinned.bin")).unwrap();
    let half = std::f32::consts::FRAC_1_SQRT_2.to_le_bytes();
    let variant = |name: &str, by: i32| {
        let mut moved = 0;
        let mut out = bytes.clone();
        for at in (0..bytes.len() - 3).step_by(4) {
            if bytes[at..at + 4] == half {
                let v = u32::from_le_bytes(half).wrapping_add_signed(by);
                out[at..at + 4].copy_from_slice(&v.to_le_bytes());
                moved += 1;
            }
        }
        assert!(moved > 0, "no such value in the buffer");
        let to = dir.join(name);
        std::fs::create_dir_all(&to).unwrap();
        std::fs::write(to.join("skinned.bin"), out).unwrap();
        std::fs::write(to.join("skinned.gltf"), &gltf).unwrap();
        to.join("skinned.gltf").to_str().unwrap().to_string()
    };
    let like = dir.join("first");
    let like = like.to_str().unwrap();
    let store = dir.join("second");
    for by in [-2, -1, 1, 2] {
        let again = import_json(&[&variant("nudged", by), "--like", like], &store);
        assert_eq!(again["skeleton_hash"], first["skeleton_hash"]);
        assert_eq!(again["clips"], first["clips"], "{by}");
        let hash = again["clip_hash"].as_str().unwrap();
        assert!(store.join(&hash[..2]).join(hash).is_file(), "not stored");
    }
    let edited = import_json(&[&variant("edited", 20_000), "--like", like], &store);
    assert_eq!(edited["skeleton_hash"], first["skeleton_hash"]);
    assert_ne!(edited["clip_hash"], first["clip_hash"]);

    let output = Command::cargo_bin("engine")
        .unwrap()
        .args(["import", skinned.to_str().unwrap(), "--format", "json"])
        .args(["--assets-dir", store.to_str().unwrap()])
        .args(["--like", dir.join("nowhere").to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let error: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["error"]["code"], "ASSET_IO_ERROR", "{error}");
    std::fs::remove_dir_all(&dir).ok();
}

/// A glTF with several animations (ADR-0061) imports one clip each:
/// `clips` lists them by name, `clip_hash` is the first, and the
/// fragment's Animator has them all by name and plays the first
/// (ADR-0087), still loading as a scene.
#[test]
fn every_animation_is_a_clip_in_the_json_and_the_fragment() {
    let dir = scratch_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let skinned = std::path::Path::new("../engine-assets/tests/fixtures");
    let mut gltf: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(skinned.join("skinned.gltf")).unwrap())
            .unwrap();
    let mut wave = gltf["animations"][0].clone();
    wave["name"] = "wave".into();
    gltf["animations"][0]["name"] = "bend".into();
    gltf["animations"].as_array_mut().unwrap().push(wave);
    std::fs::copy(skinned.join("skinned.bin"), dir.join("skinned.bin")).unwrap();
    let file = dir.join("two_clips.gltf");
    std::fs::write(&file, gltf.to_string()).unwrap();

    let json = import_json(&[file.to_str().unwrap()], &dir.join("assets"));
    let clips = json["clips"].as_array().unwrap();
    let names: Vec<&str> = clips.iter().map(|c| c["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["bend", "wave"]);
    assert_eq!(json["clip_hash"], clips[0]["hash"]);
    assert_eq!(clips[0]["duration"], 1.0);
    let fragment = json["fragment"].as_str().unwrap();
    for clip in clips {
        let line = format!(
            "{} = {}  # 1.000 s",
            clip["name"].as_str().unwrap(),
            clip["hash"]
        );
        assert!(fragment.contains(&line), "no '{line}' in:\n{fragment}");
    }
    assert!(fragment.contains("clip = \"bend\"\n"), "{fragment}");

    let scene = dir.join("scene.toml");
    std::fs::write(&scene, fragment).unwrap();
    assert_eq!(inspect_names(&scene), ["mesh"]);
    std::fs::remove_dir_all(&dir).ok();
}

// ADR-0068: levels of detail, generated at import.

/// Writes a UV sphere of radius 1 (`rings` x `2 * rings` quads, ~4,000
/// triangles at 32) as a glTF with its buffer beside it, and returns the
/// glTF's path.
fn write_sphere(dir: &std::path::Path, rings: u32) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let segments = rings * 2;
    let (mut positions, mut normals, mut indices) = (vec![], vec![], vec![]);
    for r in 0..=rings {
        let theta = std::f32::consts::PI * r as f32 / rings as f32;
        for s in 0..=segments {
            let phi = std::f32::consts::TAU * s as f32 / segments as f32;
            let p = [
                theta.sin() * phi.cos(),
                theta.cos(),
                theta.sin() * phi.sin(),
            ];
            positions.push(p);
            normals.push(p);
        }
    }
    let row = segments + 1;
    for r in 0..rings {
        for s in 0..segments {
            let (a, b) = (r * row + s, (r + 1) * row + s);
            indices.extend([a, a + 1, b, a + 1, b + 1, b]);
        }
    }
    let mut bin: Vec<u8> = vec![];
    for p in positions.iter().chain(&normals) {
        for c in p {
            bin.extend(c.to_le_bytes());
        }
    }
    let index_offset = bin.len();
    for i in &indices {
        bin.extend(i.to_le_bytes());
    }
    std::fs::write(dir.join("sphere.bin"), &bin).unwrap();
    let n = positions.len();
    let gltf = serde_json::json!({
        "asset": {"version": "2.0"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"name": "ball", "mesh": 0}],
        "meshes": [{"name": "ball", "primitives": [{
            "attributes": {"POSITION": 0, "NORMAL": 1}, "indices": 2}]}],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": n, "type": "VEC3",
             "min": [-1.0, -1.0, -1.0], "max": [1.0, 1.0, 1.0]},
            {"bufferView": 1, "componentType": 5126, "count": n, "type": "VEC3"},
            {"bufferView": 2, "componentType": 5125, "count": indices.len(), "type": "SCALAR"}
        ],
        "bufferViews": [
            {"buffer": 0, "byteOffset": 0, "byteLength": n * 12},
            {"buffer": 0, "byteOffset": n * 12, "byteLength": n * 12},
            {"buffer": 0, "byteOffset": index_offset, "byteLength": indices.len() * 4}
        ],
        "buffers": [{"uri": "sphere.bin", "byteLength": bin.len()}]
    });
    let path = dir.join("sphere.gltf");
    std::fs::write(&path, serde_json::to_string(&gltf).unwrap()).unwrap();
    path
}

fn render_stats(scene: &std::path::Path, assets_dir: &std::path::Path) -> serde_json::Value {
    let out = scene.with_extension("png");
    let output = Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            scene.to_str().unwrap(),
            "--to",
            out.to_str().unwrap(),
        ])
        .args(["--assets-dir", assets_dir.to_str().unwrap()])
        .args(["--width", "64", "--height", "64", "--format", "json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let json: serde_json::Value = serde_json::from_slice(&output).unwrap();
    json["stats"].clone()
}

#[test]
fn lod_imports_coarser_levels_that_a_scene_draws_by_screen_size() {
    let dir = scratch_dir();
    let assets_dir = dir.join("assets");
    let sphere = write_sphere(&dir.join("src"), 32);

    // Without --lod, no levels, but the triangle count.
    let plain = import_json(&[sphere.to_str().unwrap()], &assets_dir);
    assert_eq!(plain["parts"][0]["triangles"], 32 * 64 * 2);
    assert!(plain["parts"][0]["lod"].is_null());
    assert!(!plain["fragment"].as_str().unwrap().contains("lod"));

    let json = import_json(&[sphere.to_str().unwrap(), "--lod"], &assets_dir);
    let part = &json["parts"][0];
    // The same mesh, with levels of about a quarter the triangles each,
    // switching at falling screen sizes.
    assert_eq!(part["mesh_hash"], plain["parts"][0]["mesh_hash"]);
    let lod = &part["lod"];
    // The sphere around the part's bounds, the unit cube's.
    assert!(
        (lod["radius"].as_f64().unwrap() - 3f64.sqrt()).abs() < 0.01,
        "{lod}"
    );
    let levels = lod["levels"].as_array().unwrap();
    assert!(levels.len() >= 2, "{lod}");
    let (mut triangles, mut below) = (part["triangles"].as_u64().unwrap(), f64::INFINITY);
    for level in levels {
        assert_eq!(level["method"], "simplify");
        let t = level["triangles"].as_u64().unwrap();
        let b = level["below"].as_f64().unwrap();
        assert!(t < triangles && b <= below * 0.8, "{lod}");
        assert!(level["error"].as_f64().unwrap() >= 0.0);
        let hash = level["mesh_hash"].as_str().unwrap();
        assert!(assets_dir.join(&hash[..2]).join(hash).exists(), "{hash}");
        (triangles, below) = (t, b);
    }
    let fragment = json["fragment"].as_str().unwrap();
    assert!(fragment.contains("lod = { center = "), "{fragment}");

    // Pasted into a scene, near and far: the near one draws the mesh
    // itself, the far one its coarsest level.
    let entity = fragment.replacen("name = \"ball\"", "name = \"near\"", 1);
    let far = fragment
        .replacen("name = \"ball\"", "name = \"far\"", 1)
        .replacen(
            "position = [0.0, 0.0, 0.0]",
            "position = [0.0, 0.0, -400.0]",
            1,
        );
    let scene = dir.join("balls.toml");
    std::fs::write(
        &scene,
        format!(
            "[[entity]]\nname = \"camera\"\n[entity.components.Transform]\nposition = [0.0, 0.0, 4.0]\n\
             [entity.components.Camera]\ntarget = [0.0, 0.0, 0.0]\nfar = 1000.0\n\n{entity}\n{far}"
        ),
    )
    .unwrap();
    let stats = render_stats(&scene, &assets_dir);
    let drawn = stats["main"]["levels"].as_array().unwrap();
    assert_eq!(drawn[0], 1, "{stats}");
    assert_eq!(drawn[levels.len()], 1, "{stats}");
    assert_eq!(stats["main"]["instances"], 2, "{stats}");
    assert_eq!(stats["drawables"], 2, "{stats}");

    // The kit layout carries the levels too.
    let kit = import_json(&[sphere.to_str().unwrap(), "--kit", "--lod"], &assets_dir);
    assert!(kit["fragment"]
        .as_str()
        .unwrap()
        .contains("lod = { center = "));
    assert_eq!(kit["parts"][0]["lod"]["levels"], part["lod"]["levels"]);

    // --lod on a file that isn't glTF.
    let output = Command::cargo_bin("engine")
        .unwrap()
        .args([
            "import",
            "../engine-assets/tests/fixtures/sample.wav",
            "--lod",
        ])
        .args([
            "--assets-dir",
            assets_dir.to_str().unwrap(),
            "--format",
            "json",
        ])
        .assert()
        .failure()
        .get_output()
        .stderr
        .clone();
    let error: serde_json::Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(error["error"]["code"], "IMPORT_INVALID_OPTIONS");
    std::fs::remove_dir_all(&dir).ok();
}

/// An object of at least `IMPOSTOR_MIN_TRIANGLES` gets an impostor as its
/// last level (ADR-0069): its atlases in the store, in the JSON and the
/// fragment, and drawn for the far copy.
#[test]
fn lod_bakes_an_impostor_for_a_detailed_object_that_a_far_copy_draws() {
    let dir = scratch_dir();
    let assets_dir = dir.join("assets");
    // 104 rings: 43,264 triangles.
    let sphere = write_sphere(&dir.join("src"), 104);
    let json = import_json(&[sphere.to_str().unwrap(), "--lod"], &assets_dir);
    let lod = &json["parts"][0]["lod"];
    let impostor = &lod["impostor"];
    let below = impostor["below"].as_f64().unwrap();
    assert!(below > 0.0 && below < 1.0, "{lod}");
    assert_eq!(impostor["views"], 8, "{lod}");
    for key in ["color_hash", "normal_hash"] {
        let hash = impostor[key].as_str().unwrap();
        let image = image::load_from_memory(
            &std::fs::read(assets_dir.join(&hash[..2]).join(hash)).unwrap(),
        )
        .unwrap();
        assert_eq!(image.width(), image.height(), "{key}");
    }
    // Every level switches before the impostor, by the crossfade margin.
    let levels = lod["levels"].as_array().unwrap();
    for level in levels {
        assert!(
            level["below"].as_f64().unwrap() * 0.8 >= below - 1e-6,
            "{lod}"
        );
    }
    let fragment = json["fragment"].as_str().unwrap();
    assert!(
        fragment.contains(&format!(
            "impostor = {{ color = \"{}\", normal = \"{}\", views = 8 }}",
            impostor["color_hash"].as_str().unwrap(),
            impostor["normal_hash"].as_str().unwrap()
        )),
        "{fragment}"
    );
    // The same bytes again: the bake is deterministic.
    let again = import_json(&[sphere.to_str().unwrap(), "--lod"], &assets_dir);
    assert_eq!(again["parts"][0]["lod"], *lod);

    // A near copy draws the mesh, a far one the impostor, the last level.
    let entity = fragment.replacen("name = \"ball\"", "name = \"near\"", 1);
    let far = fragment
        .replacen("name = \"ball\"", "name = \"far\"", 1)
        .replacen(
            "position = [0.0, 0.0, 0.0]",
            "position = [0.0, 0.0, -400.0]",
            1,
        );
    let scene = dir.join("balls.toml");
    std::fs::write(
        &scene,
        format!(
            "[[entity]]\nname = \"camera\"\n[entity.components.Transform]\nposition = [0.0, 0.0, 4.0]\n\
             [entity.components.Camera]\ntarget = [0.0, 0.0, 0.0]\nfar = 1000.0\n\n{entity}\n{far}"
        ),
    )
    .unwrap();
    let stats = render_stats(&scene, &assets_dir);
    let drawn = stats["main"]["levels"].as_array().unwrap();
    assert_eq!(drawn[0], 1, "{stats}");
    assert_eq!(drawn[levels.len() + 1], 1, "{stats}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn levels_that_cant_be_drawn_fail_the_scene_load() {
    let dir = scratch_dir();
    std::fs::create_dir_all(&dir).unwrap();
    for (what, lod) in [
        (
            "rising sizes",
            "{ center = [0, 0, 0], radius = 1, levels = [{ below = 0.2 }, { below = 0.3 }] }",
        ),
        (
            "crossfades overlapping",
            "{ center = [0, 0, 0], radius = 1, levels = [{ below = 0.2 }, { below = 0.19 }] }",
        ),
        (
            "no radius",
            "{ center = [0, 0, 0], radius = 0, levels = [{ below = 0.2 }] }",
        ),
        (
            "no levels",
            "{ center = [0, 0, 0], radius = 1, levels = [] }",
        ),
        (
            "a tangent without a mesh",
            "{ center = [0, 0, 0], radius = 1, levels = [{ below = 0.2, tangent = \"ab\" }] }",
        ),
        (
            "an unknown key",
            "{ center = [0, 0, 0], radius = 1, levels = [{ below = 0.2, mseh = \"ab\" }] }",
        ),
        (
            "an impostor and a mesh",
            "{ center = [0, 0, 0], radius = 1, levels = [{ below = 0.2, mesh = \"ab\", impostor = { color = \"cd\", normal = \"ef\", views = 8 } }] }",
        ),
        (
            "an impostor before the last level",
            "{ center = [0, 0, 0], radius = 1, levels = [{ below = 0.2, impostor = { color = \"cd\", normal = \"ef\", views = 8 } }, { below = 0.1 }] }",
        ),
        (
            "an impostor of one view",
            "{ center = [0, 0, 0], radius = 1, levels = [{ below = 0.2, impostor = { color = \"cd\", normal = \"ef\", views = 1 } }] }",
        ),
    ] {
        let scene = dir.join("bad.toml");
        std::fs::write(
            &scene,
            format!(
                "[[entity]]\nname = \"ball\"\ncomponents.Transform = {{}}\n\
                 components.Material = {{}}\ncomponents.MeshRef = {{ mesh = \"sphere\", lod = {lod} }}\n"
            ),
        )
        .unwrap();
        let output = Command::cargo_bin("engine")
            .unwrap()
            .args([
                "inspect",
                "--scene",
                scene.to_str().unwrap(),
                "--format",
                "json",
            ])
            .assert()
            .failure()
            .get_output()
            .stderr
            .clone();
        let error: serde_json::Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(
            error["error"]["code"], "SCENE_COMPONENT_ERROR",
            "{what}: {error}"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// A 16-bit grayscale PNG `side` samples square, its height rising with x.
fn write_heightmap(dir: &std::path::Path, side: u32) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let image = image::ImageBuffer::<image::Luma<u16>, Vec<u16>>::from_fn(side, side, |x, _| {
        image::Luma([(x * 65535 / (side - 1)) as u16])
    });
    let path = dir.join("heights.png");
    image.save(&path).unwrap();
    path
}

/// `--heightmap` (ADR-0070) stores a grayscale image as a terrain's
/// heights: a 16-bit PNG byte for byte, its hash and samples in the JSON,
/// and a fragment that loads, draws as terrain chunks and is solid ground.
#[test]
fn a_heightmap_imports_as_a_terrain_that_draws_and_collides() {
    let dir = scratch_dir();
    let assets_dir = dir.join("assets");
    let png = write_heightmap(&dir, 129);
    let json = import_json(&[png.to_str().unwrap(), "--heightmap"], &assets_dir);
    let hash = json["heightmap_hash"].as_str().unwrap().to_string();
    assert_eq!(json["heightmap_samples"], serde_json::json!([129, 129]));
    // An L16 PNG is stored as it is.
    let bytes = std::fs::read(&png).unwrap();
    let stored = std::fs::read(assets_dir.join(&hash[..2]).join(&hash)).unwrap();
    assert_eq!(bytes, stored);
    let fragment = json["fragment"].as_str().unwrap();
    assert!(fragment.contains("kind = \"terrain\""), "{fragment}");

    // The fragment as a scene: a camera, a ball dropped on the slope.
    let scene = dir.join("terrain.toml");
    std::fs::write(
        &scene,
        format!(
            "{}\n{fragment}\n{}",
            r#"[[entity]]
name = "camera"
components.Transform = { position = [-80.0, 60.0, 0.0] }
components.Camera = { target = [0.0, 30.0, 0.0] }
"#,
            r#"[[entity]]
name = "ball"
components.Transform = { position = [32.0, 80.0, 0.0] }
components.RigidBody = { body_type = "dynamic" }
components.Collider = { shape = { kind = "sphere", radius = 0.5 } }

[[system]]
name = "physics"
"#
        ),
    )
    .unwrap();
    let to = dir.join("terrain.png");
    let output = Command::cargo_bin("engine")
        .unwrap()
        .args(["render", scene.to_str().unwrap(), "--to"])
        .arg(&to)
        .args(["--assets-dir", assets_dir.to_str().unwrap()])
        .args(["--ticks", "1", "--format", "json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let render: serde_json::Value = serde_json::from_slice(&output).unwrap();
    // 128 cells a side: 2 x 2 chunks.
    assert_eq!(render["stats"]["terrain_chunks"], 4, "{render}");
    assert_eq!(render["stats"]["drawables"], 4, "{render}");

    // The ball comes to rest on the slope: x = 32 is three quarters of
    // the way up the 100 m range.
    let output = Command::cargo_bin("engine")
        .unwrap()
        .args(["run", scene.to_str().unwrap()])
        .args(["--assets-dir", assets_dir.to_str().unwrap()])
        .args(["--ticks", "240", "--format", "json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let run: serde_json::Value = serde_json::from_slice(&output).unwrap();
    let ball = run["world"]["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["components"]["SceneName"] == "ball")
        .unwrap()["components"]["Transform"]["position"]
        .clone();
    let (x, y) = (ball[0].as_f64().unwrap(), ball[1].as_f64().unwrap());
    let ground = (x + 64.0) / 128.0 * 100.0;
    assert!(
        y > ground && y < ground + 1.0,
        "ball at {ball}, ground {ground}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A heightmap must be grayscale, and `--heightmap` takes no glTF layout.
#[test]
fn heightmap_imports_that_cant_apply_are_structured_errors() {
    let dir = scratch_dir();
    let assets_dir = dir.join("assets");
    std::fs::create_dir_all(&dir).unwrap();
    let color = dir.join("color.png");
    image::RgbImage::from_fn(8, 8, |x, _| image::Rgb([x as u8 * 30, 0, 0]))
        .save(&color)
        .unwrap();
    let png = write_heightmap(&dir, 9);
    let cases: [(Vec<&str>, &str); 3] = [
        (
            vec![color.to_str().unwrap(), "--heightmap"],
            "ASSET_HEIGHTMAP_ERROR",
        ),
        (
            vec![png.to_str().unwrap(), "--heightmap", "--kit"],
            "IMPORT_INVALID_OPTIONS",
        ),
        (vec![BOX_TEXTURED, "--heightmap"], "IMPORT_INVALID_OPTIONS"),
    ];
    for (args, code) in cases {
        let output = Command::cargo_bin("engine")
            .unwrap()
            .arg("import")
            .args(&args)
            .args([
                "--assets-dir",
                assets_dir.to_str().unwrap(),
                "--format",
                "json",
            ])
            .assert()
            .failure()
            .get_output()
            .stderr
            .clone();
        let error: serde_json::Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(error["error"]["code"], code, "{args:?}: {error}");
    }
    std::fs::remove_dir_all(&dir).ok();
}
