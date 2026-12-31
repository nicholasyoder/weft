//! The import's texture cap (ADR-0103): a texture's longest side is at
//! most what was asked, its proportions kept, averaged down as what it
//! holds.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use engine_assets::texture_filter::{capped_size, downsample, TextureKind};
use engine_assets::{
    decode_texture, import_gltf_with, import_texture, import_texture_with, AssetStore,
    GltfImportOptions, ImportedAsset, ResizedTexture, TextureImportOptions,
};
use image::{Rgba, RgbaImage};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("texture-cap-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn store(&self) -> AssetStore {
        AssetStore::new(self.0.join("store"))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn import(
    path: &Path,
    store: &AssetStore,
    max_size: Option<u32>,
) -> (String, Option<ResizedTexture>) {
    let options = TextureImportOptions {
        max_size,
        ..Default::default()
    };
    let texture = import_texture_with(path, store, options).unwrap();
    (texture.hash, texture.resized)
}

fn stored(store: &AssetStore, hash: &str) -> RgbaImage {
    decode_texture(&store.get(hash).unwrap(), hash).unwrap()
}

#[test]
fn the_longest_side_is_the_cap_and_the_other_in_proportion() {
    for (from, cap, to) in [
        ((2048, 2048), 1024, (1024, 1024)),
        ((4096, 1024), 1024, (1024, 256)),
        ((1024, 4096), 1024, (256, 1024)),
        ((3000, 1000), 1024, (1024, 341)),
        ((3000, 1001), 1000, (1000, 334)),
        // Never less than a texel.
        ((4096, 1), 512, (512, 1)),
        ((5, 3), 1, (1, 1)),
        // It fits: nothing to do, and never enlarged.
        ((1024, 512), 1024, (1024, 512)),
        ((300, 17), 4096, (300, 17)),
    ] {
        assert_eq!(capped_size(from.0, from.1, cap), to, "{from:?} to {cap}");
    }
}

#[test]
fn every_kind_averages_what_it_holds() {
    let half = |a: [u8; 4], b: [u8; 4], kind| {
        let image = RgbaImage::from_fn(8, 8, |x, y| Rgba(if (x + y) % 2 == 0 { a } else { b }));
        downsample(&image, 4, 4, kind).get_pixel(1, 2).0
    };
    let (black, white) = ([0, 0, 0, 0], [255, 255, 255, 255]);
    // Color in linear light, alpha always as stored.
    assert_eq!(
        half(black, white, TextureKind::SrgbColor),
        [188, 188, 188, 128]
    );
    assert_eq!(
        half(black, white, TextureKind::Linear),
        [128, 128, 128, 128]
    );
    // Two normals leaning opposite ways: straight up, at full length.
    let up = half(
        [218, 128, 218, 255],
        [38, 128, 218, 255],
        TextureKind::Normal,
    );
    assert!(up[0].abs_diff(128) <= 1 && up[2] == 255, "{up:?}");
}

#[test]
fn a_size_that_doesnt_divide_weighs_texels_by_their_share() {
    // Three texels into two: each takes one whole and half the middle one.
    let row = RgbaImage::from_fn(3, 1, |x, _| Rgba([[0, 90, 240][x as usize]; 4]));
    let two = downsample(&row, 2, 1, TextureKind::Linear);
    assert_eq!(two.get_pixel(0, 0).0, [30; 4]);
    assert_eq!(two.get_pixel(1, 0).0, [190; 4]);
    // A flat texture stays exactly what it was, at any size.
    for kind in [
        TextureKind::SrgbColor,
        TextureKind::Linear,
        TextureKind::Normal,
    ] {
        let texel = Rgba([128, 128, 255, 77]);
        let flat = downsample(&RgbaImage::from_pixel(37, 23, texel), 11, 7, kind);
        for p in flat.pixels() {
            assert!(
                (0..4).all(|i| p.0[i].abs_diff(texel.0[i]) == 0),
                "{kind:?}: {p:?}"
            );
        }
    }
}

#[test]
fn a_loose_image_is_capped_only_when_its_over() {
    let dir = Scratch::new();
    let store = dir.store();
    let png = dir.0.join("wide.png");
    let image = RgbaImage::from_fn(300, 90, |x, y| Rgba([x as u8, y as u8, 9, 255]));
    image.save(&png).unwrap();
    let plain = import_texture(&png, &store).unwrap();
    for cap in [None, Some(300), Some(5000)] {
        let (hash, resized) = import(&png, &store, cap);
        assert_eq!((hash.as_str(), resized), (plain.as_str(), None), "{cap:?}");
    }
    let (hash, resized) = import(&png, &store, Some(200));
    let resized = resized.unwrap();
    assert_eq!(
        (&resized.hash, resized.from, resized.to),
        (&hash, [300, 90], [200, 60])
    );
    assert_eq!(stored(&store, &hash).dimensions(), (200, 60));
    // The same bytes again.
    assert_eq!(import(&png, &store, Some(200)).0, hash);

    // A JPEG that fits is still its own bytes; one over the cap is a PNG.
    let jpg = dir.0.join("wide.jpg");
    image::DynamicImage::from(image)
        .to_rgb8()
        .save(&jpg)
        .unwrap();
    let (fits, _) = import(&jpg, &store, Some(300));
    assert_eq!(store.get(&fits).unwrap(), std::fs::read(&jpg).unwrap());
    let (over, resized) = import(&jpg, &store, Some(150));
    assert!(resized.is_some());
    assert!(store.get(&over).unwrap().starts_with(b"\x89PNG"));
    assert_eq!(stored(&store, &over).dimensions(), (150, 45));
}

/// A one-triangle glTF whose material uses three 64×32 images: a cutout's
/// color, a normal map, and a roughness map that is its occlusion too.
fn textured_triangle(dir: &Path) -> PathBuf {
    use base64::Engine as _;
    let mut bin = Vec::new();
    let positions = [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    let uvs = [[0.0f32, 0.0], [1.0, 0.0], [0.0, 1.0]];
    let floats = positions
        .iter()
        .flatten()
        .chain([[0.0f32, 0.0, 1.0]; 3].iter().flatten())
        .chain(uvs.iter().flatten());
    for v in floats {
        bin.extend(v.to_le_bytes());
    }
    let checker = |a: [u8; 4], b: [u8; 4]| {
        move |x: u32, y: u32| Rgba(if (x + y).is_multiple_of(2) { a } else { b })
    };
    // Hair: strands one texel wide, a quarter of the columns.
    RgbaImage::from_fn(64, 32, |x, _| {
        Rgba([90, 60, 30, if x % 4 == 0 { 255 } else { 0 }])
    })
    .save(dir.join("color.png"))
    .unwrap();
    RgbaImage::from_fn(64, 32, checker([218, 128, 218, 255], [38, 128, 218, 255]))
        .save(dir.join("normal.png"))
        .unwrap();
    RgbaImage::from_fn(64, 32, checker([0, 0, 0, 255], [255, 255, 255, 255]))
        .save(dir.join("arm.png"))
        .unwrap();
    let uri = base64::engine::general_purpose::STANDARD.encode(&bin);
    let gltf = serde_json::json!({
        "asset": { "version": "2.0" }, "scene": 0,
        "scenes": [{ "nodes": [0] }], "nodes": [{ "mesh": 0 }],
        "buffers": [{ "byteLength": bin.len(), "uri": format!("data:application/octet-stream;base64,{uri}") }],
        "bufferViews": [
            { "buffer": 0, "byteOffset": 0, "byteLength": 36 },
            { "buffer": 0, "byteOffset": 36, "byteLength": 36 },
            { "buffer": 0, "byteOffset": 72, "byteLength": 24 },
        ],
        "accessors": [
            { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3",
              "min": [0, 0, 0], "max": [1, 1, 0] },
            { "bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC3" },
            { "bufferView": 2, "componentType": 5126, "count": 3, "type": "VEC2" },
        ],
        "meshes": [{ "primitives": [{ "material": 0,
            "attributes": { "POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2 } }] }],
        "images": [{ "uri": "color.png" }, { "uri": "normal.png" }, { "uri": "arm.png" }],
        "textures": [{ "source": 0 }, { "source": 1 }, { "source": 2 }],
        "materials": [{
            "alphaMode": "MASK", "alphaCutoff": 0.6,
            "pbrMetallicRoughness": {
                "baseColorTexture": { "index": 0 }, "metallicRoughnessTexture": { "index": 2 },
            },
            "normalTexture": { "index": 1 }, "occlusionTexture": { "index": 2 },
        }],
    });
    let path = dir.join("triangle.gltf");
    std::fs::write(&path, gltf.to_string()).unwrap();
    path
}

#[test]
fn a_gltfs_textures_are_averaged_as_what_their_material_uses_them_as() {
    let dir = Scratch::new();
    let store = dir.store();
    let path = textured_triangle(&dir.0);
    let import = |max_texture_size| -> ImportedAsset {
        let options = GltfImportOptions {
            max_texture_size,
            ..Default::default()
        };
        import_gltf_with(&path, &store, options).unwrap()
    };
    let hashes = |asset: &ImportedAsset| {
        let p = &asset.parts[0];
        [
            p.texture_hash.clone().unwrap(),
            p.normal_texture_hash.clone().unwrap(),
            p.metallic_roughness_texture_hash.clone().unwrap(),
            p.occlusion_texture_hash.clone().unwrap(),
        ]
    };
    let plain = import(None);
    assert!(plain.textures.iter().all(|t| t.resized.is_none()));
    // At its own size, exactly the import without a cap.
    assert_eq!(hashes(&import(Some(64))), hashes(&plain));

    let capped = import(Some(32));
    assert_eq!(capped.parts[0].mesh_hash, plain.parts[0].mesh_hash);
    let [color, normal, rough, occlusion] = hashes(&capped);
    // The image two slots share is still one texture.
    assert_eq!(rough, occlusion);
    assert_eq!(capped.textures.len(), 3);
    for texture in capped.textures.iter().map(|t| t.resized.as_ref().unwrap()) {
        assert_eq!((texture.from, texture.to), ([64, 32], [32, 16]));
    }
    // The strands average to an alpha under the cutoff, and are kept: as
    // much passes as the quarter that did.
    let color = stored(&store, &color);
    let passes = color.pixels().filter(|p| f32::from(p.0[3]) >= 0.6 * 255.0);
    assert!(passes.count() > 0, "the strands are gone");
    // Averaged as normals, and as data rather than color.
    let normal = stored(&store, &normal).get_pixel(3, 3).0;
    assert!(
        normal[0].abs_diff(128) <= 1 && normal[2] == 255,
        "{normal:?}"
    );
    assert_eq!(
        stored(&store, &rough).get_pixel(3, 3).0,
        [128, 128, 128, 255]
    );
}
