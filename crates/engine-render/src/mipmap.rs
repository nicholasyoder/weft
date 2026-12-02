//! CPU mip-chain generation for uploaded textures (see ADR-0026).
//!
//! Every level is a 2×2 box filter of the one above, run on the CPU at
//! upload time. The arithmetic is integer-only for 8-bit textures and
//! exact-IEEE (`+`, `*`, `sqrt`) for normals and RGB9E5, so a chain never
//! depends on a GPU driver or a platform's libm.
//!
//! What "average" means depends on what the texels hold, which is
//! [`TextureKind`]'s job:
//! - sRGB color is averaged in linear light. Averaging the encoded bytes
//!   would darken every minified texture.
//! - Linear data (metallic/roughness) is averaged as stored.
//! - Tangent-space normals are averaged as vectors and renormalized.

use std::sync::OnceLock;

use image::RgbaImage;

/// How an 8-bit RGBA texture's channels should be averaged. Alpha is
/// always linear coverage, whatever the kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextureKind {
    /// RGB is sRGB-encoded color (uploaded as `Rgba8UnormSrgb`).
    SrgbColor,
    /// RGB is raw linear data (uploaded as `Rgba8Unorm`).
    Linear,
    /// RGB is a tangent-space normal packed as `n * 0.5 + 0.5`.
    Normal,
}

/// The full chain length for a `width`×`height` texture, down to 1×1.
pub(crate) fn mip_level_count(width: u32, height: u32) -> u32 {
    32 - width.max(height).max(1).leading_zeros()
}

/// The size of mip `level` of a `width`×`height` texture (each axis halves,
/// rounding down, and never drops below 1 — the same rule as wgpu/Vulkan).
fn level_size(width: u32, height: u32, level: u32) -> (u32, u32) {
    ((width >> level).max(1), (height >> level).max(1))
}

/// The four source texel coordinates that box-filter into destination
/// texel `(x, y)`. On an odd-sized axis the last source row/column is
/// dropped; on a 1-texel axis both taps are the same texel.
pub(crate) fn taps(x: u32, y: u32, src_w: u32, src_h: u32) -> [(u32, u32); 4] {
    let (x0, y0) = ((2 * x).min(src_w - 1), (2 * y).min(src_h - 1));
    let (x1, y1) = ((2 * x + 1).min(src_w - 1), (2 * y + 1).min(src_h - 1));
    [(x0, y0), (x1, y0), (x0, y1), (x1, y1)]
}

/// The complete mip chain for `base`, level 0 (a copy of `base`) first.
pub(crate) fn rgba8_chain(base: &RgbaImage, kind: TextureKind) -> Vec<RgbaImage> {
    let (width, height) = base.dimensions();
    let mut chain = vec![base.clone()];
    for level in 1..mip_level_count(width, height) {
        let src = chain.last().expect("chain starts non-empty");
        let (w, h) = level_size(width, height, level);
        let next = RgbaImage::from_fn(w, h, |x, y| {
            let texels =
                taps(x, y, src.width(), src.height()).map(|(sx, sy)| src.get_pixel(sx, sy).0);
            image::Rgba(average_rgba8(&texels, kind))
        });
        chain.push(next);
    }
    chain
}

fn average_rgba8(texels: &[[u8; 4]; 4], kind: TextureKind) -> [u8; 4] {
    let alpha = average_u8(texels.map(|t| t[3]));
    match kind {
        TextureKind::Linear => {
            let c = |i: usize| average_u8(texels.map(|t| t[i]));
            [c(0), c(1), c(2), alpha]
        }
        TextureKind::SrgbColor => {
            let lut = srgb_lut();
            let c = |i: usize| {
                let sum: u32 = texels
                    .iter()
                    .map(|t| u32::from(lut.decode[t[i] as usize]))
                    .sum();
                lut.encode(((sum + 2) / 4) as u16)
            };
            [c(0), c(1), c(2), alpha]
        }
        TextureKind::Normal => {
            let mut sum = [0.0f32; 3];
            for t in texels {
                for (s, &c) in sum.iter_mut().zip(&t[..3]) {
                    *s += f32::from(c) / 255.0 * 2.0 - 1.0;
                }
            }
            let len = (sum[0] * sum[0] + sum[1] * sum[1] + sum[2] * sum[2]).sqrt();
            // Opposing normals can cancel out entirely; the flat normal is
            // the only meaningful answer then.
            let n = if len > 1e-6 {
                sum.map(|s| s / len)
            } else {
                [0.0, 0.0, 1.0]
            };
            let pack = |c: f32| ((c * 0.5 + 0.5) * 255.0 + 0.5).floor().clamp(0.0, 255.0) as u8;
            [pack(n[0]), pack(n[1]), pack(n[2]), alpha]
        }
    }
}

