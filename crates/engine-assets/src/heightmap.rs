//! Heightmaps (ADR-0070): a terrain's heights, stored as a 16-bit
//! grayscale PNG, and the one triangulation of them that the renderer
//! draws and physics collides with.
//!
//! `engine import --heightmap` stores a 16-bit grayscale PNG source byte
//! for byte, so its hash is the file's own sha256. Anything else it can
//! read as gray (8-bit gray, or color whose channels are all equal) is
//! widened to 16 bits and stored as a 16-bit grayscale PNG. A color image
//! fails: a heightmap is one value per sample.

use std::path::Path;

use crate::error::AssetError;
use crate::store::{self, AssetStore};

/// A heightmap's samples along a side: at least 2, at most this many.
pub const MAX_HEIGHTMAP_SIDE: u32 = 8193;

/// A decoded heightmap: `width` samples along x (columns) by `depth` along
/// z (rows), row-major, the first row toward -Z.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heightmap {
    pub width: u32,
    pub depth: u32,
    pub samples: Vec<u16>,
}

/// What importing a heightmap stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedHeightmap {
    pub hash: String,
    pub width: u32,
    pub depth: u32,
}

impl Heightmap {
    /// The sample at `column` (x) and `row` (z).
    pub fn get(&self, column: u32, row: u32) -> u16 {
        self.samples[(row * self.width + column) as usize]
    }

    /// Decodes a stored heightmap: a 16-bit grayscale PNG. Anything else,
    /// such as a texture's hash given as a heightmap, fails with
    /// `ASSET_HEIGHTMAP_ERROR`.
    pub fn decode(bytes: &[u8], label: &str) -> Result<Self, AssetError> {
        let invalid = |reason: String| AssetError::HeightmapInvalid {
            path: label.to_string(),
            reason,
        };
        if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Err(invalid(
                "it isn't a PNG; import heightmaps with `engine import --heightmap`".to_string(),
            ));
        }
        let decoded = image::load_from_memory_with_format(bytes, image::ImageFormat::Png).map_err(
            |source| AssetError::ImageDecodeFailed {
                path: label.to_string(),
                source,
            },
        )?;
        match decoded {
            image::DynamicImage::ImageLuma16(gray) => Self::from_gray(gray, label),
            other => Err(invalid(format!(
                "it's a {:?} image, not 16-bit grayscale; import heightmaps with \
                 `engine import --heightmap`",
                other.color()
            ))),
        }
    }

    fn from_gray(
        gray: image::ImageBuffer<image::Luma<u16>, Vec<u16>>,
        label: &str,
    ) -> Result<Self, AssetError> {
        let (width, depth) = gray.dimensions();
        let side = 2..=MAX_HEIGHTMAP_SIDE;
        if !(side.contains(&width) && side.contains(&depth)) {
            return Err(AssetError::HeightmapInvalid {
                path: label.to_string(),
                reason: format!(
                    "it's {width}x{depth} samples; each side must be 2 to {MAX_HEIGHTMAP_SIDE}"
                ),
            });
        }
        Ok(Self {
            width,
            depth,
            samples: gray.into_raw(),
        })
    }

    /// The heightmap as a 16-bit grayscale PNG, the form the store holds.
    pub fn encode_png(&self) -> Result<Vec<u8>, AssetError> {
        let gray: image::ImageBuffer<image::Luma<u16>, Vec<u16>> =
            image::ImageBuffer::from_raw(self.width, self.depth, self.samples.clone())
                .expect("width x depth samples");
        let mut bytes = Vec::new();
        gray.write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .map_err(|source| AssetError::ImageDecodeFailed {
            path: "heightmap".to_string(),
            source,
        })?;
        Ok(bytes)
    }
}

/// Imports an image file as a heightmap, returning its hash and size. See
/// [`store_heightmap_bytes`].
pub fn import_heightmap(path: &Path, store: &AssetStore) -> Result<ImportedHeightmap, AssetError> {
    let bytes = store::read_file(path)?;
    store_heightmap_bytes(&bytes, &path.display().to_string(), store)
}

/// Stores one encoded image as a heightmap. A 16-bit grayscale PNG is
/// stored as it is; 8-bit gray, or color with equal channels, is widened
/// (`v * 257`, so white stays 65535) and stored as a 16-bit grayscale PNG.
pub fn store_heightmap_bytes(
    bytes: &[u8],
    label: &str,
    store: &AssetStore,
) -> Result<ImportedHeightmap, AssetError> {
    let decode_error = |source| AssetError::ImageDecodeFailed {
        path: label.to_string(),
        source,
    };
    let invalid = |reason: String| AssetError::HeightmapInvalid {
        path: label.to_string(),
        reason,
    };
    let decoded = image::load_from_memory(bytes).map_err(decode_error)?;
    let is_png = bytes.starts_with(b"\x89PNG\r\n\x1a\n");
    if let (true, image::DynamicImage::ImageLuma16(gray)) = (is_png, &decoded) {
        let map = Heightmap::from_gray(gray.clone(), label)?;
        let hash = store.put(bytes)?;
        return Ok(ImportedHeightmap {
            hash,
            width: map.width,
            depth: map.depth,
        });
    }
    let (width, depth) = (decoded.width(), decoded.height());
    let rgba = decoded.to_rgba16();
    let mut samples = Vec::with_capacity((width * depth) as usize);
    for p in rgba.pixels() {
        let [r, g, b, _] = p.0;
        if r != g || g != b {
            return Err(invalid(
                "it has color; a heightmap is grayscale, one height per sample".to_string(),
            ));
        }
        samples.push(r);
    }
    let gray = image::ImageBuffer::from_raw(width, depth, samples).expect("one sample a pixel");
    let map = Heightmap::from_gray(gray, label)?;
    let hash = store.put(&map.encode_png()?)?;
    Ok(ImportedHeightmap {
        hash,
        width: map.width,
        depth: map.depth,
    })
}

