//! HDR environment maps: equirectangular `.hdr`/`.exr` images stored as
//! linear RGB in GPU-ready `RGB9E5` (shared-exponent) texels.
//!
//! Loose LDR textures go through `texture_import`, which stores them as
//! 8-bit PNG or JPEG (ADR-0066). Neither can hold radiance above 1.0, so
//! environment maps get their own blob format (see ADR-0025):
//!
//! ```text
//! b"WEFTENV1" | width: u32 LE | height: u32 LE | width*height x u32 LE texels
//! ```
//!
//! Each texel is packed exactly as `wgpu::TextureFormat::Rgb9e5Ufloat`
//! expects (`EXT_texture_shared_exponent`), so the renderer uploads the
//! payload with no conversion. Encoding is integer/bit arithmetic only, so
//! the same source file always produces the same bytes (and hash).

use std::path::Path;

use crate::error::AssetError;
use crate::store::{self, AssetStore};

const MAGIC: &[u8; 8] = b"WEFTENV1";
const HEADER_LEN: usize = MAGIC.len() + 8;

/// Largest width or height accepted, matching wgpu's default
/// `max_texture_dimension_2d`. An 8K equirect (8192x4096) fits; anything
/// bigger would fail at upload, so it's rejected at import instead.
pub const MAX_DIMENSION: u32 = 8192;

/// A decoded environment map: `width * height` packed `RGB9E5` texels, row
/// by row from the top (`+Y`) of the equirect image.
#[derive(Debug, Clone, PartialEq)]
pub struct EnvironmentMap {
    pub width: u32,
    pub height: u32,
    pub texels: Vec<u32>,
}

/// Decodes an `.hdr` or `.exr` file and stores it as an environment map,
/// returning its content hash.
pub fn import_environment_map(path: &Path, store: &AssetStore) -> Result<String, AssetError> {
    let bytes = store::read_file(path)?;
    let label = path.display().to_string();
    let decoded =
        image::load_from_memory(&bytes).map_err(|source| AssetError::ImageDecodeFailed {
            path: label.clone(),
            source,
        })?;
    let rgb = decoded.to_rgb32f();
    let (width, height) = rgb.dimensions();
    if width > MAX_DIMENSION || height > MAX_DIMENSION {
        return Err(AssetError::EnvironmentMapTooLarge {
            path: label,
            width,
            height,
        });
    }
    let map = EnvironmentMap {
        width,
        height,
        texels: rgb.pixels().map(|p| encode_rgb9e5(p.0)).collect(),
    };
    store.put(&encode(&map))
}

pub fn encode(map: &EnvironmentMap) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + map.texels.len() * 4);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&map.width.to_le_bytes());
    out.extend_from_slice(&map.height.to_le_bytes());
    for texel in &map.texels {
        out.extend_from_slice(&texel.to_le_bytes());
    }
    out
}

/// Parses a stored environment-map blob. Anything else (a PNG texture's
/// hash, a mesh's) is `ASSET_ENVIRONMENT_MAP_ERROR`, not a garbled sky.
pub fn decode(bytes: &[u8]) -> Result<EnvironmentMap, AssetError> {
    let bad = |reason: &str| AssetError::EnvironmentMapDecodeFailed(reason.to_string());
    if bytes.len() < HEADER_LEN || &bytes[..MAGIC.len()] != MAGIC {
        return Err(bad(
            "not an environment map (missing WEFTENV1 header) — import an .hdr or .exr file \
             with `engine import`",
        ));
    }
    let width = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
    let height = u32::from_le_bytes(bytes[12..16].try_into().unwrap());
    let payload = &bytes[HEADER_LEN..];
    let expected = (width as usize) * (height as usize) * 4;
    if width == 0 || height == 0 || payload.len() != expected {
        return Err(bad(&format!(
            "{width}x{height} header doesn't match a {}-byte payload",
            payload.len()
        )));
    }
    Ok(EnvironmentMap {
        width,
        height,
        texels: payload
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_le_bytes(*c))
            .collect(),
    })
}

const MANTISSA_BITS: i32 = 9;
const EXP_BIAS: i32 = 15;
const MAX_BIASED_EXP: i32 = 31;
/// `(2^9 - 1) / 2^9 * 2^(31 - 15)`: the largest representable value.
const MAX_VALUE: f32 = 65408.0;

/// `2^k` as an exact `f64`, for `k` well inside the normal range.
fn pow2(k: i32) -> f64 {
    f64::from_bits(((k + 1023) as u64) << 52)
}

