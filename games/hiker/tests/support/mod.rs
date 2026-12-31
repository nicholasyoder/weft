//! The asset store the hiker's tests run on: what its simulation reads, all
//! of it committed. Textures and sounds aren't in it.

use std::path::Path;

use engine_assets::AssetStore;

/// Fills `dir` with the ground's heightmap and layer masks and the
/// fixture's skeleton, clips and meshes.
pub fn fill_store(dir: &Path) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let store = AssetStore::new(dir);
    let png = root.join("../trail/assets-src/hillside-height.png");
    engine_assets::import_heightmap(&png, &store).unwrap();
    // Kept gray and small: the generator's masks import from these to the
    // hashes `scenes/hillside.toml` names.
    for mask in ["needles", "rocky", "path"] {
        let png = root.join(format!("tests/fixtures/ground/{mask}.png"));
        engine_assets::import_texture(&png, &store).unwrap();
    }
    for shard in std::fs::read_dir(root.join("tests/fixtures/store")).unwrap() {
        for blob in std::fs::read_dir(shard.unwrap().path()).unwrap() {
            let bytes = std::fs::read(blob.unwrap().path()).unwrap();
            store.put(&bytes).unwrap();
        }
    }
}