/// Reads and decodes the heightmap `hash` from `store`.
pub fn load_heightmap(store: &AssetStore, hash: &str) -> Result<Heightmap, AssetError> {
    Heightmap::decode(&store.get(hash)?, hash)
}

/// A heightmap as ground: its heights in metres on a grid `size` metres
/// across, centred on the origin (ADR-0070). Cell `(column, row)` is two
/// triangles split along the diagonal from its `(x0, z1)` corner to its
/// `(x1, z0)` corner, which is how rapier's heightfield splits it, so
/// what's drawn at the finest level and what's collided with are the same
/// surface, and [`TerrainGrid::height_at`] is exact for both.
#[derive(Debug, Clone, PartialEq)]
pub struct TerrainGrid {
    pub columns: u32,
    pub rows: u32,
    pub size: [f32; 2],
    /// Row-major, metres.
    pub heights: Vec<f32>,
}

impl TerrainGrid {
    /// The grid of `map`, `size` metres across, a sample of 0 at
    /// `height_range[0]` and 65535 at `height_range[1]`.
    pub fn new(map: &Heightmap, size: [f32; 2], height_range: [f32; 2]) -> Self {
        let [lo, hi] = height_range;
        Self {
            columns: map.width,
            rows: map.depth,
            size,
            heights: map
                .samples
                .iter()
                .map(|&s| lo + (hi - lo) * (f32::from(s) / 65535.0))
                .collect(),
        }
    }

    /// Metres between samples along x and z.
    pub fn spacing(&self) -> [f32; 2] {
        [
            self.size[0] / (self.columns - 1) as f32,
            self.size[1] / (self.rows - 1) as f32,
        ]
    }

    /// The height of the sample at `column` and `row`.
    pub fn height(&self, column: u32, row: u32) -> f32 {
        self.heights[(row * self.columns + column) as usize]
    }

    /// Where the sample at `column` and `row` is, relative to the centre.
    pub fn position(&self, column: u32, row: u32) -> glam::Vec3 {
        let [dx, dz] = self.spacing();
        glam::Vec3::new(
            -self.size[0] * 0.5 + dx * column as f32,
            self.height(column, row),
            -self.size[1] * 0.5 + dz * row as f32,
        )
    }

