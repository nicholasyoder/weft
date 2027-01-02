use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use engine_assets::{
    animation, import_audio, import_font, import_gltf, import_gltf_with, import_texture, mesh,
    skeleton, skin, AlphaMode, AssetStore, GltfImportOptions, MeshSpace, UvTransform,
};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn scratch_store_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("engine-assets-test-{}-{n}", std::process::id()))
}

fn count_files(dir: &Path) -> usize {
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
fn put_is_idempotent_and_content_addressed() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(&dir);
    let hash_a = store.put(b"hello world").unwrap();
    let hash_b = store.put(b"hello world").unwrap();
    assert_eq!(hash_a, hash_b);
    assert_eq!(count_files(&dir), 1);
    assert_eq!(store.get(&hash_a).unwrap(), b"hello world");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn importing_a_gltf_twice_produces_the_same_mesh_hash() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(&dir);
    let first = import_gltf(&fixture("box.gltf"), &store).unwrap();
    let second = import_gltf(&fixture("box.gltf"), &store).unwrap();
    assert_eq!(first.parts.len(), 1);
    assert_eq!(first.parts[0].mesh_hash, second.parts[0].mesh_hash);
    assert_eq!(first.parts[0].base_color, [0.8, 0.0, 0.0]);
    assert_eq!(first.parts[0].texture_hash, None);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn importing_a_skinned_gltf_twice_produces_the_same_clip_hash() {
    // Regression test for the 2026-09-02 finding that `AnimationClip.tracks`
    // was collected from a `HashMap` with no sort before hashing, making the
    // content hash nondeterministic across runs — see
    // docs/roadmap/known-issues.md. The fixture only has one animated joint
    // today, so this alone wouldn't reliably have caught the bug (see
    // `gltf_import`'s own `tracks_sorted_by_joint` unit test for a direct,
    // multi-joint-order-independent check of the actual invariant); kept
    // here too since it's the same "import is idempotent" contract every
    // other asset type in this file already asserts for its own hash.
    let dir = scratch_store_dir();
    let store = AssetStore::new(&dir);
    let first = import_gltf(&fixture("skinned.gltf"), &store).unwrap();
    let second = import_gltf(&fixture("skinned.gltf"), &store).unwrap();
    assert_eq!(first.clip_hash, second.clip_hash);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn importing_a_textured_gltf_produces_a_texture_hash_and_stores_a_png() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(&dir);
    let imported = import_gltf(&fixture("box_textured.gltf"), &store).unwrap();
    let texture_hash = imported.parts[0]
        .texture_hash
        .clone()
        .expect("expected an embedded texture");
    let bytes = store.get(&texture_hash).unwrap();
    let decoded = image::load_from_memory(&bytes).unwrap();
    assert!(decoded.width() > 0 && decoded.height() > 0);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn importing_a_gltf_with_a_metallic_roughness_texture_stores_it_distinctly_from_base_color() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(&dir);
    let imported = import_gltf(&fixture("box_textured_mr.gltf"), &store).unwrap();
    let part = &imported.parts[0];
    let base_color_hash = part
        .texture_hash
        .clone()
        .expect("expected a base color texture");
    let mr_hash = part
        .metallic_roughness_texture_hash
        .clone()
        .expect("expected a metallic-roughness texture");
    assert_ne!(base_color_hash, mr_hash);
    assert_eq!(part.metallic_factor, 1.0);
    assert_eq!(part.roughness_factor, 1.0);
    let bytes = store.get(&mr_hash).unwrap();
    let decoded = image::load_from_memory(&bytes).unwrap();
    assert!(decoded.width() > 0 && decoded.height() > 0);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn importing_a_gltf_with_a_normal_map_generates_one_tangent_per_vertex() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(&dir);
    let imported = import_gltf(&fixture("box_normal_map.gltf"), &store).unwrap();
    let part = &imported.parts[0];
    let normal_hash = part
        .normal_texture_hash
        .clone()
        .expect("expected a normal map texture");
    let tangent_hash = part
        .tangent_hash
        .clone()
        .expect("expected generated tangents");
    assert_eq!(part.normal_scale, 1.0);

    let bytes = store.get(&normal_hash).unwrap();
    let decoded = image::load_from_memory(&bytes).unwrap();
    assert!(decoded.width() > 0 && decoded.height() > 0);

    let mesh_data = mesh::decode(&store.get(&part.mesh_hash).unwrap()).unwrap();
    let tangent_data = engine_assets::tangent::decode(&store.get(&tangent_hash).unwrap()).unwrap();
    assert_eq!(tangent_data.tangents.len(), mesh_data.positions.len());
    for t in &tangent_data.tangents {
        for c in t {
            assert!(c.is_finite());
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// ADR-0037: `emissiveFactor` times `KHR_materials_emissive_strength`
/// becomes one HDR factor (`[1, 0.5, 0.25] × 4`), and `emissiveTexture` is
/// stored like any other texture.
#[test]
fn importing_an_emissive_gltf_folds_the_strength_into_the_factor() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(&dir);
    let imported = import_gltf(&fixture("box_emissive.gltf"), &store).unwrap();
    let part = &imported.parts[0];
    assert_eq!(part.emissive, [4.0, 2.0, 1.0]);
    let emissive_hash = part
        .emissive_texture_hash
        .clone()
        .expect("expected an emissive texture");
    let decoded = image::load_from_memory(&store.get(&emissive_hash).unwrap()).unwrap();
    assert!(decoded.width() > 0 && decoded.height() > 0);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn importing_a_non_emissive_gltf_leaves_emissive_zero() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(&dir);
    let imported = import_gltf(&fixture("box_textured_mr.gltf"), &store).unwrap();
    assert_eq!(imported.parts[0].emissive, [0.0, 0.0, 0.0]);
    assert_eq!(imported.parts[0].emissive_texture_hash, None);
    std::fs::remove_dir_all(&dir).ok();
}

/// ADR-0043: `occlusionTexture` is stored with its `strength`. In
/// `box_orm.gltf` it names the same image as `metallicRoughnessTexture`
/// (an ORM map), so both land on the same content hash.
#[test]
fn importing_an_orm_gltf_shares_the_occlusion_and_metallic_roughness_texture() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(&dir);
    let imported = import_gltf(&fixture("box_orm.gltf"), &store).unwrap();
    let part = &imported.parts[0];
    assert_eq!(part.occlusion_strength, 0.5);
    let occlusion = part
        .occlusion_texture_hash
        .clone()
        .expect("expected an occlusion texture");
    assert_eq!(Some(occlusion), part.metallic_roughness_texture_hash);
    std::fs::remove_dir_all(&dir).ok();
}

/// glTF says a `metallicRoughnessTexture`'s R channel is unused, so a file
/// that doesn't name an `occlusionTexture` gets none, even if its texture
/// is really an ORM map (as Poly Haven's are).
#[test]
fn importing_a_gltf_without_an_occlusion_texture_infers_none() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(&dir);
    let imported = import_gltf(&fixture("box_textured_mr.gltf"), &store).unwrap();
    assert_eq!(imported.parts[0].occlusion_texture_hash, None);
    assert_eq!(imported.parts[0].occlusion_strength, 1.0);
    std::fs::remove_dir_all(&dir).ok();
}

/// ADR-0048: `alphaMode`, `alphaCutoff` and `baseColorFactor`'s alpha
/// carry over, and the base color texture keeps its own alpha (stored as
/// RGBA, untouched).
#[test]
fn importing_a_mask_gltf_keeps_its_mode_cutoff_and_alpha() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(&dir);
    let imported = import_gltf(&fixture("box_alpha_mask.gltf"), &store).unwrap();
    let part = &imported.parts[0];
    assert_eq!(part.alpha_mode, AlphaMode::Mask);
    assert_eq!(part.alpha_cutoff, 0.3);
    assert_eq!(part.alpha, 0.75);
    assert_eq!(part.base_color, [1.0, 0.9, 0.8]);
    let texture = part.texture_hash.clone().expect("expected a texture");
    let decoded = image::load_from_memory(&store.get(&texture).unwrap())
        .unwrap()
        .into_rgba8();
    let alphas: Vec<u8> = (0..8).map(|x| decoded.get_pixel(x, 0).0[3]).collect();
    assert_eq!(alphas, [0, 36, 73, 109, 146, 182, 219, 255]);
    std::fs::remove_dir_all(&dir).ok();
}

