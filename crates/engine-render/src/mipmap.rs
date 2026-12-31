//! CPU mip-chain generation for uploaded textures (see ADR-0026).
//!
//! The 8-bit chains are `engine_assets::texture_filter`'s, which an import
//! compressing a texture makes too (ADR-0106); the environment's is here.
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
//!
//! A cutout's base color can also keep its alpha coverage down the chain
//! ([`preserve_alpha_coverage`], ADR-0048): averaging alpha erodes thin
//! opaque features (a wire, a grille's bars) until they fall under the
//! cutoff and vanish at a distance.

use engine_assets::texture_filter::level_size;
pub(crate) use engine_assets::texture_filter::{
    mip_level_count, preserve_alpha_coverage, rgba8_chain, taps, TextureKind,
};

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
    use engine_assets::texture_filter::srgb_lut;
    use image::RgbaImage;

    #[test]
    fn level_count_reaches_one_by_one() {
        assert_eq!(mip_level_count(1, 1), 1);
        assert_eq!(mip_level_count(2, 2), 2);
        assert_eq!(mip_level_count(256, 256), 9);
        assert_eq!(mip_level_count(256, 1), 9);
        assert_eq!(mip_level_count(300, 17), 9);
        assert_eq!(mip_level_count(8192, 4096), 14);
    }

    /// A texture import caps at half its size (ADR-0103) is the mip this
    /// makes of the whole one.
    #[test]
    fn a_texture_capped_at_half_is_the_next_mip() {
        let mut seed = 7u32;
        let noise = RgbaImage::from_fn(64, 32, |_, _| {
            image::Rgba(std::array::from_fn(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            }))
        });
        for kind in [
            TextureKind::SrgbColor,
            TextureKind::Linear,
            TextureKind::Normal,
        ] {
            let mut chain = rgba8_chain(&noise, kind);
            let capped = engine_assets::texture_filter::downsample(&noise, 32, 16, kind);
            assert!(capped == chain[1], "{kind:?}");
            // And so is a cutout's, its coverage kept (ADR-0048).
            let mut pair = [noise.clone(), capped];
            preserve_alpha_coverage(&mut pair, 0.8);
            preserve_alpha_coverage(&mut chain, 0.8);
            assert!(pair[1] == chain[1], "{kind:?} cutout");
        }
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

    /// Share of a level's texels whose alpha passes `cutoff`.
    fn coverage(level: &RgbaImage, cutoff: f32) -> f64 {
        let passing = level
            .pixels()
            .filter(|p| f64::from(p.0[3]) / 255.0 >= f64::from(cutoff))
            .count();
        passing as f64 / f64::from(level.width() * level.height())
    }

    /// A soft-edged pattern repeating every `period` texels in both axes:
    /// alpha ramps from 0 at distance `inner` from each cell's centre to
    /// 255 at `outer` (`hole`), or the reverse (a dot).
    fn soft_pattern(period: u32, inner: f32, outer: f32, hole: bool) -> RgbaImage {
        RgbaImage::from_fn(128, 128, |x, y| {
            let c = period as f32 / 2.0;
            let (dx, dy) = ((x % period) as f32 + 0.5 - c, (y % period) as f32 + 0.5 - c);
            let t = (((dx * dx + dy * dy).sqrt() - inner) / (outer - inner)).clamp(0.0, 1.0);
            let a = if hole { t } else { 1.0 - t };
            image::Rgba([90, 120, 150, (a * 255.0).round() as u8])
        })
    }

    /// Thin features (soft dots ~5 texels across, 5% coverage) average
    /// down below the cutoff and vanish by level 3. Preserved, they keep
    /// level 0's coverage while the levels resolve them, and still show at
    /// level 3, a little thicker.
    #[test]
    fn thin_cutout_features_keep_their_coverage_down_the_chain() {
        let base = soft_pattern(32, 2.0, 6.0, false);
        let plain = rgba8_chain(&base, TextureKind::SrgbColor);
        let c0 = coverage(&plain[0], 0.5);
        assert!((0.03..0.08).contains(&c0), "{c0}");
        assert_eq!(coverage(&plain[3], 0.5), 0.0, "the plain chain erodes");
        let mut preserved = plain.clone();
        preserve_alpha_coverage(&mut preserved, 0.5);
        assert_eq!(preserved[0], plain[0]);
        for (i, level) in preserved.iter().enumerate().take(3) {
            let c = coverage(level, 0.5);
            assert!((c - c0).abs() < 0.02, "level {i}: {c} vs {c0}");
        }
        assert!(coverage(&preserved[3], 0.5) > 0.0);
        // Colors never change.
        for (a, b) in preserved.iter().zip(&plain) {
            for (pa, pb) in a.pixels().zip(b.pixels()) {
                assert_eq!(pa.0[..3], pb.0[..3]);
            }
        }
    }

    /// The opposite case: small holes in an opaque sheet (a grille) fill in
    /// as alpha averages up past the cutoff, gone entirely by level 3.
    /// Preserved, they stay open.
    #[test]
    fn small_holes_stay_open_down_the_chain() {
        let base = soft_pattern(32, 3.0, 7.0, true);
        let plain = rgba8_chain(&base, TextureKind::SrgbColor);
        let c0 = coverage(&plain[0], 0.5);
        assert_eq!(coverage(&plain[3], 0.5), 1.0, "the plain chain fills in");
        let mut preserved = plain.clone();
        preserve_alpha_coverage(&mut preserved, 0.5);
        for (i, level) in preserved.iter().enumerate().take(4) {
            let c = coverage(level, 0.5);
            assert!(c < 1.0 && (c - c0).abs() < 0.2, "level {i}: {c} vs {c0}");
        }
    }

    #[test]
    fn coverage_preservation_leaves_trivial_cases_alone() {
        let base = RgbaImage::from_fn(16, 16, |x, y| {
            image::Rgba([1, 2, 3, ((x * 16 + y) % 256) as u8])
        });
        let plain = rgba8_chain(&base, TextureKind::Linear);
        // A cutoff of 0 passes everything at any scale.
        let mut chain = plain.clone();
        preserve_alpha_coverage(&mut chain, 0.0);
        assert_eq!(chain, plain);
        // Nothing passes in level 0: nothing to preserve.
        let clear = RgbaImage::from_pixel(16, 16, image::Rgba([1, 2, 3, 10]));
        let plain = rgba8_chain(&clear, TextureKind::Linear);
        let mut chain = plain.clone();
        preserve_alpha_coverage(&mut chain, 0.5);
        assert_eq!(chain, plain);
        // Fully opaque stays fully opaque.
        let solid = RgbaImage::from_pixel(16, 16, image::Rgba([1, 2, 3, 255]));
        let plain = rgba8_chain(&solid, TextureKind::Linear);
        let mut chain = plain.clone();
        preserve_alpha_coverage(&mut chain, 0.5);
        assert_eq!(chain, plain);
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