fn average_u8(values: [u8; 4]) -> u8 {
    let sum: u32 = values.iter().map(|&v| u32::from(v)).sum();
    ((sum + 2) / 4) as u8
}

/// sRGB ⇄ linear conversion in 16-bit fixed point, so averaging and
/// re-encoding is integer-only.
struct SrgbLut {
    /// `decode[b]`: byte `b`'s linear value, scaled to `0..=65535`.
    decode: [u16; 256],
    /// `thresholds[k]`: the linear value (same scale) at the sRGB-space
    /// midpoint between bytes `k` and `k + 1`. Encoding is a search over
    /// these, which is exactly `round(srgb_encode(linear) * 255)`.
    thresholds: [u16; 255],
}

impl SrgbLut {
    fn encode(&self, linear: u16) -> u8 {
        self.thresholds.partition_point(|&t| t <= linear) as u8
    }
}

fn srgb_lut() -> &'static SrgbLut {
    static LUT: OnceLock<SrgbLut> = OnceLock::new();
    LUT.get_or_init(|| {
        // Computed once in f64 and rounded to 16 bits: a last-place libm
        // difference can't move a value across a rounding boundary in
        // practice, and the round-trip test below would catch it if it did.
        let to_linear = |s: f64| {
            let l = if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            };
            (l * 65535.0).round() as u16
        };
        SrgbLut {
            decode: std::array::from_fn(|b| to_linear(b as f64 / 255.0)),
            thresholds: std::array::from_fn(|k| to_linear((k as f64 + 0.5) / 255.0)),
        }
    })
}