/// glTF's defaults: a `BLEND` material without a factor has alpha 1 and
/// the default cutoff (unused), and a material without `alphaMode` is
/// opaque.
#[test]
fn importing_blend_and_opaque_gltfs_uses_gltfs_alpha_defaults() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(&dir);
    let blend = import_gltf(&fixture("box_alpha_blend.gltf"), &store).unwrap();
    let part = &blend.parts[0];
    assert_eq!(
        (part.alpha_mode, part.alpha, part.alpha_cutoff),
        (AlphaMode::Blend, 1.0, 0.5)
    );
    let opaque = import_gltf(&fixture("box_textured.gltf"), &store).unwrap();
    assert_eq!(opaque.parts[0].alpha_mode, AlphaMode::Opaque);
    assert_eq!(AlphaMode::Blend.as_str(), "blend");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn multi_primitive_gltf_imports_one_part_per_primitive() {
    // `multi_primitive.gltf` is one mesh with two primitives, reachable
    // through a matrix-transformed parent node — exercises both the
    // primitive loop and transform-baking-through-a-parent-node paths (see
    // ADR-0020).
    let dir = scratch_store_dir();
    let store = AssetStore::new(&dir);
    let imported = import_gltf(&fixture("multi_primitive.gltf"), &store).unwrap();
    // Both primitives reference identical attribute/index accessors under
    // the same node, so they're expected to converge on the same
    // content-addressed mesh hash — the point of this fixture is exercising
    // the primitive loop and transform baking, not distinct geometry.
    assert_eq!(imported.parts.len(), 2);
    assert_eq!(imported.parts[0].mesh_hash, imported.parts[1].mesh_hash);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn multi_mesh_gltf_imports_one_part_per_mesh() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(&dir);
    let imported = import_gltf(&fixture("multi_mesh.gltf"), &store).unwrap();
    assert_eq!(imported.parts.len(), 2);
    assert_ne!(imported.parts[0].mesh_hash, imported.parts[1].mesh_hash);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_mesh_referenced_by_two_nodes_is_a_structured_error() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(&dir);
    let err = import_gltf(&fixture("duplicate_mesh_reference.gltf"), &store).unwrap_err();
    assert_eq!(err.code(), "ASSET_GLTF_UNSUPPORTED");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn missing_normals_gltf_is_a_structured_error() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(&dir);
    let err = import_gltf(&fixture("missing_normals.gltf"), &store).unwrap_err();
    assert_eq!(err.code(), "ASSET_GLTF_UNSUPPORTED");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_non_indexed_gltf_draws_its_vertices_in_order() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(&dir);
    let asset = import_gltf(&fixture("non_indexed.gltf"), &store).unwrap();
    let data = mesh::decode(&store.get(&asset.parts[0].mesh_hash).unwrap()).unwrap();
    assert_eq!(data.indices, (0..24).collect::<Vec<u32>>());
    std::fs::remove_dir_all(&dir).ok();
}