/// Packs linear RGB into `RGB9E5` per `EXT_texture_shared_exponent`.
/// Negative and NaN channels become 0; values above 65408 clamp. The
/// exponent comes from the float's bits rather than `log2`, so encoding
/// never depends on a platform's libm.
pub fn encode_rgb9e5(rgb: [f32; 3]) -> u32 {
    let clamp = |c: f32| {
        if c.is_nan() {
            0.0
        } else {
            c.clamp(0.0, MAX_VALUE)
        }
    };
    let [r, g, b] = rgb.map(clamp);
    let max = r.max(g).max(b);
    // floor(log2(max)) for a normal f32; anything subnormal or zero is far
    // below the smallest shared exponent (2^-16) and clamps to it anyway.
    let floor_log2 = if max >= f32::MIN_POSITIVE {
        ((max.to_bits() >> 23) & 0xff) as i32 - 127
    } else {
        i32::MIN / 2
    };
    let mut exp = floor_log2.max(-EXP_BIAS - 1) + 1 + EXP_BIAS;
    let quantize = |c: f32, exp: i32| {
        (f64::from(c) / pow2(exp - EXP_BIAS - MANTISSA_BITS) + 0.5).floor() as u32
    };
    if quantize(max, exp) == 1 << MANTISSA_BITS {
        exp += 1;
    }
    debug_assert!((0..=MAX_BIASED_EXP).contains(&exp));
    let (rm, gm, bm) = (quantize(r, exp), quantize(g, exp), quantize(b, exp));
    rm | (gm << 9) | (bm << 18) | ((exp as u32) << 27)
}

/// Unpacks an `RGB9E5` texel back to linear RGB.
pub fn decode_rgb9e5(texel: u32) -> [f32; 3] {
    let exp = (texel >> 27) as i32;
    let scale = pow2(exp - EXP_BIAS - MANTISSA_BITS);
    [0, 9, 18].map(|shift| (f64::from((texel >> shift) & 0x1ff) * scale) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb9e5_round_trips_exactly_representable_values() {
        for rgb in [
            [0.0, 0.0, 0.0],
            [1.0, 0.5, 0.25],
            [2.0, 1.0, 0.0],
            [256.0, 128.0, 64.0],
            [MAX_VALUE, 0.0, 0.0],
        ] {
            assert_eq!(decode_rgb9e5(encode_rgb9e5(rgb)), rgb, "{rgb:?}");
        }
    }

    #[test]
    fn rgb9e5_keeps_values_above_one_within_mantissa_precision() {
        let rgb = [37.3, 4.2, 0.9];
        let back = decode_rgb9e5(encode_rgb9e5(rgb));
        // 9 mantissa bits of the largest channel: step is max/256 at worst.
        let step = 64.0 / 512.0;
        for (a, b) in rgb.iter().zip(back) {
            assert!((a - b).abs() <= step, "{rgb:?} -> {back:?}");
        }
    }

    #[test]
    fn rgb9e5_clamps_negative_nan_and_overflow() {
        assert_eq!(
            decode_rgb9e5(encode_rgb9e5([-1.0, f32::NAN, 0.0])),
            [0.0; 3]
        );
        assert_eq!(
            decode_rgb9e5(encode_rgb9e5([1.0e9, f32::INFINITY, 0.0])),
            [MAX_VALUE, MAX_VALUE, 0.0]
        );
    }

    #[test]
    fn rgb9e5_rounding_up_to_the_next_exponent_stays_correct() {
        // Just under 2.0 rounds its mantissa up to 512, which must bump
        // the shared exponent rather than overflow 9 bits.
        let back = decode_rgb9e5(encode_rgb9e5([1.9999, 0.0, 0.0]));
        assert_eq!(back, [2.0, 0.0, 0.0]);
    }

    #[test]
    fn blob_round_trips_and_rejects_foreign_bytes() {
        let map = EnvironmentMap {
            width: 2,
            height: 1,
            texels: vec![encode_rgb9e5([1.0, 2.0, 3.0]), encode_rgb9e5([0.5; 3])],
        };
        assert_eq!(decode(&encode(&map)).unwrap(), map);

        let png_magic = b"\x89PNG\r\n\x1a\n0000000000000000";
        assert!(matches!(
            decode(png_magic),
            Err(AssetError::EnvironmentMapDecodeFailed(_))
        ));
        let mut truncated = encode(&map);
        truncated.pop();
        assert!(matches!(
            decode(&truncated),
            Err(AssetError::EnvironmentMapDecodeFailed(_))
        ));
    }
}
