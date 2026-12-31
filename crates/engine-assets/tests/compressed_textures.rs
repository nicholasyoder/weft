//! BC7-compressed textures (ADR-0106): a stored blob holds the mip chain
//! the renderer would have made, close to it at every texel, the same bytes
//! every time; what can't be whole blocks is made to be or left alone; and
//! nothing changes for an import that doesn't ask.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use engine_assets::texture_filter::{preserve_alpha_coverage, rgba8_chain, TextureKind};
use engine_assets::{
    decode_texture, import_gltf_with, import_texture, import_texture_with, AssetStore,
    CompressedTexture, GltfImportOptions, StoredTexture, TextureFormat, TextureImportOptions,
};
use image::{Rgba, RgbaImage};

const KINDS: [TextureKind; 3] = [
    TextureKind::SrgbColor,
    TextureKind::Linear,
    TextureKind::Normal,
];

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("bc7-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn store(&self) -> AssetStore {
        AssetStore::new(self.0.join("store"))
    }
    fn image(&self, name: &str, image: &RgbaImage) -> PathBuf {
        let path = self.0.join(name);
        image.save(&path).unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn compress(path: &Path, store: &AssetStore, kind: TextureKind) -> StoredTexture {
    let options = TextureImportOptions {
        compress: true,
        kind: Some(kind),
        ..Default::default()
    };
    import_texture_with(path, store, options).unwrap()
}

fn read(store: &AssetStore, hash: &str) -> CompressedTexture {
    CompressedTexture::from_bytes(&store.get(hash).unwrap())
        .expect("a compressed texture")
        .unwrap()
}

/// Bumps as a normal map packs them, a wave every 18 texels: rough going
/// for a block.
fn bumps(width: u32, height: u32) -> RgbaImage {
    RgbaImage::from_fn(width, height, |x, y| {
        let slope = |v: u32| 0.6 * (v as f32 * 0.35).sin();
        let n = glam::Vec3::new(slope(x), slope(y + 3), 1.0).normalize();
        let pack = |c: f32| ((c * 0.5 + 0.5) * 255.0).round() as u8;
        Rgba([pack(n.x), pack(n.y), pack(n.z), 255])
    })
}

/// Integer arithmetic only, so its hash can be pinned.
fn stripes(width: u32, height: u32) -> RgbaImage {
    RgbaImage::from_fn(width, height, |x, y| {
        let c = |a: u32, b: u32| ((x * a + y * b) % 256) as u8;
        Rgba([c(3, 1), c(1, 5), c(2, 2), 255 - c(1, 1) / 2])
    })
}

#[test]
fn every_level_is_the_renderers_mip_near_enough() {
    let dir = Scratch::new();
    let store = dir.store();
    // The second's levels are 20x12, 10x6, 5x3, 2x1 and 1x1: only the
    // first is whole blocks.
    for (width, height) in [(64, 32), (20, 12), (4, 64)] {
        let image = bumps(width, height);
        let path = dir.image("bumps.png", &image);
        for kind in KINDS {
            let stored = compress(&path, &store, kind);
            assert_eq!(stored.resized, None);
            assert_eq!(stored.compressed, Some(([width, height], kind)));
            let texture = read(&store, &stored.hash);
            assert_eq!(texture.kind(), kind);
            assert_eq!(texture.dimensions(), (width, height));

            let chain = rgba8_chain(&image, kind);
            assert_eq!(texture.levels().count(), chain.len());
            for (level, expected) in texture.levels().zip(&chain) {
                assert_eq!((level.width, level.height), expected.dimensions());
                let blocks = level.width.div_ceil(4) * level.height.div_ceil(4);
                assert_eq!(level.blocks.len() as u32, blocks * 16);
                let decoded = level.decode();
                let mut squared = 0.0;
                for (a, b) in decoded.pixels().zip(expected.pixels()) {
                    for (a, b) in a.0.iter().zip(b.0) {
                        let off = f64::from(a.abs_diff(b));
                        assert!(off <= 24.0, "{kind:?} {:?}: {off}", expected.dimensions());
                        squared += off * off;
                    }
                }
                let rms = (squared / f64::from(level.width * level.height * 4)).sqrt();
                assert!(rms < 5.0, "{kind:?} {:?}: {rms}", expected.dimensions());
            }
            // What reads one texture on the CPU gets the largest level.
            let bytes = store.get(&stored.hash).unwrap();
            assert_eq!(TextureFormat::sniff(&bytes), Some(TextureFormat::Bc7));
            let largest = texture.levels().next().unwrap().decode();
            assert!(decode_texture(&bytes, "bc7").unwrap() == largest);
        }
    }
}

/// The bytes are a stored texture's hash, so they may not depend on the
/// run, and a new encoder is a change to make on purpose: these hashes
/// then change here, and every compressed asset's with them.
#[test]
fn the_same_image_always_gives_the_same_blob() {
    let dir = Scratch::new();
    let store = dir.store();
    let path = dir.image("stripes.png", &stripes(128, 64));
    let hashes = KINDS.map(|kind| compress(&path, &store, kind).hash);
    assert_eq!(
        hashes,
        [
            "a62aad6a8678b3ccdbb2c7973b0322ec1e23e732c867c6f0ccff1ffc7f34b72b",
            "f8c9a84c304a8edf065ebde67cad504079d4a48deaf1a2395bcbfae261177cbb",
            "433cfe39410bd604540ffd990c6bdd3273e7d3ce02d5eca27c8f12bd2d78967b"
        ]
    );
    assert_eq!(KINDS.map(|kind| compress(&path, &store, kind).hash), hashes);
}

#[test]
fn normals_keep_their_direction() {
    let dir = Scratch::new();
    let store = dir.store();
    let image = bumps(128, 128);
    let path = dir.image("normal.png", &image);
    let decoded = read(&store, &compress(&path, &store, TextureKind::Normal).hash).decode();
    let unpack = |p: &Rgba<u8>| {
        glam::Vec3::from_array([p.0[0], p.0[1], p.0[2]].map(|c| f32::from(c) / 127.5 - 1.0))
            .normalize()
    };
    let angles: Vec<f32> = decoded
        .pixels()
        .zip(image.pixels())
        .map(|(a, b)| unpack(a).angle_between(unpack(b)).to_degrees())
        .collect();
    let mean = angles.iter().sum::<f32>() / angles.len() as f32;
    let worst = angles.iter().fold(0f32, |a, &b| a.max(b));
    assert!(mean < 1.2 && worst < 6.0, "mean {mean}, worst {worst}");

    // A flat map stays exactly flat: no tilt over a plain surface.
    let flat = RgbaImage::from_pixel(16, 16, Rgba([128, 128, 255, 255]));
    let path = dir.image("flat.png", &flat);
    let texture = read(&store, &compress(&path, &store, TextureKind::Normal).hash);
    for level in texture.levels() {
        assert!(level.decode().pixels().all(|p| p.0 == [128, 128, 255, 255]));
    }
}

#[test]
fn a_side_that_isnt_whole_blocks_is_made_so_or_the_texture_left_alone() {
    let dir = Scratch::new();
    let store = dir.store();
    let path = dir.image("odd.png", &stripes(131, 66));
    let stored = compress(&path, &store, TextureKind::SrgbColor);
    let resized = stored.resized.unwrap();
    assert_eq!((resized.from, resized.to), ([131, 66], [128, 64]));
    assert_eq!(resized.hash, stored.hash);
    assert_eq!(read(&store, &stored.hash).dimensions(), (128, 64));

    // With a cap: capped first, 100x50, then whole blocks.
    let options = TextureImportOptions {
        max_size: Some(100),
        compress: true,
        kind: None,
    };
    let capped = import_texture_with(&path, &store, options).unwrap();
    assert_eq!(capped.compressed, Some(([100, 48], TextureKind::SrgbColor)));

    // No whole block in it: stored as without the option.
    let thin = dir.image("thin.png", &stripes(64, 3));
    let stored = compress(&thin, &store, TextureKind::Linear);
    assert_eq!((stored.resized, stored.compressed), (None, None));
    assert_eq!(stored.hash, import_texture(&thin, &store).unwrap());
}

#[test]
fn a_gltfs_textures_are_compressed_as_what_their_material_uses_them_as() {
    let dir = Scratch::new();
    let store = dir.store();
    let fixture = |name: &str| Path::new("tests/fixtures").join(name);
    let import = |name: &str, compress_textures| {
        let options = GltfImportOptions {
            compress_textures,
            ..Default::default()
        };
        import_gltf_with(&fixture(name), &store, options).unwrap()
    };
    let mut seen = Vec::new();
    for name in ["box_alpha_mask.gltf", "box_normal_map.gltf", "box_orm.gltf"] {
        let plain = import(name, false);
        let compressed = import(name, true);
        assert!(plain.textures.iter().all(|t| t.compressed.is_none()));
        for (p, c) in plain.parts.iter().zip(&compressed.parts) {
            // Only the textures change.
            assert_eq!(p.mesh_hash, c.mesh_hash);
            for (kind, plain, hash) in [
                (TextureKind::SrgbColor, &p.texture_hash, &c.texture_hash),
                (
                    TextureKind::Normal,
                    &p.normal_texture_hash,
                    &c.normal_texture_hash,
                ),
                (
                    TextureKind::Linear,
                    &p.metallic_roughness_texture_hash,
                    &c.metallic_roughness_texture_hash,
                ),
                (
                    TextureKind::Linear,
                    &p.occlusion_texture_hash,
                    &c.occlusion_texture_hash,
                ),
            ] {
                let (Some(plain), Some(hash)) = (plain, hash) else {
                    assert_eq!(plain, hash);
                    continue;
                };
                assert!(CompressedTexture::from_bytes(&store.get(plain).unwrap()).is_none());
                let texture = read(&store, hash);
                assert_eq!(texture.kind(), kind, "{name}");
                seen.push(kind);
                // A cutout's mips keep its coverage.
                if kind == TextureKind::SrgbColor && name == "box_alpha_mask.gltf" {
                    let base = decode_texture(&store.get(plain).unwrap(), plain).unwrap();
                    let mut chain = rgba8_chain(&base, kind);
                    preserve_alpha_coverage(&mut chain, p.alpha_cutoff);
                    for (level, expected) in texture.levels().zip(&chain) {
                        for (a, b) in level.decode().pixels().zip(expected.pixels()) {
                            assert!(a.0[3].abs_diff(b.0[3]) <= 12, "{a:?} {b:?}");
                        }
                    }
                }
            }
        }
    }
    for kind in KINDS {
        assert!(seen.contains(&kind), "{kind:?} wasn't covered");
    }
}

#[test]
fn a_corrupt_blob_is_a_structured_error() {
    let dir = Scratch::new();
    let store = dir.store();
    let path = dir.image("stripes.png", &stripes(16, 16));
    let good = store
        .get(&compress(&path, &store, TextureKind::Linear).hash)
        .unwrap();
    for n in 8..good.len() {
        let err = decode_texture(&good[..n], "cut").unwrap_err();
        assert_eq!(err.code(), "ASSET_ENCODE_ERROR", "{n} bytes: {err}");
    }
    let err = decode_texture(b"wefttex", "not one").unwrap_err();
    assert_eq!(err.code(), "ASSET_IMAGE_ERROR");
}
