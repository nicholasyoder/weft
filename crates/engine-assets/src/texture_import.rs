//! Material textures in the store (ADR-0066). A JPEG source is stored as
//! its own bytes; anything else is decoded and stored re-encoded as an
//! 8-bit RGBA PNG. A texture blob is therefore always a PNG, a JPEG
//! or, imported compressed, BC7 blocks (ADR-0106), told apart by its first
//! bytes, and [`decode_texture`] turns any of them back into pixels. An import can cap a texture's
//! longest side (ADR-0103): one over it is averaged down and stored as a
//! PNG, whatever its source.

use std::path::Path;

use crate::compressed_texture::CompressedTexture;
use crate::error::AssetError;
use crate::store::{self, AssetStore};
use crate::texture_filter::{self, TextureKind};

/// The encodings a texture blob can be in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextureFormat {
    Png,
    Jpeg,
    /// A [`CompressedTexture`] (ADR-0106).
    Bc7,
}

impl TextureFormat {
    /// Sniffs `bytes`' signature: PNG's 8-byte magic, or JPEG's SOI marker
    /// followed by the start of a marker, or `wefttex1`. `None` for
    /// anything else.
    pub fn sniff(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Self::Png)
        } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            Some(Self::Jpeg)
        } else if CompressedTexture::is_stored(bytes) {
            Some(Self::Bc7)
        } else {
            None
        }
    }
}

/// Imports an image file (any format the `image` crate decodes) as a
/// texture, returning its hash. See [`store_texture_bytes`].
pub fn import_texture(path: &Path, store: &AssetStore) -> Result<String, AssetError> {
    Ok(import_texture_with(path, store, TextureImportOptions::default())?.hash)
}

/// Options for [`import_texture_with`].
#[derive(Debug, Clone, Copy, Default)]
pub struct TextureImportOptions {
    /// The most texels its longest side may have (ADR-0103); one over it
    /// is averaged down.
    pub max_size: Option<u32>,
    /// Store it BC7-compressed, mips and all (ADR-0106).
    pub compress: bool,
    /// What it holds, which decides how it's averaged down, for its cap
    /// and its mips, and which slots it can be used in once compressed: a
    /// loose image doesn't say. Color when `None`.
    pub kind: Option<TextureKind>,
}

/// [`import_texture`] with a size cap or compression. An image that fits
/// the one and isn't asked the other stores what [`import_texture`] does.
pub fn import_texture_with(
    path: &Path,
    store: &AssetStore,
    options: TextureImportOptions,
) -> Result<StoredTexture, AssetError> {
    let bytes = store::read_file(path)?;
    let storing = TextureStoring {
        kind: options.kind.unwrap_or(TextureKind::SrgbColor),
        cutoff: None,
        max_side: options.max_size,
        compress: options.compress,
    };
    store_texture_bytes(&bytes, &path.display().to_string(), store, storing)
}

/// A texture as an import stored it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredTexture {
    pub hash: String,
    /// Set when it was made smaller, for its cap or to be whole blocks.
    pub resized: Option<ResizedTexture>,
    /// Set when it was stored BC7-compressed (ADR-0106): its size and what
    /// it was compressed as.
    pub compressed: Option<([u32; 2], TextureKind)>,
}

/// A texture an import made smaller (ADR-0103).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResizedTexture {
    /// The stored texture's hash.
    pub hash: String,
    /// Its source's width and height.
    pub from: [u32; 2],
    /// The stored one's.
    pub to: [u32; 2],
}

/// How an import stores one texture, and what that needs to know of its
/// use.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TextureStoring {
    pub kind: TextureKind,
    /// A cutout's `alphaCutoff`: its alpha keeps its coverage at that, as
    /// the renderer's mips do (ADR-0048).
    pub cutoff: Option<f32>,
    /// The most texels its longest side may have (ADR-0103).
    pub max_side: Option<u32>,
    /// BC7 (ADR-0106).
    pub compress: bool,
}