    /// The lowest and highest heights.
    pub fn height_bounds(&self) -> (f32, f32) {
        self.heights
            .iter()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), &h| {
                (lo.min(h), hi.max(h))
            })
    }

    /// The cell under `(x, z)` (relative to the centre, clamped to the
    /// grid) and the point's place in it, 0 to 1 along x and z.
    fn cell(&self, x: f32, z: f32) -> (u32, u32, f32, f32) {
        let [dx, dz] = self.spacing();
        let gx = ((x + self.size[0] * 0.5) / dx).clamp(0.0, (self.columns - 1) as f32);
        let gz = ((z + self.size[1] * 0.5) / dz).clamp(0.0, (self.rows - 1) as f32);
        let column = (gx.floor() as u32).min(self.columns - 2);
        let row = (gz.floor() as u32).min(self.rows - 2);
        (column, row, gx - column as f32, gz - row as f32)
    }

    /// The ground's height at `(x, z)` relative to the centre, on its
    /// triangles; past the edges, the edge's.
    pub fn height_at(&self, x: f32, z: f32) -> f32 {
        let (c, r, fx, fz) = self.cell(x, z);
        let h00 = self.height(c, r);
        let h10 = self.height(c, r + 1);
        let h01 = self.height(c + 1, r);
        let h11 = self.height(c + 1, r + 1);
        if fx + fz <= 1.0 {
            h00 + fx * (h01 - h00) + fz * (h10 - h00)
        } else {
            h11 + (1.0 - fx) * (h10 - h11) + (1.0 - fz) * (h01 - h11)
        }
    }

    /// The upward unit normal of the triangle under `(x, z)`.
    pub fn normal_at(&self, x: f32, z: f32) -> glam::Vec3 {
        let (c, r, fx, fz) = self.cell(x, z);
        let [dx, dz] = self.spacing();
        let h00 = self.height(c, r);
        let h10 = self.height(c, r + 1);
        let h01 = self.height(c + 1, r);
        let h11 = self.height(c + 1, r + 1);
        // The triangle's slopes along x and z.
        let (sx, sz) = if fx + fz <= 1.0 {
            ((h01 - h00) / dx, (h10 - h00) / dz)
        } else {
            ((h11 - h10) / dx, (h11 - h01) / dz)
        };
        glam::Vec3::new(-sx, 1.0, -sz).normalize()
    }

    /// The smooth normal at a sample: central differences of its
    /// neighbours (one-sided at the edges), what shading uses so a coarse
    /// level of detail is lit like the finest.
    pub fn sample_normal(&self, column: u32, row: u32) -> glam::Vec3 {
        let [dx, dz] = self.spacing();
        let (c0, c1) = (column.saturating_sub(1), (column + 1).min(self.columns - 1));
        let (r0, r1) = (row.saturating_sub(1), (row + 1).min(self.rows - 1));
        let sx = (self.height(c1, row) - self.height(c0, row)) / (dx * (c1 - c0) as f32);
        let sz = (self.height(column, r1) - self.height(column, r0)) / (dz * (r1 - r0) as f32);
        glam::Vec3::new(-sx, 1.0, -sz).normalize()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(width: u32, depth: u32, f: impl Fn(u32, u32) -> u16) -> Heightmap {
        let samples = (0..depth)
            .flat_map(|r| (0..width).map(move |c| (c, r)))
            .map(|(c, r)| f(c, r))
            .collect();
        Heightmap {
            width,
            depth,
            samples,
        }
    }

    fn temp_store(name: &str) -> (std::path::PathBuf, AssetStore) {
        let dir =
            std::env::temp_dir().join(format!("weft-heightmap-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        (dir.clone(), AssetStore::new(dir))
    }

    #[test]
    fn a_16_bit_png_is_stored_as_it_is_and_decodes_to_its_samples() {
        let (dir, store) = temp_store("16");
        let m = map(5, 3, |c, r| (c * 1000 + r * 7) as u16);
        let bytes = m.encode_png().unwrap();
        let imported = store_heightmap_bytes(&bytes, "m.png", &store).unwrap();
        assert_eq!((imported.width, imported.depth), (5, 3));
        assert_eq!(store.get(&imported.hash).unwrap(), bytes);
        assert_eq!(load_heightmap(&store, &imported.hash).unwrap(), m);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_8_bit_gray_image_is_widened_and_color_is_rejected() {
        let (dir, store) = temp_store("8");
        let gray = image::GrayImage::from_fn(4, 4, |x, _| image::Luma([(x * 85) as u8]));
        let mut bytes = Vec::new();
        gray.write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
        let imported = store_heightmap_bytes(&bytes, "g.png", &store).unwrap();
        let back = load_heightmap(&store, &imported.hash).unwrap();
        assert_eq!(back.get(3, 0), 65535);
        assert_eq!(back.get(1, 2), 85 * 257);

        let color = image::RgbImage::from_fn(4, 4, |x, _| image::Rgb([x as u8, 0, 0]));
        let mut bytes = Vec::new();
        color
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        let err = store_heightmap_bytes(&bytes, "c.png", &store).unwrap_err();
        assert_eq!(err.code(), "ASSET_HEIGHTMAP_ERROR");
        // A texture (8-bit RGBA) given as a heightmap fails to decode.
        let err = Heightmap::decode(&bytes, "c").unwrap_err();
        assert_eq!(err.code(), "ASSET_HEIGHTMAP_ERROR");
        let one_row = map(4, 1, |_, _| 0).encode_png().unwrap();
        let err = store_heightmap_bytes(&one_row, "row.png", &store).unwrap_err();
        assert!(err.to_string().contains("4x1"), "{err}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn heights_follow_the_two_triangles_of_each_cell() {
        // 3x3 samples over 2 m x 2 m: one bump in the middle.
        let m = map(3, 3, |c, r| if (c, r) == (1, 1) { 65535 } else { 0 });
        let grid = TerrainGrid::new(&m, [2.0, 2.0], [0.0, 1.0]);
        assert_eq!(grid.spacing(), [1.0, 1.0]);
        assert_eq!(grid.position(1, 1), glam::Vec3::new(0.0, 1.0, 0.0));
        assert_eq!(grid.height_at(0.0, 0.0), 1.0);
        // Cell (0, 0) spans x, z in [-1, 0]; its diagonal runs from
        // (-1, 0) to (0, -1), both at 0, so its centre is on the ground.
        assert!(grid.height_at(-0.5, -0.5).abs() < 1e-6);
        // Past the diagonal, toward the bump's corner: the far triangle.
        assert!((grid.height_at(-0.25, -0.25) - 0.5).abs() < 1e-6);
        assert!((grid.height_at(-0.75, -0.75) - 0.0).abs() < 1e-6);
        // Past the edges, clamped.
        assert_eq!(grid.height_at(-5.0, -5.0), 0.0);
        let n = grid.normal_at(-0.25, -0.25);
        assert!(n.y > 0.0 && n.x < 0.0 && n.z < 0.0, "{n}");
        assert_eq!(grid.sample_normal(1, 1), glam::Vec3::Y);
        assert_eq!(grid.height_bounds(), (0.0, 1.0));
    }
}