/// `box.gltf` with its JSON changed by `edit`, written beside a copy of
/// its buffer.
fn box_variant(dir: &Path, edit: impl FnOnce(&mut serde_json::Value)) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::copy(fixture("Box0.bin"), dir.join("Box0.bin")).unwrap();
    let mut gltf: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(fixture("box.gltf")).unwrap()).unwrap();
    edit(&mut gltf);
    let path = dir.join("variant.gltf");
    std::fs::write(&path, serde_json::to_string(&gltf).unwrap()).unwrap();
    path
}

#[test]
fn a_primitive_the_engine_cant_draw_is_a_structured_error() {
    type Edit = fn(&mut serde_json::Value);
    let cases: [(Edit, &str); 4] = [
        (
            |g| g["meshes"][0]["primitives"][0]["mode"] = 1.into(),
            "mode",
        ),
        (|g| g["accessors"][0]["count"] = 35.into(), "35 indices"),
        (
            |g| {
                g["accessors"][1]["count"] = 20.into();
                g["accessors"][2]["count"] = 20.into();
            },
            "past its 20 vertices",
        ),
        (|g| g["accessors"][1]["count"] = 20.into(), "NORMAL"),
    ];
    for (i, (edit, expected)) in cases.into_iter().enumerate() {
        let dir = scratch_store_dir();
        let path = box_variant(&dir.join("src"), edit);
        let err = import_gltf(&path, &AssetStore::new(dir.join("store"))).unwrap_err();
        assert_eq!(err.code(), "ASSET_GLTF_UNSUPPORTED", "case {i}: {err}");
        assert!(err.to_string().contains(expected), "case {i}: {err}");
        std::fs::remove_dir_all(&dir).ok();
    }
}

