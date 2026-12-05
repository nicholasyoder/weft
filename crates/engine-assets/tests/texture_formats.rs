//! Texture blobs are a JPEG stored as its source bytes or a PNG re-encoded
//! from anything else (ADR-0066), told apart by their signature.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine as _;
use engine_assets::{decode_texture, import_gltf, import_texture, AssetStore, TextureFormat};
use sha2::{Digest, Sha256};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("engine-assets-jpeg-{}-{n}", std::process::id()))
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The Cesium logo as a JPEG, as a Poly Haven texture would arrive.
fn logo_jpeg() -> Vec<u8> {
    let rgb = image::open(fixture("CesiumLogoFlat.png"))
        .unwrap()
        .to_rgb8();
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 85)
        .encode_image(&rgb)
        .unwrap();
    bytes
}

/// What import stored for a JPEG before ADR-0066: its decoded pixels as
/// an RGBA PNG.
fn reencoded_png(jpeg: &[u8]) -> Vec<u8> {
    let mut png = Vec::new();
    image::load_from_memory(jpeg)
        .unwrap()
        .to_rgba8()
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    png
}

/// `box_textured.gltf`, in `dir` with its buffer, its base color image
/// replaced by `image`.
fn textured_box(dir: &Path, image: serde_json::Value) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::copy(fixture("BoxTextured0.bin"), dir.join("BoxTextured0.bin")).unwrap();
    let mut gltf: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(fixture("box_textured.gltf")).unwrap())
            .unwrap();
    gltf["images"] = serde_json::json!([image]);
    let path = dir.join("box.gltf");
    std::fs::write(&path, serde_json::to_string(&gltf).unwrap()).unwrap();
    path
}

#[test]
fn a_loose_jpeg_is_stored_byte_for_byte_under_its_own_hash() {
    let dir = scratch_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let jpeg = logo_jpeg();
    std::fs::write(dir.join("logo.jpg"), &jpeg).unwrap();
    let store = AssetStore::new(dir.join("store"));

    let hash = import_texture(&dir.join("logo.jpg"), &store).unwrap();

    assert_eq!(hash, sha256_hex(&jpeg));
    assert_eq!(store.get(&hash).unwrap(), jpeg);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_stored_jpeg_decodes_to_the_pixels_its_png_reencoding_held() {
    // An old store's PNG of a JPEG and the JPEG itself are the same texture.
    let jpeg = logo_jpeg();
    let from_jpeg = decode_texture(&jpeg, "jpeg").unwrap();
    let from_png = decode_texture(&reencoded_png(&jpeg), "png").unwrap();
    assert_eq!(from_jpeg.dimensions(), from_png.dimensions());
    assert!(from_jpeg.as_raw() == from_png.as_raw());
    assert!(from_jpeg.pixels().all(|p| p[3] == 255));
}

#[test]
fn a_png_is_still_reencoded_and_keeps_its_hash() {
    // The PNG path is unchanged, so stores and scenes from before ADR-0066
    // keep their PNG textures' hashes (this one is in engine-cli's fixture
    // store).
    let dir = scratch_dir();
    let store = AssetStore::new(&dir);
    let hash = import_texture(&fixture("CesiumLogoFlat.png"), &store).unwrap();
    assert_eq!(
        hash,
        "2ee1a0310d92cfcca69dcb3c0380e9612828f47172f8cb3b394ea0ddfb9f11e0"
    );
    let bytes = store.get(&hash).unwrap();
    assert_eq!(TextureFormat::sniff(&bytes), Some(TextureFormat::Png));
    let source = image::open(fixture("CesiumLogoFlat.png"))
        .unwrap()
        .to_rgba8();
    assert!(decode_texture(&bytes, &hash).unwrap() == source);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_gltf_png_texture_has_the_same_hash_as_the_loose_file() {
    let dir = scratch_dir();
    let store = AssetStore::new(&dir);
    let imported = import_gltf(&fixture("box_textured.gltf"), &store).unwrap();
    assert_eq!(
        imported.parts[0].texture_hash.as_deref(),
        Some("2ee1a0310d92cfcca69dcb3c0380e9612828f47172f8cb3b394ea0ddfb9f11e0")
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_gltf_jpeg_is_stored_as_itself_from_a_file_a_data_uri_or_a_buffer_view() {
    let jpeg = logo_jpeg();
    let expected = sha256_hex(&jpeg);

    // A file beside the glTF, its URI percent-encoded.
    let dir = scratch_dir();
    std::fs::create_dir_all(dir.join("tex")).unwrap();
    std::fs::write(dir.join("tex/logo one.jpg"), &jpeg).unwrap();
    let path = textured_box(&dir, serde_json::json!({ "uri": "tex/logo%20one.jpg" }));
    let store = AssetStore::new(dir.join("store"));
    let imported = import_gltf(&path, &store).unwrap();
    assert_eq!(imported.parts[0].texture_hash.as_deref(), Some(&*expected));
    assert_eq!(store.get(&expected).unwrap(), jpeg);

    // A data URI.
    let data = base64::engine::general_purpose::STANDARD.encode(&jpeg);
    let path = textured_box(
        &dir,
        serde_json::json!({ "uri": format!("data:image/jpeg;base64,{data}") }),
    );
    let imported = import_gltf(&path, &store).unwrap();
    assert_eq!(imported.parts[0].texture_hash.as_deref(), Some(&*expected));

    // A buffer view, as in a GLB: the image sits in a second buffer.
    std::fs::write(dir.join("image.bin"), &jpeg).unwrap();
    let path = textured_box(
        &dir,
        serde_json::json!({ "bufferView": 4, "mimeType": "image/jpeg" }),
    );
    let mut gltf: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let views = gltf["bufferViews"].as_array().unwrap().len();
    gltf["images"][0]["bufferView"] = views.into();
    gltf["buffers"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({ "uri": "image.bin", "byteLength": jpeg.len() }));
    gltf["bufferViews"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({ "buffer": 1, "byteOffset": 0, "byteLength": jpeg.len() }));
    std::fs::write(&path, serde_json::to_string(&gltf).unwrap()).unwrap();
    let imported = import_gltf(&path, &store).unwrap();
    assert_eq!(imported.parts[0].texture_hash.as_deref(), Some(&*expected));

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_jpeg_that_doesnt_decode_fails_the_import_and_stores_nothing() {
    let dir = scratch_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let mut jpeg = logo_jpeg();
    jpeg.truncate(64);
    std::fs::write(dir.join("broken.jpg"), &jpeg).unwrap();
    let store = AssetStore::new(dir.join("store"));

    let err = import_texture(&dir.join("broken.jpg"), &store).unwrap_err();

    assert_eq!(err.code(), "ASSET_IMAGE_ERROR");
    assert!(!dir.join("store").exists());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_blob_neither_png_nor_jpeg_is_not_a_texture() {
    let err = decode_texture(b"not an image at all", "abc123").unwrap_err();
    assert_eq!(err.code(), "ASSET_IMAGE_ERROR");
    assert!(err.to_string().contains("abc123"), "{err}");
}

#[test]
fn sniff_reads_the_signature() {
    assert_eq!(
        TextureFormat::sniff(b"\x89PNG\r\n\x1a\n...."),
        Some(TextureFormat::Png)
    );
    assert_eq!(
        TextureFormat::sniff(&[0xFF, 0xD8, 0xFF, 0xE0]),
        Some(TextureFormat::Jpeg)
    );
    assert_eq!(TextureFormat::sniff(&[0xFF, 0xD8]), None);
    assert_eq!(TextureFormat::sniff(b"#?RADIANCE"), None);
}
