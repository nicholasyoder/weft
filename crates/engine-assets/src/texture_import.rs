//! Material textures in the store (ADR-0066). A JPEG source is stored as
//! its own bytes; anything else is decoded and stored re-encoded as an
//! 8-bit RGBA PNG. A texture blob is therefore always a PNG or a JPEG,
//! told apart by its first bytes, and [`decode_texture`] is the one place
//! that turns either back into pixels. An import can cap a texture's
//! longest side (ADR-0103): one over it is averaged down and stored as a
//! PNG, whatever its source.

use std::path::Path;

use crate::error::AssetError;
use crate::store::{self, AssetStore};
use crate::texture_filter::{self, TextureKind};

/// The two encodings a texture blob can be in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextureFormat {
    Png,
    Jpeg,
}

impl TextureFormat {
    /// Sniffs `bytes`' signature: PNG's 8-byte magic, or JPEG's SOI marker
    /// followed by the start of a marker. `None` for anything else.
    pub fn sniff(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Self::Png)
        } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            Some(Self::Jpeg)
        } else {
            None
        }
    }

    fn image_format(self) -> image::ImageFormat {
        match self {
            Self::Png => image::ImageFormat::Png,
            Self::Jpeg => image::ImageFormat::Jpeg,
        }
    }
}

/// Imports an image file (any format the `image` crate decodes) as a
/// texture, returning its hash. See [`store_texture_bytes`].
pub fn import_texture(path: &Path, store: &AssetStore) -> Result<String, AssetError> {
    Ok(import_texture_with(path, store, None)?.0)
}

/// [`import_texture`], its longest side at most `max_side` texels
/// (ADR-0103; `None`, or a texture that fits, stores what
/// [`import_texture`] does). A loose image doesn't say what it holds, so
/// it's averaged down as color. Returns the hash, and what was resized.
pub fn import_texture_with(
    path: &Path,
    store: &AssetStore,
    max_side: Option<u32>,
) -> Result<(String, Option<ResizedTexture>), AssetError> {
    let bytes = store::read_file(path)?;
    let cap = max_side.map(|max_side| TextureCap {
        max_side,
        kind: TextureKind::SrgbColor,
        cutoff: None,
    });
    store_texture_bytes(&bytes, &path.display().to_string(), store, cap)
}

/// A texture an import's cap made smaller (ADR-0103).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResizedTexture {
    /// The stored texture's hash.
    pub hash: String,
    /// Its source's width and height.
    pub from: [u32; 2],
    /// The stored one's.
    pub to: [u32; 2],
}

/// The most texels a stored texture may have on its longest side, and what
/// averaging it down needs to know of its use.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TextureCap {
    pub max_side: u32,
    pub kind: TextureKind,
    /// A cutout's `alphaCutoff`: its alpha keeps its coverage at that, as
    /// the renderer's mips do (ADR-0048).
    pub cutoff: Option<f32>,
}

/// Stores one encoded image as a texture. A JPEG is checked to decode and
/// stored byte for byte, so its hash is the source file's own sha256:
/// re-encoding a lossy JPEG losslessly only made it ~2.5× bigger. Any
/// other format is decoded, converted to 8-bit RGBA and stored as a PNG,
/// which normalizes palette, grey and 16-bit sources into one shape.
/// Either way the pixels [`decode_texture`] gives back are the same as
/// decoding the source, unless it's over `cap`: then the pixels averaged
/// down to it are stored as a PNG, a JPEG's too.
pub(crate) fn store_texture_bytes(
    bytes: &[u8],
    label: &str,
    store: &AssetStore,
    cap: Option<TextureCap>,
) -> Result<(String, Option<ResizedTexture>), AssetError> {
    let decode_error = |source| AssetError::ImageDecodeFailed {
        path: label.to_string(),
        source,
    };
    let jpeg = TextureFormat::sniff(bytes) == Some(TextureFormat::Jpeg);
    let decoded = if jpeg {
        image::load_from_memory_with_format(bytes, image::ImageFormat::Jpeg)
    } else {
        image::load_from_memory(bytes)
    }
    // Fail at import, not at the first render.
    .map_err(decode_error)?;
    let from = [decoded.width(), decoded.height()];
    let over = cap.filter(|cap| from[0].max(from[1]) > cap.max_side);
    if jpeg && over.is_none() {
        return Ok((store.put(bytes)?, None));
    }
    let mut pixels = decoded.into_rgba8();
    if let Some(cap) = over {
        let (width, height) = texture_filter::capped_size(from[0], from[1], cap.max_side);
        let capped = texture_filter::downsample(&pixels, width, height, cap.kind);
        let mut pair = [pixels, capped];
        if let Some(cutoff) = cap.cutoff {
            texture_filter::preserve_alpha_coverage(&mut pair, cutoff);
        }
        [_, pixels] = pair;
    }
    let to = [pixels.width(), pixels.height()];
    let mut png_bytes = Vec::new();
    pixels
        .write_to(
            &mut std::io::Cursor::new(&mut png_bytes),
            image::ImageFormat::Png,
        )
        .map_err(decode_error)?;
    let hash = store.put(&png_bytes)?;
    let resized = over.map(|_| ResizedTexture {
        hash: hash.clone(),
        from,
        to,
    });
    Ok((hash, resized))
}

/// Decodes a texture blob, a PNG or a JPEG by its signature, to 8-bit
/// RGBA. `label` names it in errors (the renderer passes its hash). A blob
/// in neither format, such as a mesh's hash given as a texture, fails with
/// `ASSET_IMAGE_ERROR`.
pub fn decode_texture(bytes: &[u8], label: &str) -> Result<image::RgbaImage, AssetError> {
    let format = TextureFormat::sniff(bytes).ok_or_else(|| AssetError::TextureFormatUnknown {
        path: label.to_string(),
    })?;
    let decoded =
        image::load_from_memory_with_format(bytes, format.image_format()).map_err(|source| {
            AssetError::ImageDecodeFailed {
                path: label.to_string(),
                source,
            }
        })?;
    Ok(decoded.into_rgba8())
}