/// A mirroring node transform keeps every triangle facing out: the baked
/// winding is the unmirrored one with each triangle's last two swapped.
#[test]
fn a_mirrored_node_keeps_its_triangles_facing_out() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(dir.join("store"));
    let plain = import_gltf(&fixture("box.gltf"), &store).unwrap();
    let mirrored_path = box_variant(&dir.join("src"), |g| {
        g["nodes"][1]["scale"] = serde_json::json!([-1.0, 1.0, 1.0]);
    });
    let mirrored = import_gltf(&mirrored_path, &store).unwrap();
    let indices = |hash: &str| mesh::decode(&store.get(hash).unwrap()).unwrap().indices;
    // The index codec may start a triangle at another corner (ADR-0084):
    // compare each triangle's turns.
    let turns = |t: &[u32; 3]| [[t[0], t[1], t[2]], [t[1], t[2], t[0]], [t[2], t[0], t[1]]];
    let plain = indices(&plain.parts[0].mesh_hash);
    let mirrored = indices(&mirrored.parts[0].mesh_hash);
    assert_eq!(plain.len(), mirrored.len());
    for (p, m) in plain
        .as_chunks::<3>()
        .0
        .iter()
        .zip(mirrored.as_chunks::<3>().0)
    {
        assert!(turns(m).contains(&[p[0], p[2], p[1]]), "{p:?} {m:?}");
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// Named empty leaf nodes in a glTF file (e.g. Blender Empties placed as
/// weapon attachment sockets) are extracted with their accumulated model-space
/// transforms, while parent group nodes and meshes are excluded.
#[test]
fn importing_gltf_extracts_named_empty_leaf_sockets() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(dir.join("store"));
    let path = box_variant(&dir.join("src"), |g| {
        let nodes = g["nodes"].as_array_mut().unwrap();
        let rail_idx = nodes.len();
        nodes.push(serde_json::json!({
            "name": "socket_optic_rail",
            "translation": [0.0, 0.075, -0.055]
        }));
        let muzzle_idx = nodes.len();
        nodes.push(serde_json::json!({
            "name": "socket.muzzle",
            "translation": [0.0, 0.045, -0.514],
            "rotation": [0.0, 0.0, 0.0, 1.0]
        }));
        let unnamed_idx = nodes.len();
        nodes.push(serde_json::json!({
            "translation": [1.0, 2.0, 3.0]
        }));
        // Attach sockets under node 0 (which has a parent transform in box.gltf)
        // or directly to the scene root.
        let root_children = g["scenes"][0]["nodes"].as_array_mut().unwrap();
        root_children.push(serde_json::json!(rail_idx));
        root_children.push(serde_json::json!(muzzle_idx));
        root_children.push(serde_json::json!(unnamed_idx));
    });
    let imported = import_gltf(&path, &store).unwrap();
    assert_eq!(imported.sockets.len(), 2, "{:?}", imported.sockets);
    assert_eq!(imported.sockets[0].name, "socket_optic_rail");
    assert_eq!(imported.sockets[0].node_name, "socket_optic_rail");
    assert_eq!(
        imported.sockets[0].transform.translation,
        [0.0, 0.075, -0.055]
    );
    assert_eq!(imported.sockets[1].name, "socket_muzzle");
    assert_eq!(imported.sockets[1].node_name, "socket.muzzle");
    assert_eq!(
        imported.sockets[1].transform.translation,
        [0.0, 0.045, -0.514]
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn importing_a_loose_image_file_stores_it_as_png() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(&dir);
    let hash = import_texture(&fixture("CesiumLogoFlat.png"), &store).unwrap();
    let bytes = store.get(&hash).unwrap();
    assert_eq!(
        &bytes[0..8],
        b"\x89PNG\r\n\x1a\n",
        "stored bytes should be a PNG"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn importing_a_skinned_gltf_produces_skin_skeleton_and_clip_data() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(&dir);
    let imported = import_gltf(&fixture("skinned.gltf"), &store).unwrap();
    assert_eq!(imported.parts.len(), 1);

    let skin_hash = imported.parts[0]
        .skin_hash
        .clone()
        .expect("expected skin data");
    let skeleton_hash = imported.skeleton_hash.expect("expected skeleton data");
    let clip_hash = imported.clip_hash.expect("expected an animation clip");

    // The mesh node's own [5, 0, 0] translation must NOT be baked into the
    // stored vertex positions for a skinned mesh (see ADR-0005 decision 4's
    // skinned-mesh exception, ADR-0015) — positions must match the raw
    // authored quad exactly.
    let mesh_data = mesh::decode(&store.get(&imported.parts[0].mesh_hash).unwrap()).unwrap();
    assert_eq!(
        mesh_data.positions,
        vec![
            [-0.5, 0.0, 0.0],
            [0.5, 0.0, 0.0],
            [0.5, 1.0, 0.0],
            [-0.5, 1.0, 0.0],
        ]
    );

    let skin_data = skin::decode(&store.get(&skin_hash).unwrap()).unwrap();
    assert_eq!(
        skin_data.joints,
        vec![[0, 0, 0, 0], [0, 0, 0, 0], [1, 0, 0, 0], [1, 0, 0, 0]]
    );
    assert_eq!(skin_data.weights.len(), 4);
    assert_eq!(skin_data.weights[0], [1.0, 0.0, 0.0, 0.0]);

    let skeleton = skeleton::decode(&store.get(&skeleton_hash).unwrap()).unwrap();
    assert_eq!(skeleton.joints.len(), 2);
    // Each joint keeps its node's name (ADR-0098).
    let names: Vec<_> = skeleton.joints.iter().map(|j| j.name()).collect();
    assert_eq!(names, [Some("root"), Some("forearm")]);
    assert_eq!(
        imported.joints,
        [Some("root".to_string()), Some("forearm".to_string())]
    );
    assert_eq!(skeleton.joints[0].parent, None);
    assert_eq!(skeleton.joints[1].parent, Some(0));
    assert_eq!(
        skeleton.joints[1].local_rest_transform.translation,
        [0.0, 1.0, 0.0]
    );
    assert_eq!(
        skeleton.joints[1].inverse_bind_matrix,
        [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, -1.0, 0.0, 1.0],
        ]
    );

    let clip = animation::decode(&store.get(&clip_hash).unwrap()).unwrap();
    assert_eq!(clip.duration, 1.0);
    assert_eq!(clip.tracks.len(), 1);
    assert_eq!(clip.tracks[0].joint, 1);
    assert!(clip.tracks[0].translation.is_none());
    assert!(clip.tracks[0].scale.is_none());
    let rotation = clip.tracks[0].rotation.as_ref().unwrap();
    assert_eq!(rotation.times, vec![0.0, 1.0]);
    assert_eq!(rotation.values[0], [0.0, 0.0, 0.0, 1.0]);
    let sin45 = std::f32::consts::FRAC_1_SQRT_2;
    assert!((rotation.values[1][2] - sin45).abs() < 1e-5);
    assert!((rotation.values[1][3] - sin45).abs() < 1e-5);

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn importing_an_unskinned_gltf_leaves_skin_fields_none() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(&dir);
    let imported = import_gltf(&fixture("box.gltf"), &store).unwrap();
    assert!(imported.parts[0].skin_hash.is_none());
    assert!(imported.skeleton_hash.is_none());
    assert!(imported.clip_hash.is_none());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn importing_a_font_twice_produces_the_same_hash_and_no_new_files() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(&dir);
    let first = import_font(&fixture("sample.ttf"), &store).unwrap();
    assert_eq!(count_files(&dir), 1);
    let second = import_font(&fixture("sample.ttf"), &store).unwrap();
    assert_eq!(
        first, second,
        "re-importing an unchanged font should be a no-op"
    );
    assert_eq!(count_files(&dir), 1);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn importing_a_font_stores_its_bytes_verbatim() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(&dir);
    let original = std::fs::read(fixture("sample.ttf")).unwrap();
    let hash = import_font(&fixture("sample.ttf"), &store).unwrap();
    let stored = store.get(&hash).unwrap();
    assert_eq!(
        stored, original,
        "font import shouldn't transform the bytes at all — that's engine-render's job, at draw time"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn importing_an_audio_file_twice_produces_the_same_hash_and_no_new_files() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(&dir);
    let first = import_audio(&fixture("sample.wav"), &store).unwrap();
    assert_eq!(count_files(&dir), 1);
    let second = import_audio(&fixture("sample.wav"), &store).unwrap();
    assert_eq!(
        first, second,
        "re-importing an unchanged audio file should be a no-op"
    );
    assert_eq!(count_files(&dir), 1);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn importing_an_audio_file_stores_its_bytes_verbatim() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(&dir);
    let original = std::fs::read(fixture("sample.wav")).unwrap();
    let hash = import_audio(&fixture("sample.wav"), &store).unwrap();
    let stored = store.get(&hash).unwrap();
    assert_eq!(
        stored, original,
        "audio import shouldn't transform the bytes at all — that's engine-audio's job, at play/mix time"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// `box_texture_transform.gltf` with its material changed by `edit`,
/// written beside copies of the files it references.
fn transform_variant(dir: &Path, edit: impl FnOnce(&mut serde_json::Value)) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    for file in [
        "BoxTextured0.bin",
        "CesiumLogoFlat.png",
        "mr_checker.png",
        "normal_checker.png",
    ] {
        std::fs::copy(fixture(file), dir.join(file)).unwrap();
    }
    let mut gltf: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fixture("box_texture_transform.gltf")).unwrap(),
    )
    .unwrap();
    edit(&mut gltf["materials"][0]);
    let path = dir.join("variant.gltf");
    std::fs::write(&path, serde_json::to_string(&gltf).unwrap()).unwrap();
    path
}

/// KHR_texture_transform (ADR-0049): a file that requires the extension
/// imports, and its one shared transform and `doubleSided` reach the part.
#[test]
fn importing_a_texture_transform_gltf_keeps_the_shared_transform_and_double_sided() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(dir.join("store"));
    let imported = import_gltf(&fixture("box_texture_transform.gltf"), &store).unwrap();
    let part = &imported.parts[0];
    assert_eq!(
        part.uv_transform,
        UvTransform {
            scale: [2.0, 3.0],
            rotation: 0.5,
            offset: [0.25, -0.5],
        }
    );
    assert!(part.double_sided);
    assert!(part.texture_hash.is_some() && part.normal_texture_hash.is_some());

    // Without either, the identity and single-sided.
    let plain = import_gltf(&fixture("box_textured.gltf"), &store).unwrap();
    assert_eq!(plain.parts[0].uv_transform, UvTransform::IDENTITY);
    assert!(!plain.parts[0].double_sided);
    std::fs::remove_dir_all(&dir).ok();
}