impl TextureStoring {
    /// Whether what the texture is used as decides what's stored.
    pub fn depends_on_use(&self) -> bool {
        self.max_side.is_some() || self.compress
    }
}

/// Stores one encoded image as a texture. A JPEG is checked to decode and
/// stored byte for byte, so its hash is the source file's own sha256:
/// re-encoding a lossy JPEG losslessly only made it ~2.5× bigger. Any
/// other format is decoded, converted to 8-bit RGBA and stored as a PNG,
/// which normalizes palette, grey and 16-bit sources into one shape.
/// Either way the pixels [`decode_texture`] gives back are the same as
/// decoding the source, unless it's over its cap: then the pixels averaged
/// down to it are stored as a PNG, a JPEG's too.
///
/// Compressed, it's a [`CompressedTexture`] instead, each side first
/// averaged down to a multiple of 4 if it isn't one. One with a side under
/// 4 texels has no whole block, and is stored as if not asked.
pub(crate) fn store_texture_bytes(
    bytes: &[u8],
    label: &str,
    store: &AssetStore,
    storing: TextureStoring,
) -> Result<StoredTexture, AssetError> {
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
    let capped = match storing.max_side {
        Some(max_side) => texture_filter::capped_size(from[0], from[1], max_side),
        None => (from[0], from[1]),
    };
    let whole_blocks = storing
        .compress
        .then(|| CompressedTexture::size_for(capped.0, capped.1))
        .flatten();
    let to = whole_blocks.unwrap_or(capped);
    let resize = to != (from[0], from[1]);
    if jpeg && !resize && whole_blocks.is_none() {
        return Ok(StoredTexture {
            hash: store.put(bytes)?,
            resized: None,
            compressed: None,
        });
    }
    let mut pixels = decoded.into_rgba8();
    if resize {
        let smaller = texture_filter::downsample(&pixels, to.0, to.1, storing.kind);
        let mut pair = [pixels, smaller];
        if let Some(cutoff) = storing.cutoff {
            texture_filter::preserve_alpha_coverage(&mut pair, cutoff);
        }
        [_, pixels] = pair;
    }
    let to = [to.0, to.1];
    let blob = if whole_blocks.is_some() {
        CompressedTexture::compress(&pixels, storing.kind, storing.cutoff).to_bytes()?
    } else {
        let mut png_bytes = Vec::new();
        pixels
            .write_to(
                &mut std::io::Cursor::new(&mut png_bytes),
                image::ImageFormat::Png,
            )
            .map_err(decode_error)?;
        png_bytes
    };
    let hash = store.put(&blob)?;
    Ok(StoredTexture {
        resized: resize.then(|| ResizedTexture {
            hash: hash.clone(),
            from,
            to,
        }),
        compressed: whole_blocks.map(|_| (to, storing.kind)),
        hash,
    })
}

/// Decodes a texture blob, a PNG, a JPEG or BC7 blocks by its signature,
/// to 8-bit RGBA (its largest level). `label` names it in errors (the renderer passes its hash). A blob
/// in no such format, such as a mesh's hash given as a texture, fails with
/// `ASSET_IMAGE_ERROR`.
pub fn decode_texture(bytes: &[u8], label: &str) -> Result<image::RgbaImage, AssetError> {
    let format = TextureFormat::sniff(bytes).ok_or_else(|| AssetError::TextureFormatUnknown {
        path: label.to_string(),
    })?;
    let image_format = match format {
        TextureFormat::Png => image::ImageFormat::Png,
        TextureFormat::Jpeg => image::ImageFormat::Jpeg,
        TextureFormat::Bc7 => {
            let texture = CompressedTexture::from_bytes(bytes).expect("sniffed as BC7")?;
            return Ok(texture.decode());
        }
    };
    let decoded = image::load_from_memory_with_format(bytes, image_format).map_err(|source| {
        AssetError::ImageDecodeFailed {
            path: label.to_string(),
            source,
        }
    })?;
    Ok(decoded.into_rgba8())
}
