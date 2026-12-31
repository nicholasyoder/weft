//! How textures are averaged down: the renderer's mip chains (ADR-0026),
//! the import's size cap (ADR-0103) and the chains it compresses
//! (ADR-0106) share one rule for what a mean texel is, so a texture capped at half its size is the mip the renderer
//! would have made of it, byte for byte. Integer-only for color and linear
//! data and exact IEEE (`+`, `*`, `sqrt`) for normals, so nothing depends
//! on a platform's libm.

use std::sync::OnceLock;

use image::RgbaImage;

/// How an 8-bit RGBA texture's channels should be averaged. Alpha is
/// always linear coverage, whatever the kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextureKind {
    /// RGB is sRGB-encoded color (uploaded as `Rgba8UnormSrgb`).
    SrgbColor,
    /// RGB is raw linear data (uploaded as `Rgba8Unorm`).
    Linear,
    /// RGB is a tangent-space normal packed as `n * 0.5 + 0.5`.
    Normal,
}

impl TextureKind {
    /// What a scene's author calls it: `"color"`, `"data"` or `"normal"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SrgbColor => "color",
            Self::Linear => "data",
            Self::Normal => "normal",
        }
    }
}

/// sRGB ⇄ linear conversion in 16-bit fixed point, so averaging and
/// re-encoding is integer-only.
pub struct SrgbLut {
    /// `decode[b]`: byte `b`'s linear value, scaled to `0..=65535`.
    pub decode: [u16; 256],
    /// `thresholds[k]`: the linear value (same scale) at the sRGB-space
    /// midpoint between bytes `k` and `k + 1`. Encoding is a search over
    /// these, which is exactly `round(srgb_encode(linear) * 255)`.
    thresholds: [u16; 255],
}

impl SrgbLut {
    /// The byte nearest `linear`, both sRGB-encoded.
    pub fn encode(&self, linear: u16) -> u8 {
        self.thresholds.partition_point(|&t| t <= linear) as u8
    }
}