/// The complete mip chain for an `RGB9E5` environment map, level 0 first.
/// Texels are decoded exactly to `f32`, averaged, and re-encoded.
pub(crate) fn rgb9e5_chain(base: &[u32], width: u32, height: u32) -> Vec<Vec<u32>> {
    use engine_assets::environment_map::{decode_rgb9e5, encode_rgb9e5};
    let mut chain = vec![base.to_vec()];
    let (mut src_w, mut src_h) = (width, height);
    for level in 1..mip_level_count(width, height) {
        let src = chain.last().expect("chain starts non-empty");
        let (w, h) = level_size(width, height, level);
        let mut next = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                let mut sum = [0.0f32; 3];
                for (sx, sy) in taps(x, y, src_w, src_h) {
                    let rgb = decode_rgb9e5(src[(sy * src_w + sx) as usize]);
                    for (s, c) in sum.iter_mut().zip(rgb) {
                        *s += c;
                    }
                }
                next.push(encode_rgb9e5(sum.map(|s| s * 0.25)));
            }
        }
        chain.push(next);
        (src_w, src_h) = (w, h);
    }
    chain
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_count_reaches_one_by_one() {
        assert_eq!(mip_level_count(1, 1), 1);
        assert_eq!(mip_level_count(2, 2), 2);
        assert_eq!(mip_level_count(256, 256), 9);
        assert_eq!(mip_level_count(256, 1), 9);
        assert_eq!(mip_level_count(300, 17), 9);
        assert_eq!(mip_level_count(8192, 4096), 14);
    }

    #[test]
    fn chain_sizes_halve_and_round_down() {
        let base = RgbaImage::new(5, 3);
        let sizes: Vec<_> = rgba8_chain(&base, TextureKind::Linear)
            .iter()
            .map(|level| level.dimensions())
            .collect();
        assert_eq!(sizes, vec![(5, 3), (2, 1), (1, 1)]);
    }

    #[test]
    fn srgb_lut_round_trips_every_byte() {
        let lut = srgb_lut();
        for b in 0..=255u8 {
            assert_eq!(lut.encode(lut.decode[b as usize]), b, "byte {b}");
        }
    }

    /// A black/white checker minifies to linear 50% grey, which is sRGB
    /// byte 188, not the byte average 128. This is the whole point of the
    /// sRGB-aware path.
    #[test]
    fn srgb_checker_averages_in_linear_light() {
        let checker = RgbaImage::from_fn(2, 2, |x, y| {
            let v = if (x + y) % 2 == 0 { 255 } else { 0 };
            image::Rgba([v, v, v, 255])
        });
        let srgb = rgba8_chain(&checker, TextureKind::SrgbColor);
        assert_eq!(srgb[1].get_pixel(0, 0).0, [188, 188, 188, 255]);
        let linear = rgba8_chain(&checker, TextureKind::Linear);
        assert_eq!(linear[1].get_pixel(0, 0).0, [128, 128, 128, 255]);
    }

    #[test]
    fn uniform_textures_stay_uniform_at_every_level() {
        for kind in [
            TextureKind::SrgbColor,
            TextureKind::Linear,
            TextureKind::Normal,
        ] {
            let base = RgbaImage::from_pixel(8, 4, image::Rgba([128, 128, 255, 200]));
            for level in rgba8_chain(&base, kind) {
                assert!(
                    level.pixels().all(|p| p.0 == [128, 128, 255, 200]),
                    "{kind:?}"
                );
            }
        }
    }

    /// Two normals tilted ±45° about Y average to straight up, renormalized
    /// to unit length rather than shortened to cos(45°).
    #[test]
    fn normals_are_renormalized() {
        let tilt = |sign: f32| {
            let c = std::f32::consts::FRAC_1_SQRT_2;
            let pack = |v: f32| ((v * 0.5 + 0.5) * 255.0).round() as u8;
            image::Rgba([pack(sign * c), 128, pack(c), 255])
        };
        let base = RgbaImage::from_fn(2, 1, |x, _| tilt(if x == 0 { 1.0 } else { -1.0 }));
        let chain = rgba8_chain(&base, TextureKind::Normal);
        assert_eq!(chain[1].get_pixel(0, 0).0, [128, 128, 255, 255]);
    }

    #[test]
    fn opposing_normals_fall_back_to_flat() {
        let base = RgbaImage::from_fn(2, 1, |x, _| {
            if x == 0 {
                image::Rgba([255, 128, 128, 255])
            } else {
                image::Rgba([0, 128, 128, 255])
            }
        });
        // (+1, 0, 0) and (-1, 0, 0) don't quite cancel after 8-bit
        // quantization (128 isn't exactly 0.5), but the result must still
        // be a unit vector pointing somewhere sane, not NaN garbage.
        let [r, g, b, a] = rgba8_chain(&base, TextureKind::Normal)[1].get_pixel(0, 0).0;
        assert_eq!(a, 255);
        let unpack = |c: u8| f32::from(c) / 255.0 * 2.0 - 1.0;
        let len = (unpack(r).powi(2) + unpack(g).powi(2) + unpack(b).powi(2)).sqrt();
        assert!((len - 1.0).abs() < 0.02, "length {len}");
    }

    #[test]
    fn rgb9e5_chain_preserves_hdr_energy() {
        use engine_assets::environment_map::{decode_rgb9e5, encode_rgb9e5};
        // A single 1021-radiance sun texel in a 4×2 map of 1.0 sky.
        let mut base = vec![encode_rgb9e5([1.0, 1.0, 1.0]); 8];
        base[0] = encode_rgb9e5([1021.0, 1021.0, 1021.0]);
        let chain = rgb9e5_chain(&base, 4, 2);
        assert_eq!(
            chain.iter().map(Vec::len).collect::<Vec<_>>(),
            vec![8, 2, 1]
        );
        // Level 1, texel 0 averages the sun with three sky texels: well
        // above 1.0 — an 8-bit path would have clipped it.
        assert_eq!(decode_rgb9e5(chain[1][0]), [256.0; 3]);
        assert_eq!(decode_rgb9e5(chain[1][1]), [1.0; 3]);
        assert_eq!(decode_rgb9e5(chain[2][0]), [128.5; 3]);
    }

    #[test]
    fn chains_are_deterministic() {
        let base = RgbaImage::from_fn(37, 19, |x, y| {
            image::Rgba([(x * 7) as u8, (y * 13) as u8, (x * y) as u8, (x + y) as u8])
        });
        for kind in [
            TextureKind::SrgbColor,
            TextureKind::Linear,
            TextureKind::Normal,
        ] {
            assert_eq!(rgba8_chain(&base, kind), rgba8_chain(&base, kind));
        }
    }
}