/// One material, one UV transform (ADR-0028): textures that disagree,
/// including one with no transform beside ones with, are a structured
/// error whose context lists every texture's transform.
#[test]
fn textures_with_different_transforms_are_a_structured_error() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(dir.join("store"));
    let differs = transform_variant(&dir.join("differs"), |m| {
        m["normalTexture"]["extensions"]["KHR_texture_transform"]["rotation"] = 0.25.into();
    });
    let err = import_gltf(&differs, &store).unwrap_err();
    assert_eq!(err.code(), "ASSET_GLTF_TEXTURE_TRANSFORM");
    assert!(err.to_string().contains("'Transformed'"), "{err}");
    let context = err.context().expect("a context");
    assert_eq!(context["textures"]["normal"]["rotation"], 0.25);
    assert_eq!(context["textures"]["base_color"]["rotation"], 0.5);
    assert_eq!(
        context["textures"]["metallic_roughness"]["scale"],
        serde_json::json!([2.0, 3.0])
    );

    let missing = transform_variant(&dir.join("missing"), |m| {
        m["pbrMetallicRoughness"]["metallicRoughnessTexture"]
            .as_object_mut()
            .unwrap()
            .remove("extensions");
    });
    let err = import_gltf(&missing, &store).unwrap_err();
    assert_eq!(err.code(), "ASSET_GLTF_TEXTURE_TRANSFORM");
    assert_eq!(
        err.context().unwrap()["textures"]["metallic_roughness"]["scale"],
        serde_json::json!([1.0, 1.0])
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A transform `Material` can't hold fails at import, naming it: a
/// mirroring or zero scale.
#[test]
fn a_texture_transform_scale_that_isnt_positive_is_a_structured_error() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(dir.join("store"));
    for (n, scale) in [[-1.0, 1.0], [2.0, 0.0]].into_iter().enumerate() {
        let path = transform_variant(&dir.join(format!("scale{n}")), |m| {
            for texture in [
                "/pbrMetallicRoughness/baseColorTexture",
                "/pbrMetallicRoughness/metallicRoughnessTexture",
                "/normalTexture",
            ] {
                m.pointer_mut(texture).unwrap()["extensions"]["KHR_texture_transform"]["scale"] =
                    serde_json::json!(scale);
            }
        });
        let err = import_gltf(&path, &store).unwrap_err();
        assert_eq!(err.code(), "ASSET_GLTF_TEXTURE_TRANSFORM", "{scale:?}");
        assert!(err.to_string().contains("scale"), "{err}");
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// Import keeps only TEXCOORD_0, so a texture reading another set, through
/// the extension's override or its own `texCoord`, is unsupported rather
/// than silently sampled with the wrong UVs.
#[test]
fn a_texture_reading_another_uv_set_is_unsupported() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(dir.join("store"));
    let override_set = transform_variant(&dir.join("override"), |m| {
        m["normalTexture"]["extensions"]["KHR_texture_transform"]["texCoord"] = 1.into();
    });
    let own_set = transform_variant(&dir.join("own"), |m| {
        m["pbrMetallicRoughness"]["baseColorTexture"]["texCoord"] = 1.into();
    });
    for path in [override_set, own_set] {
        let err = import_gltf(&path, &store).unwrap_err();
        assert_eq!(err.code(), "ASSET_GLTF_UNSUPPORTED");
        assert!(err.to_string().contains("TEXCOORD_1"), "{err}");
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// A textured primitive without TEXCOORD_0 would sample one texel of
/// each texture over its whole surface, so it fails, naming the node, the
/// primitive, the material and the textures. Without textures, no UVs is
/// fine: nothing reads them.
#[test]
fn a_textured_primitive_without_uvs_is_a_structured_error() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(dir.join("store"));
    let textured = transform_variant(&dir.join("textured"), |_| {});
    let mut gltf: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&textured).unwrap()).unwrap();
    let attributes = gltf["meshes"][0]["primitives"][0]["attributes"]
        .as_object_mut()
        .unwrap();
    assert!(attributes.remove("TEXCOORD_0").is_some());
    gltf["nodes"][1]["name"] = "crate".into();
    std::fs::write(&textured, serde_json::to_string(&gltf).unwrap()).unwrap();

    let err = import_gltf(&textured, &store).unwrap_err();
    assert_eq!(err.code(), "ASSET_GLTF_MISSING_UVS", "{err}");
    assert_eq!(
        err.context().unwrap(),
        serde_json::json!({
            "path": textured.display().to_string(),
            "node": "crate",
            "node_index": 1,
            "mesh": "Mesh",
            "mesh_index": 0,
            "primitive": 0,
            "material": "material 'Transformed' (index 0)",
            "textures": ["base_color", "metallic_roughness", "normal"],
        })
    );
    for needle in [
        "TEXCOORD_0",
        "'crate'",
        "primitive 0",
        "'Transformed'",
        "normal",
    ] {
        assert!(err.to_string().contains(needle), "{needle}: {err}");
    }

    // `box.gltf` has no TEXCOORD_0 and an untextured material.
    import_gltf(&fixture("box.gltf"), &store).expect("no textures, no UVs needed");
    std::fs::remove_dir_all(&dir).ok();
}