/// The table, computed once.
pub fn srgb_lut() -> &'static SrgbLut {
    static LUT: OnceLock<SrgbLut> = OnceLock::new();
    LUT.get_or_init(|| {
        // Computed once in f64 and rounded to 16 bits: a last-place libm
        // difference can't move a value across a rounding boundary in
        // practice, and the renderer's round-trip test would catch it if it did.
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

/// The size a `width`×`height` texture is stored at under a cap of
/// `max_side` texels (at least 1) on its longest side: itself when it
/// fits, otherwise the longest side exactly the cap and the other in
/// proportion, to the nearest texel and at least 1.
pub fn capped_size(width: u32, height: u32, max_side: u32) -> (u32, u32) {
    let longest = width.max(height);
    if longest <= max_side {
        return (width, height);
    }
    let scale = |side: u32| {
        let (side, cap, longest) = (u64::from(side), u64::from(max_side), u64::from(longest));
        ((2 * side * cap + longest) / (2 * longest)).max(1) as u32
    };
    (scale(width), scale(height))
}

/// `source` averaged down to `width`×`height`, neither larger than its
/// own: each texel is the mean, as `kind` defines it, of the source area
/// it covers, a source texel partly inside counting by its share. Exactly
/// half on both axes is the renderer's next mip.
pub fn downsample(source: &RgbaImage, width: u32, height: u32, kind: TextureKind) -> RgbaImage {
    let columns = coverage(source.width(), width);
    let rows = coverage(source.height(), height);
    RgbaImage::from_fn(width, height, |x, y| {
        let taps = rows[y as usize].iter().flat_map(|&(sy, wy)| {
            columns[x as usize]
                .iter()
                .map(move |&(sx, wx)| (source.get_pixel(sx, sy).0, wx * wy))
        });
        // The weights are whole numbers, so every sum but a normal's is
        // exact.
        let area = u64::from(source.width()) * u64::from(source.height());
        let mean = |sum: u64| (2 * sum + area) / (2 * area);
        match kind {
            TextureKind::Linear => {
                let mut sum = [0u64; 4];
                for (t, w) in taps {
                    for (s, &c) in sum.iter_mut().zip(&t) {
                        *s += w * u64::from(c);
                    }
                }
                image::Rgba(sum.map(|s| mean(s) as u8))
            }
            TextureKind::SrgbColor => {
                let lut = srgb_lut();
                let (mut sum, mut alpha) = ([0u64; 3], 0);
                for (t, w) in taps {
                    for (s, &c) in sum.iter_mut().zip(&t) {
                        *s += w * u64::from(lut.decode[c as usize]);
                    }
                    alpha += w * u64::from(t[3]);
                }
                let [r, g, b] = sum.map(|s| lut.encode(mean(s) as u16));
                image::Rgba([r, g, b, mean(alpha) as u8])
            }
            TextureKind::Normal => {
                let (mut sum, mut alpha) = ([0.0f32; 3], 0);
                for (t, w) in taps {
                    // A whole texel weighs 1, as in the renderer's mips.
                    let share = w as f32 / (u64::from(width) * u64::from(height)) as f32;
                    for (s, &c) in sum.iter_mut().zip(&t) {
                        *s += (f32::from(c) / 255.0 * 2.0 - 1.0) * share;
                    }
                    alpha += w * u64::from(t[3]);
                }
                let [x, y, z] = pack_normal(sum);
                image::Rgba([x, y, z, mean(alpha) as u8])
            }
        }
    })
}

/// The full chain length for a `width`×`height` texture, down to 1×1.
pub fn mip_level_count(width: u32, height: u32) -> u32 {
    32 - width.max(height).max(1).leading_zeros()
}

/// The size of mip `level` of a `width`×`height` texture (each axis halves,
/// rounding down, and never drops below 1 — the same rule as wgpu/Vulkan).
pub fn level_size(width: u32, height: u32, level: u32) -> (u32, u32) {
    ((width >> level).max(1), (height >> level).max(1))
}

/// The four source texel coordinates that box-filter into destination
/// texel `(x, y)`. On an odd-sized axis the last source row/column is
/// dropped; on a 1-texel axis both taps are the same texel.
pub fn taps(x: u32, y: u32, src_w: u32, src_h: u32) -> [(u32, u32); 4] {
    let (x0, y0) = ((2 * x).min(src_w - 1), (2 * y).min(src_h - 1));
    let (x1, y1) = ((2 * x + 1).min(src_w - 1), (2 * y + 1).min(src_h - 1));
    [(x0, y0), (x1, y0), (x0, y1), (x1, y1)]
}

/// The complete mip chain for `base`, level 0 (a copy of `base`) first.
pub fn rgba8_chain(base: &RgbaImage, kind: TextureKind) -> Vec<RgbaImage> {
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
            let [x, y, z] = pack_normal(sum);
            [x, y, z, alpha]
        }
    }
}

fn average_u8(values: [u8; 4]) -> u8 {
    let sum: u32 = values.iter().map(|&v| u32::from(v)).sum();
    ((sum + 2) / 4) as u8
}

/// For each of `to` texels along an axis, the source texels (of `from`)
/// it covers with how much of each, in units of `1 / to` of a texel, so
/// that each destination texel's shares add up to `from`.
fn coverage(from: u32, to: u32) -> Vec<Vec<(u32, u64)>> {
    let (from, to) = (u64::from(from), u64::from(to));
    (0..to)
        .map(|i| {
            let (start, end) = (i * from, (i + 1) * from);
            (start / to..end.div_ceil(to))
                .map(|s| {
                    let share = end.min((s + 1) * to) - start.max(s * to);
                    (s as u32, share)
                })
                .collect()
        })
        .collect()
}

/// A sum of normals, renormalized and packed as `n * 0.5 + 0.5`. Opposing
/// normals can cancel out entirely; the flat normal is the only
/// meaningful answer then.
pub fn pack_normal(sum: [f32; 3]) -> [u8; 3] {
    let len = (sum[0] * sum[0] + sum[1] * sum[1] + sum[2] * sum[2]).sqrt();
    let n = if len > 1e-6 {
        sum.map(|s| s / len)
    } else {
        [0.0, 0.0, 1.0]
    };
    n.map(|c| ((c * 0.5 + 0.5) * 255.0 + 0.5).floor().clamp(0.0, 255.0) as u8)
}

