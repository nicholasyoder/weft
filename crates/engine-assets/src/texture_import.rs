//! Material textures in the store (ADR-0066). A JPEG source is stored as
//! its own bytes; anything else is decoded and stored re-encoded as an
//! 8-bit RGBA PNG. A texture blob is therefore always a PNG or a JPEG,
//! told apart by its first bytes, and [`decode_texture`] is the one place
//! that turns either back into pixels.

use std::path::Path;

use crate::error::AssetError;
use crate::store::{self, AssetStore};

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
    let bytes = store::read_file(path)?;
    store_texture_bytes(&bytes, &path.display().to_string(), store)
}

/// Stores one encoded image as a texture. A JPEG is checked to decode and
/// stored byte for byte, so its hash is the source file's own sha256:
/// re-encoding a lossy JPEG losslessly only made it ~2.5× bigger. Any
/// other format is decoded, converted to 8-bit RGBA and stored as a PNG,
/// which normalizes palette, grey and 16-bit sources into one shape.
/// Either way the pixels [`decode_texture`] gives back are the same as
/// decoding the source.
pub(crate) fn store_texture_bytes(
    bytes: &[u8],
    label: &str,
    store: &AssetStore,
) -> Result<String, AssetError> {
    let decode_error = |source| AssetError::ImageDecodeFailed {
        path: label.to_string(),
        source,
    };
    if TextureFormat::sniff(bytes) == Some(TextureFormat::Jpeg) {
        // Fail at import, not at the first render.
        image::load_from_memory_with_format(bytes, image::ImageFormat::Jpeg)
            .map_err(decode_error)?;
        return store.put(bytes);
    }
    let decoded = image::load_from_memory(bytes).map_err(decode_error)?;
    let mut png_bytes = Vec::new();
    decoded
        .to_rgba8()
        .write_to(
            &mut std::io::Cursor::new(&mut png_bytes),
            image::ImageFormat::Png,
        )
        .map_err(decode_error)?;
    store.put(&png_bytes)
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
