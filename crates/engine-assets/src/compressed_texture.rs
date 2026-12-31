//! BC7-compressed textures in the store (ADR-0106): a full mip chain,
//! made as the renderer makes one, each level compressed to the blocks a
//! GPU samples as they are, 16 bytes for 4×4 texels. A blob is `wefttex1`
//! and, zstd-compressed like a mesh (ADR-0084), what the texture holds,
//! its size, and every level's blocks, the largest first.
//!
//! The encoder is `rustbcx`'s port of bc7e, pure Rust in plain IEEE
//! arithmetic: the same image gives the same bytes on any machine and
//! number of threads.

use std::sync::OnceLock;

use image::RgbaImage;
use rustbcx::bc7e::{Bc7e, CompressBlockParams};

use crate::error::AssetError;
use crate::texture_filter::{
    level_size, mip_level_count, preserve_alpha_coverage, rgba8_chain, TextureKind,
};
use crate::vertex_codec::{seal, unseal};

const MAGIC: &[u8; 8] = b"wefttex1";
/// What the texture holds, then its width and height.
const HEADER_LEN: usize = 1 + 4 + 4;
/// A block's texels along each side.
pub const BLOCK_SIDE: u32 = 4;
/// A block's bytes.
pub const BLOCK_BYTES: u32 = 16;
/// The largest side a blob may claim: past any GPU's.
const MAX_SIDE: u32 = 1 << 15;

/// A texture as its BC7 blocks, every mip level of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompressedTexture {
    kind: TextureKind,
    width: u32,
    height: u32,
    /// Every level's blocks, the largest level first.
    blocks: Vec<u8>,
}

/// One mip level: its size in texels, and its blocks in rows from the top.
/// A level whose size isn't whole blocks has whole ones all the same, the
/// texels past its edge being copies of the edge's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompressedLevel<'a> {
    pub width: u32,
    pub height: u32,
    pub blocks: &'a [u8],
}

fn level_bytes((width, height): (u32, u32)) -> usize {
    (width.div_ceil(BLOCK_SIDE) * BLOCK_BYTES) as usize * height.div_ceil(BLOCK_SIDE) as usize
}

fn chain_bytes(width: u32, height: u32) -> usize {
    (0..mip_level_count(width, height))
        .map(|level| level_bytes(level_size(width, height, level)))
        .sum()
}

impl CompressedTexture {
    /// The size `width`×`height` is compressed at: each side the multiple
    /// of 4 at or below it, which WebGPU asks of a block-compressed
    /// texture. `None` when a side is less than one block.
    pub fn size_for(width: u32, height: u32) -> Option<(u32, u32)> {
        let whole = |side: u32| side / BLOCK_SIDE * BLOCK_SIDE;
        (width >= BLOCK_SIDE && height >= BLOCK_SIDE).then(|| (whole(width), whole(height)))
    }

    /// Compresses `base`, whose sides are multiples of 4, with its whole
    /// mip chain: the one the renderer would have made of it, a cutout's
    /// alpha keeping its coverage at `cutoff` (ADR-0048).
    pub fn compress(base: &RgbaImage, kind: TextureKind, cutoff: Option<f32>) -> Self {
        let (width, height) = base.dimensions();
        debug_assert_eq!(Self::size_for(width, height), Some((width, height)));
        let mut chain = rgba8_chain(base, kind);
        if let Some(cutoff) = cutoff {
            preserve_alpha_coverage(&mut chain, cutoff);
        }
        let mut tiles = Vec::with_capacity(chain_bytes(width, height) / BLOCK_BYTES as usize);
        for level in &chain {
            tiles.extend(level_tiles(level));
        }
        let mut blocks = vec![[0u8; BLOCK_BYTES as usize]; tiles.len()];
        encoder()
            .compress_blocks(&mut blocks, &tiles, &settings(kind))
            .expect("a block for each tile");
        Self {
            kind,
            width,
            height,
            blocks: blocks.concat(),
        }
    }

    /// What its texels hold, which picks the format a GPU reads its color
    /// blocks in and how its mips were averaged.
    pub fn kind(&self) -> TextureKind {
        self.kind
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Every mip level, the largest first, down to 1×1.
    pub fn levels(&self) -> impl Iterator<Item = CompressedLevel<'_>> {
        let mut rest = self.blocks.as_slice();
        (0..mip_level_count(self.width, self.height)).map(move |level| {
            let (width, height) = level_size(self.width, self.height, level);
            let (blocks, after) = rest.split_at(level_bytes((width, height)));
            rest = after;
            CompressedLevel {
                width,
                height,
                blocks,
            }
        })
    }

    /// The largest level's texels, for what reads a texture on the CPU.
    pub fn decode(&self) -> RgbaImage {
        self.levels().next().expect("at least one level").decode()
    }

