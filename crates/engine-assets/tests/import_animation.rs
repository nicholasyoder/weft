//! What a rig exported from Blender needs from glTF import (ADR-0061):
//! every animation becomes its own clip, a root joint's non-joint
//! ancestors (Blender's armature object) are folded into it, a channel
//! that isn't linear fails loudly, and a 16-bit texture imports. Each test
//! writes a variant of the hand-built `skinned.gltf` beside a copy of its
//! buffer.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use engine_assets::{animation, import_gltf, skeleton, AssetError, AssetStore};
use glam::{Mat4, Quat, Vec3};
use serde_json::{json, Value};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "engine-assets-anim-test-{}-{n}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// `skinned.gltf` as JSON, edited by `edit`, written into a fresh
/// directory with its buffer. Returns the file and the store beside it.
fn variant(edit: impl FnOnce(&mut Value)) -> (PathBuf, AssetStore, PathBuf) {
    let dir = scratch_dir();
    let mut gltf: Value =
        serde_json::from_str(&std::fs::read_to_string(fixtures().join("skinned.gltf")).unwrap())
            .unwrap();
    edit(&mut gltf);
    std::fs::copy(fixtures().join("skinned.bin"), dir.join("skinned.bin")).unwrap();
    let path = dir.join("variant.gltf");
    std::fs::write(&path, serde_json::to_string_pretty(&gltf).unwrap()).unwrap();
    let store = AssetStore::new(dir.join("store"));
    (path, store, dir)
}

fn unsupported(result: Result<engine_assets::ImportedAsset, AssetError>) -> String {
    let err = result.expect_err("expected the import to fail");
    assert_eq!(err.code(), "ASSET_GLTF_UNSUPPORTED", "{err}");
    err.to_string()
}

#[test]
fn every_animation_becomes_a_named_clip_and_the_first_is_the_default() {
    let (path, store, dir) = variant(|g| {
        let first = g["animations"][0].clone();
        g["animations"][0]["name"] = json!("walk cycle");
        // The same channel, faster: a different clip.
        let mut second = first.clone();
        second["name"] = json!("walk cycle");
        let mut third = first;
        third["samplers"][0]["input"] = json!(8);
        g["accessors"]
            .as_array_mut()
            .unwrap()
            .push(json!({"bufferView": 6, "componentType": 5126, "count": 2, "type": "SCALAR", "min": [0.0], "max": [1.0]}));
        g["animations"].as_array_mut().unwrap().push(second);
        g["animations"].as_array_mut().unwrap().push(third);
    });
    let imported = import_gltf(&path, &store).unwrap();
    let names: Vec<&str> = imported.clips.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["walk_cycle", "walk_cycle_2", "clip_2"]);
    assert_eq!(imported.clip_hash.as_ref(), Some(&imported.clips[0].hash));
    for clip in &imported.clips {
        let decoded = animation::decode(&store.get(&clip.hash).unwrap()).unwrap();
        assert_eq!(decoded.duration, clip.duration);
        assert_eq!(clip.duration, 1.0);
    }
    // Identical animations store once.
    assert_eq!(imported.clips[0].hash, imported.clips[1].hash);
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn a_file_with_one_animation_imports_it_as_before() {
    let store_dir = scratch_dir();
    let store = AssetStore::new(&store_dir);
    let imported = import_gltf(&fixtures().join("skinned.gltf"), &store).unwrap();
    assert_eq!(imported.clips.len(), 1);
    assert_eq!(imported.clips[0].name, "clip_0");
    assert_eq!(imported.clip_hash.as_ref(), Some(&imported.clips[0].hash));
    std::fs::remove_dir_all(store_dir).ok();
}