// ADR-0057: parts are named after their glTF nodes.

#[test]
fn parts_are_named_after_their_nodes_with_mesh_and_index_fallbacks() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(&dir);
    let imported = import_gltf(&fixture("kit.gltf"), &store).unwrap();
    let names: Vec<(&str, &str, Option<&str>)> = imported
        .parts
        .iter()
        .map(|p| (p.name.as_str(), p.node.as_str(), p.primitive.as_deref()))
        .collect();
    assert_eq!(
        names,
        [
            // Two primitives: suffixed by material, less the shared "kit_".
            ("wall_window_01_frame", "wall_window_01", Some("frame")),
            ("wall_window_01_glass", "wall_window_01", Some("glass")),
            ("wall_window_02_frame", "wall_window_02", Some("frame")),
            ("wall_window_02_glass", "wall_window_02", Some("glass")),
            // "trim.end" sanitizes to the next node's name; the later
            // one is suffixed.
            ("trim_end", "trim_end", None),
            ("trim_end_2", "trim_end_2", None),
            // No node name: the mesh's; no mesh name either: the index.
            ("Cube_001", "Cube_001", None),
            ("node_5", "node_5", None),
        ]
    );
    let first = &imported.parts[0];
    assert_eq!(first.node_name.as_deref(), Some("wall_window_01"));
    assert_eq!(first.mesh_name.as_deref(), Some("Cube.010"));
    assert_eq!(first.material_name.as_deref(), Some("kit_frame"));
    assert_eq!(imported.parts[4].node_name.as_deref(), Some("trim.end"));
    assert_eq!(imported.parts[6].material_name, None);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_one_material_file_keeps_its_material_names_whole() {
    // multi_primitive.gltf: one node, two primitives, both "Red".
    let dir = scratch_store_dir();
    let store = AssetStore::new(&dir);
    let imported = import_gltf(&fixture("multi_primitive.gltf"), &store).unwrap();
    let names: Vec<&str> = imported.parts.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["Mesh_Red", "Mesh_Red_2"]);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn default_imports_keep_their_mesh_hashes() {
    // Pinned from the importer before parts were named (ADR-0057), and
    // again when meshes were stored quantized and compressed (ADR-0084):
    // naming, bounds and the import's options must never change what a
    // default import stores, which the games' scenes reference by hash.
    let dir = scratch_store_dir();
    let store = AssetStore::new(&dir);
    let hashes = |name: &str| -> Vec<String> {
        import_gltf(&fixture(name), &store)
            .unwrap()
            .parts
            .into_iter()
            .map(|p| p.mesh_hash)
            .collect()
    };
    assert_eq!(
        hashes("multi_mesh.gltf"),
        [
            "f29e402c2dc2b44be973c9a2e3b80ed52915929353a49f2c2a2ebc5b6899640e",
            "347edfdcc7d1308f3b01d706e0cff4e8cf0252006f159f6f346e6a145d329132",
        ]
    );
    assert_eq!(
        hashes("kit.gltf"),
        [
            "032b475eb68f34dcdb2fe9eadc523771e3857179342d98ecd168adfb1520acdd",
            "032b475eb68f34dcdb2fe9eadc523771e3857179342d98ecd168adfb1520acdd",
            "f24fd8b06f0be41702bfdeff5fee8048f9e66ab7be56d1841a401957c26e72d9",
            "f24fd8b06f0be41702bfdeff5fee8048f9e66ab7be56d1841a401957c26e72d9",
            "36fcd76644ab7479d8b8dd9816d581dddca9bfd0c87840005b7d67601c7441c9",
            "93616a9c58da5e4fb60dec7de809b89dd24939a00ed0199f74233767a66391a7",
            "c15b4ddd78cb39ba8c1ccc71b6b1545aa6daa148ed4eb6fed0eac6c1e9b46029",
            "305a0e45027ec3488d5f1d9d30eb2d0d9c699f38947d648d3107da028ff3e64d",
        ]
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn node_space_stores_each_mesh_without_its_node_transform() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(&dir);
    let model = import_gltf(&fixture("kit.gltf"), &store).unwrap();
    let node = import_gltf_with(
        &fixture("kit.gltf"),
        &store,
        GltfImportOptions {
            space: MeshSpace::Node,
            ..Default::default()
        },
    )
    .unwrap();
    // Every node's mesh is the same unit cube, so in its own space every
    // copy, translated or rotated, stores once.
    let first = &node.parts[0].mesh_hash;
    assert!(node.parts.iter().all(|p| &p.mesh_hash == first));
    // ... and that is the model-space hash of the one node with an
    // identity transform.
    assert_eq!(&model.parts[7].mesh_hash, first);
    for part in &node.parts {
        assert_eq!(part.bounds.min, [-0.5; 3], "{}", part.name);
        assert_eq!(part.bounds.max, [0.5; 3], "{}", part.name);
    }
    // Names don't depend on the space.
    let names = |a: &engine_assets::ImportedAsset| -> Vec<String> {
        a.parts.iter().map(|p| p.name.clone()).collect()
    };
    assert_eq!(names(&model), names(&node));
    // The node transform is reported either way.
    let rotated = &node.parts[2];
    assert_eq!(rotated.node_transform.translation, [-6.0, 0.0, 2.0]);
    assert!((rotated.node_transform.rotation[1] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn bounds_are_the_stored_vertices_in_model_space() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(&dir);
    let imported = import_gltf(&fixture("kit.gltf"), &store).unwrap();
    // wall_window_01 is the unit cube moved to x = -3.
    assert_eq!(imported.parts[0].bounds.min, [-3.5, -0.5, -0.5]);
    assert_eq!(imported.parts[0].bounds.max, [-2.5, 0.5, 0.5]);
    // The stored mesh agrees.
    let bytes = store.get(&imported.parts[0].mesh_hash).unwrap();
    let data = mesh::decode(&bytes).unwrap();
    let min_x = data
        .positions
        .iter()
        .map(|p| p[0])
        .fold(f32::INFINITY, f32::min);
    assert_eq!(min_x, -3.5);
    std::fs::remove_dir_all(&dir).ok();
}

/// A JOINTS_0 value past the skin's joints is a structured error, not a
/// panic.
#[test]
fn a_joint_index_past_the_skin_is_a_structured_error() {
    let dir = scratch_store_dir();
    let src = dir.join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::copy(fixture("skinned.bin"), src.join("skinned.bin")).unwrap();
    let mut gltf: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(fixture("skinned.gltf")).unwrap()).unwrap();
    gltf["skins"][0]["joints"] = serde_json::json!([0]);
    gltf["accessors"][5]["count"] = 1.into();
    gltf.as_object_mut().unwrap().remove("animations");
    let path = src.join("variant.gltf");
    std::fs::write(&path, serde_json::to_string(&gltf).unwrap()).unwrap();
    let err = import_gltf(&path, &AssetStore::new(dir.join("store"))).unwrap_err();
    assert_eq!(err.code(), "ASSET_GLTF_UNSUPPORTED", "{err}");
    assert!(err.to_string().contains("JOINTS_0 names joint 1"), "{err}");
    std::fs::remove_dir_all(&dir).ok();
}

/// `skinned.gltf` with its card modelled on both sides (ADR-0104): the
/// back first, every vertex twice, the back's normals the front's own
/// (wrong for it), in a material double-sided or not.
fn two_sided_card(dir: &Path, double_sided: bool) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let mut gltf: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(fixture("skinned.gltf")).unwrap()).unwrap();
    let mut bytes = std::fs::read(fixture("skinned.bin")).unwrap();
    let view = |gltf: &serde_json::Value, accessor: usize| {
        let view = &gltf["bufferViews"][accessor];
        let at = view["byteOffset"].as_u64().unwrap() as usize;
        at..at + view["byteLength"].as_u64().unwrap() as usize
    };
    // In this file accessor `i` is the whole of buffer view `i`: 0 is the
    // indices (u16), 1 to 4 the vertices' attributes.
    for accessor in 0..5 {
        let old = bytes[view(&gltf, accessor)].to_vec();
        let vertices = gltf["accessors"][1]["count"].as_u64().unwrap();
        let doubled = match accessor {
            0 => {
                let front: Vec<u16> = old
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| u16::from_le_bytes(*b))
                    .collect();
                // The attributes aren't doubled yet: `vertices` is a side's.
                let mut both: Vec<u16> = front.iter().rev().copied().collect();
                both.extend(front.iter().map(|i| i + vertices as u16));
                both.iter().flat_map(|i| i.to_le_bytes()).collect()
            }
            _ => [old.clone(), old.clone()].concat(),
        };
        let at = bytes.len();
        bytes.extend(&doubled);
        gltf["bufferViews"][accessor]["byteOffset"] = at.into();
        gltf["bufferViews"][accessor]["byteLength"] = doubled.len().into();
    }
    for accessor in 0..5 {
        let count = gltf["accessors"][accessor]["count"].as_u64().unwrap();
        gltf["accessors"][accessor]["count"] = (count * 2).into();
        if accessor == 0 {
            gltf["accessors"][0]["max"] = serde_json::json!([7]);
        }
    }
    gltf["materials"][0]["doubleSided"] = double_sided.into();
    gltf["buffers"][0] = serde_json::json!({ "byteLength": bytes.len(), "uri": "two_sided.bin" });
    std::fs::write(dir.join("two_sided.bin"), bytes).unwrap();
    let path = dir.join("two_sided.gltf");
    std::fs::write(&path, serde_json::to_string(&gltf).unwrap()).unwrap();
    path
}

#[test]
fn a_card_modelled_on_both_sides_keeps_its_right_one() {
    let dir = scratch_store_dir();
    let store = AssetStore::new(dir.join("store"));
    let plain = import_gltf(&fixture("skinned.gltf"), &store).unwrap();
    let (front, back) = (&plain.parts[0], |double_sided| {
        let path = two_sided_card(&dir.join("src"), double_sided);
        import_gltf(&path, &store).unwrap().parts.remove(0)
    });
    assert_eq!((front.triangles, front.dropped_twins), (2, 0));

    // Its material lights both sides: what's left is the front alone, its
    // joints and weights with it, to the byte.
    let part = back(true);
    assert_eq!((part.triangles, part.dropped_twins), (2, 2));
    assert_eq!(part.mesh_hash, front.mesh_hash);
    assert_eq!(part.skin_hash, front.skin_hash);
    assert!(part.double_sided);

    // A single-sided one needs both.
    let part = back(false);
    assert_eq!((part.triangles, part.dropped_twins), (4, 0));
    std::fs::remove_dir_all(&dir).ok();
}