    pub(crate) fn to_bytes(&self) -> Result<Vec<u8>, AssetError> {
        let mut payload = Vec::with_capacity(HEADER_LEN + self.blocks.len());
        payload.push(match self.kind {
            TextureKind::SrgbColor => 0,
            TextureKind::Linear => 1,
            TextureKind::Normal => 2,
        });
        payload.extend(self.width.to_le_bytes());
        payload.extend(self.height.to_le_bytes());
        payload.extend(&self.blocks);
        seal(MAGIC, &payload).map_err(AssetError::TextureEncodeFailed)
    }

    /// Whether `bytes` start as a compressed texture's do.
    pub fn is_stored(bytes: &[u8]) -> bool {
        bytes.starts_with(MAGIC)
    }

    /// Reads a stored blob; `None` for one that isn't a compressed
    /// texture. A corrupt one is `ASSET_ENCODE_ERROR`.
    pub fn from_bytes(bytes: &[u8]) -> Option<Result<Self, AssetError>> {
        let payload = unseal(MAGIC, bytes)?;
        Some(
            payload
                .and_then(Self::from_payload)
                .map_err(AssetError::TextureDecodeFailed),
        )
    }

    fn from_payload(payload: Vec<u8>) -> Result<Self, String> {
        let (header, blocks) = payload
            .split_first_chunk::<HEADER_LEN>()
            .ok_or("the header ends early")?;
        let [kind, w0, w1, w2, w3, h0, h1, h2, h3] = *header;
        let kind = match kind {
            0 => TextureKind::SrgbColor,
            1 => TextureKind::Linear,
            2 => TextureKind::Normal,
            other => return Err(format!("what it holds, {other}, isn't known")),
        };
        let width = u32::from_le_bytes([w0, w1, w2, w3]);
        let height = u32::from_le_bytes([h0, h1, h2, h3]);
        if width.max(height) > MAX_SIDE || Self::size_for(width, height) != Some((width, height)) {
            return Err(format!("{width}x{height} isn't whole blocks"));
        }
        let expected = chain_bytes(width, height);
        if blocks.len() != expected {
            return Err(format!(
                "{width}x{height} takes {expected} bytes of blocks, not {}",
                blocks.len()
            ));
        }
        Ok(Self {
            kind,
            width,
            height,
            blocks: blocks.to_vec(),
        })
    }
}

impl CompressedLevel<'_> {
    /// This level's texels. Decoding BC7 is exact: these are the values a
    /// GPU samples.
    pub fn decode(&self) -> RgbaImage {
        let mut out = RgbaImage::new(self.width, self.height);
        let columns = self.width.div_ceil(BLOCK_SIDE);
        let (blocks, _) = self.blocks.as_chunks::<{ BLOCK_BYTES as usize }>();
        for (i, block) in (0u32..).zip(blocks) {
            let mut texels = [[0u8; 4]; 16];
            // A block of no mode decodes to zeros, as on a GPU.
            let _ = rustbcx::bc7decomp::unpack_bc7(block, &mut texels);
            let (left, top) = (i % columns * BLOCK_SIDE, i / columns * BLOCK_SIDE);
            for (k, texel) in (0u32..).zip(texels) {
                let (x, y) = (left + k % BLOCK_SIDE, top + k / BLOCK_SIDE);
                if x < self.width && y < self.height {
                    out.put_pixel(x, y, image::Rgba(texel));
                }
            }
        }
        out
    }
}

/// `level` in 4×4 tiles, rows from the top, the edge's texels repeated
/// past it.
fn level_tiles(level: &RgbaImage) -> impl Iterator<Item = [[u8; 4]; 16]> + '_ {
    let (width, height) = level.dimensions();
    let (columns, rows) = (width.div_ceil(BLOCK_SIDE), height.div_ceil(BLOCK_SIDE));
    (0..rows).flat_map(move |row| {
        (0..columns).map(move |column| {
            std::array::from_fn(|k| {
                let k = k as u32;
                let x = (column * BLOCK_SIDE + k % BLOCK_SIDE).min(width - 1);
                let y = (row * BLOCK_SIDE + k / BLOCK_SIDE).min(height - 1);
                level.get_pixel(x, y).0
            })
        })
    })
}

/// The encoder's tables, made once.
fn encoder() -> &'static Bc7e {
    static ENCODER: OnceLock<Bc7e> = OnceLock::new();
    ENCODER.get_or_init(Bc7e::new)
}

/// How hard each kind is worked at. Changing it changes the hashes of
/// what's imported from then on.
fn settings(kind: TextureKind) -> CompressBlockParams {
    let mut settings = CompressBlockParams::veryslow(false);
    if kind == TextureKind::Normal {
        // Most of a normal's z points along it, where an error turns it
        // least; x and y are worth the more (ADR-0106).
        settings.weights = [4, 4, 1, 4];
    }
    settings
}