/// Puts the root joint under an "armature" node with `transform`, the
/// way Blender exports an armature object.
fn under_armature(transform: Value) -> impl FnOnce(&mut Value) {
    move |g| {
        let mut armature = transform;
        armature["name"] = json!("armature");
        armature["children"] = json!([0]);
        g["nodes"].as_array_mut().unwrap().push(armature);
        g["scenes"][0]["nodes"] = json!([3, 2]);
        // The forearm is animated; the root too, so its track is folded.
        let channel = json!({"sampler": 1, "target": {"node": 0, "path": "translation"}});
        g["animations"][0]["channels"]
            .as_array_mut()
            .unwrap()
            .push(channel);
        g["accessors"].as_array_mut().unwrap().push(json!(
            {"bufferView": 8, "componentType": 5126, "count": 2, "type": "VEC3"}
        ));
        g["bufferViews"].as_array_mut().unwrap().push(json!(
            {"buffer": 1, "byteOffset": 0, "byteLength": 24}
        ));
        // Root translation keys (0, 0, 0) and (1, 0, 0), as a data URI.
        let mut bytes = Vec::new();
        for v in [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0] {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        let b64 = base64_encode(&bytes);
        g["buffers"].as_array_mut().unwrap().push(json!(
            {"byteLength": 24, "uri": format!("data:application/octet-stream;base64,{b64}")}
        ));
        g["animations"][0]["samplers"]
            .as_array_mut()
            .unwrap()
            .push(json!({"input": 6, "interpolation": "LINEAR", "output": 8}));
    }
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(TABLE[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[test]
fn a_root_joints_armature_node_is_folded_into_its_rest_pose_and_track() {
    let rotation = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
    let (path, store, dir) = variant(under_armature(json!({
        "translation": [1.0, 2.0, 3.0],
        "rotation": rotation.to_array(),
        "scale": [2.0, 2.0, 2.0],
    })));
    let imported = import_gltf(&path, &store).unwrap();
    let skel =
        skeleton::decode(&store.get(imported.skeleton_hash.as_ref().unwrap()).unwrap()).unwrap();
    let armature =
        Mat4::from_scale_rotation_translation(Vec3::splat(2.0), rotation, Vec3::new(1.0, 2.0, 3.0));

    // The root's rest pose is the armature's transform (the root's own is
    // the identity), and the child keeps its own.
    let rest = skel.joints[0].local_rest_transform;
    let root = Mat4::from_scale_rotation_translation(
        rest.scale.into(),
        Quat::from_array(rest.rotation),
        rest.translation.into(),
    );
    assert!(root.abs_diff_eq(armature, 1e-5), "{root:?}");
    assert_eq!(
        skel.joints[1].local_rest_transform.translation,
        [0.0, 1.0, 0.0]
    );

    // The root's translation keys land where the armature puts them.
    let clip = animation::decode(&store.get(&imported.clips[0].hash).unwrap()).unwrap();
    let track = clip.tracks.iter().find(|t| t.joint == 0).unwrap();
    let keys = track.translation.as_ref().unwrap();
    let expected = armature.transform_point3(Vec3::new(1.0, 0.0, 0.0));
    assert!(
        Vec3::from(keys.values[1]).abs_diff_eq(expected, 1e-5),
        "{:?}",
        keys.values
    );
    assert!(Vec3::from(keys.values[0]).abs_diff_eq(Vec3::new(1.0, 2.0, 3.0), 1e-5));
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn an_identity_armature_node_changes_nothing() {
    let store_dir = scratch_dir();
    let plain = import_gltf(
        &fixtures().join("skinned.gltf"),
        &AssetStore::new(&store_dir),
    )
    .unwrap();
    let (path, store, dir) = variant(|g| {
        g["nodes"]
            .as_array_mut()
            .unwrap()
            .push(json!({"name": "armature", "children": [0]}));
        g["scenes"][0]["nodes"] = json!([3, 2]);
    });
    let wrapped = import_gltf(&path, &store).unwrap();
    assert_eq!(plain.skeleton_hash, wrapped.skeleton_hash);
    assert_eq!(plain.clip_hash, wrapped.clip_hash);
    std::fs::remove_dir_all(dir).ok();
    std::fs::remove_dir_all(store_dir).ok();
}

#[test]
fn a_non_uniformly_scaled_armature_node_fails_loudly() {
    let (path, store, dir) = variant(under_armature(json!({"scale": [1.0, 2.0, 1.0]})));
    let message = unsupported(import_gltf(&path, &store));
    assert!(message.contains("non-uniform scale"), "{message}");
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn step_and_cubic_spline_channels_fail_loudly() {
    for interpolation in ["STEP", "CUBICSPLINE"] {
        let (path, store, dir) = variant(|g| {
            g["animations"][0]["samplers"][0]["interpolation"] = json!(interpolation);
            if interpolation == "CUBICSPLINE" {
                // Three outputs a key (in-tangent, value, out-tangent).
                g["accessors"][7]["count"] = json!(6);
                g["bufferViews"][7]["byteLength"] = json!(96);
                g["bufferViews"][7]["byteOffset"] = json!(0);
                g["bufferViews"][7]["buffer"] = json!(1);
                g["buffers"].as_array_mut().unwrap().push(json!({
                    "byteLength": 96,
                    "uri": format!("data:application/octet-stream;base64,{}", base64_encode(&[0u8; 96])),
                }));
            }
        });
        let message = unsupported(import_gltf(&path, &store));
        assert!(
            message.contains("only LINEAR"),
            "{interpolation}: {message}"
        );
        std::fs::remove_dir_all(dir).ok();
    }
}

#[test]
fn a_16_bit_texture_imports_rounded_to_8_bits() {
    let (path, store, dir) = variant(|g| {
        g["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"] = json!({"index": 0});
        g["textures"] = json!([{"source": 0}]);
        g["images"] = json!([{"uri": "wide.png"}]);
        // The fixture has no UVs; a base-color texture needs them.
        g["meshes"][0]["primitives"][0]["attributes"]["TEXCOORD_0"] = json!(8);
        g["accessors"].as_array_mut().unwrap().push(json!(
            {"bufferView": 8, "componentType": 5126, "count": 4, "type": "VEC2"}
        ));
        g["bufferViews"].as_array_mut().unwrap().push(json!(
            {"buffer": 1, "byteOffset": 0, "byteLength": 32}
        ));
        g["buffers"].as_array_mut().unwrap().push(json!({
            "byteLength": 32,
            "uri": format!("data:application/octet-stream;base64,{}", base64_encode(&[0u8; 32])),
        }));
    });
    let wide = image::ImageBuffer::<image::Rgb<u16>, _>::from_fn(2, 1, |x, _| {
        if x == 0 {
            image::Rgb([0u16, 32896, 65535])
        } else {
            image::Rgb([257u16, 514, 1000])
        }
    });
    wide.save(dir.join("wide.png")).unwrap();
    let imported = import_gltf(&path, &store).unwrap();
    let hash = imported.parts[0].texture_hash.as_ref().expect("a texture");
    let stored = image::load_from_memory(&store.get(hash).unwrap())
        .unwrap()
        .to_rgba8();
    assert_eq!(stored.get_pixel(0, 0).0, [0, 128, 255, 255]);
    assert_eq!(stored.get_pixel(1, 0).0, [1, 2, 4, 255]);
    std::fs::remove_dir_all(dir).ok();
}