/// Rescales each level's alpha (after the first) so that the same share of
/// its texels passes `cutoff` as in level 0: Castaño's coverage-preserving
/// mipmaps (*Computing Alpha Mipmaps*, 2010). A level's alpha is scaled by
/// `k / 256` and clamped, with the integer `k` that brings its coverage
/// closest to level 0's, found by bisection over a 256-bin histogram, so
/// the result is integer-only and exact. Colors are untouched. A texel
/// passes when `alpha / 255 >= cutoff`, the shader's test. Of equally close
/// scales the one nearest 1 wins, and a level keeps some coverage (and
/// some holes) whenever level 0 does and any scale allows it, so a thin
/// feature thickens a little at a distance rather than vanishing. Nothing changes
/// when every texel passes at any scale (`cutoff` 0) or none does in
/// level 0.
pub fn preserve_alpha_coverage(chain: &mut [RgbaImage], cutoff: f32) {
    // The smallest byte that passes. A cutoff above 1 can't be met by any
    // byte, which `extract_scene` rules out anyway.
    let threshold = (cutoff.clamp(0.0, 1.0) * 255.0).ceil() as u32;
    let Some((base, levels)) = chain.split_first_mut() else {
        return;
    };
    if threshold == 0 {
        return;
    }
    let base_total = u64::from(base.width()) * u64::from(base.height());
    let base_covered = base
        .pixels()
        .filter(|p| u32::from(p.0[3]) >= threshold)
        .count() as u64;
    if base_covered == 0 {
        return;
    }
    let scaled = |a: u32, k: u32| ((a * k + 128) >> 8).min(255);
    // Up to 255×, enough to lift alpha 1 to 255.
    const MAX_K: u32 = 255 * 256;
    for level in levels {
        let mut histogram = [0u64; 256];
        for p in level.pixels() {
            histogram[p.0[3] as usize] += 1;
        }
        let total = u64::from(level.width()) * u64::from(level.height());
        let covered = |k: u32| -> u64 {
            (0..256u32)
                .filter(|&a| scaled(a, k) >= threshold)
                .map(|a| histogram[a as usize])
                .sum()
        };
        // How far `covered(k)` is from level 0's share, cross-multiplied so
        // it stays an integer.
        let error = |k: u32| (covered(k) * base_total).abs_diff(base_covered * total);
        // Coverage only grows with `k`. The best coverage is one of the two
        // straddling level 0's share; every `k` giving it is equally good,
        // so take the one nearest 256 (no change), which keeps alpha as
        // close to the plain average as the cutoff allows.
        let first_reaching = |target: u64| -> u32 {
            // The smallest `k` with `covered(k) >= target`, or one past the
            // largest scale if none reaches it.
            let (mut lo, mut hi) = (0u32, MAX_K + 1);
            while lo < hi {
                let mid = (lo + hi) / 2;
                if covered(mid) >= target {
                    hi = mid;
                } else {
                    lo = mid + 1;
                }
            }
            lo
        };
        // `covered(k) >= share` with `share = base_covered * total /
        // base_total`, rounded up so it stays an integer.
        let share = (base_covered * total).div_ceil(base_total);
        let above = first_reaching(share).min(MAX_K);
        let (below_best, above_best) = (
            if above > 0 { covered(above - 1) } else { 0 },
            covered(above),
        );
        let mut best = if above > 0 && error(above - 1) < error(above) {
            below_best
        } else {
            above_best
        };
        // Closest isn't always best: a thin feature whose texels all share
        // one alpha can only be all in or all out, and dropping it is what
        // coverage preservation is for. So a level keeps some coverage,
        // and some holes, whenever level 0 has them and a partial
        // coverage is reachable.
        if best == 0 && above_best < total {
            best = above_best;
        } else if best == total && base_covered < base_total && below_best > 0 {
            best = below_best;
        }
        let (from, to) = (first_reaching(best), first_reaching(best + 1) - 1);
        let k = 256.clamp(from, to);
        if k == 256 {
            continue;
        }
        for p in level.pixels_mut() {
            p.0[3] = scaled(u32::from(p.0[3]), k) as u8;
        }
    }
}
