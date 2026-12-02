//! Taking an environment map's own sun out of the visible sky (ADR-0042).
//!
//! The sun on screen is a disc drawn at the shadow-casting directional
//! `Light` (`sky_shader.wgsl`), so the photographed one has to go: left in,
//! a day cycle that moves the light, or a crossfade between two maps,
//! shows two suns. [`remove_sun`] runs on the CPU when the sky equirect is
//! uploaded, in plain f32 arithmetic in a fixed order, so its bytes don't
//! depend on the driver. Image-based lighting doesn't use it: the lighting
//! keeps ADR-0031's plain clamp.

use std::f32::consts::PI;

use engine_assets::environment_map::{decode_rgb9e5, encode_rgb9e5, EnvironmentMap};

/// How far from the sun's centre its aureole is scaled down, in degrees:
/// fully out to half of it, then less and less. A photographed sun's glow
/// is several times the sky at 2°, still ~1.2× at 10° (the campsite's day
/// map), and blends into the sky's own gradient by 20°.
pub(crate) const AUREOLE_RADIUS_DEGREES: f32 = 20.0;

type Rgb = [f32; 3];

/// Clamps every texel above `clamp` down to it, hue kept (what IBL does
/// before lighting, ADR-0031), then removes the sun's aureole.
///
/// "The sun" is what the clamp cuts: with no texel above it, nothing else
/// changes. Its centre is the excess-weighted centroid of the above-clamp
/// texels within [`AUREOLE_RADIUS_DEGREES`] of the brightest one. Around
/// it, the sky's radial profile is measured as the per-channel median of
/// each one-texel-wide ring, above the horizon only (a pure-sky map's
/// lower half is a dark stand-in for the ground) and leaving out the
/// clipped texels, made non-increasing outward. Clipped texels become the
/// sky at the radius, and every other texel inside it is scaled by
/// `profile(radius) / profile(angle)`: the symmetric glow drops to the
/// sky around it, while what isn't symmetric
/// (a cloud, a sunset's horizon band) is dimmed in proportion rather than
/// erased. The scale eases to exactly 1 over the outer half of the
/// radius, so there's no seam. The radius is never more than the sun's
/// elevation: a ring crossing the horizon measures the sky's horizon
/// gradient, not the sun's glow, and toward a setting sun that gradient is
/// the sunset itself. So a sun on the horizon is only clamped.
pub(crate) fn remove_sun(map: &mut EnvironmentMap, clamp: f32) {
    let (width, height) = (map.width as usize, map.height as usize);
    if width == 0 || height == 0 {
        return;
    }
    // The brightest texel, first in scan order on a tie.
    let mut brightest: Option<(usize, f32)> = None;
    for (i, &texel) in map.texels.iter().enumerate() {
        let peak = max3(decode_rgb9e5(texel));
        if peak > clamp && brightest.is_none_or(|(_, best)| peak > best) {
            brightest = Some((i, peak));
        }
    }
    let Some((brightest, _)) = brightest else {
        return;
    };
    let radius = AUREOLE_RADIUS_DEGREES.to_radians();
    let cos_radius = radius.cos();
    let peak_dir = texel_direction(brightest % width, brightest / width, width, height);

    // Rows that can hold a texel within `radius` of the brightest one; the
    // centroid lies within it too, so a margin of `radius` either side of
    // it covers every texel the second pass touches.
    let row_of = |polar: f32| {
        ((polar / PI) * height as f32)
            .floor()
            .clamp(0.0, (height - 1) as f32) as usize
    };
    let peak_polar = peak_dir[1].clamp(-1.0, 1.0).acos();
    let rows = row_of(peak_polar - 2.0 * radius)..=row_of(peak_polar + 2.0 * radius);

    let mut centre = [0.0f64; 3];
    for y in rows.clone() {
        for x in 0..width {
            let peak = max3(decode_rgb9e5(map.texels[y * width + x]));
            if peak <= clamp {
                continue;
            }
            let dir = texel_direction(x, y, width, height);
            if dot(dir, peak_dir) < cos_radius {
                continue;
            }
            let weight = f64::from(peak - clamp) * f64::from(solid_angle_weight(y, height));
            for (c, d) in centre.iter_mut().zip(dir) {
                *c += weight * f64::from(d);
            }
        }
    }
    let length = (centre.iter().map(|c| c * c).sum::<f64>()).sqrt();
    let centre = if length > 0.0 {
        centre.map(|c| (c / length) as f32)
    } else {
        peak_dir
    };

    // The clamp, everywhere, remembering what it cut: those texels are the
    // photographed sun, clipped, so they say nothing about the sky.
    let mut clipped = vec![false; map.texels.len()];
    for (texel, clipped) in map.texels.iter_mut().zip(&mut clipped) {
        let rgb = decode_rgb9e5(*texel);
        let peak = max3(rgb);
        if peak > clamp {
            *clipped = true;
            *texel = encode_rgb9e5(rgb.map(|c| c * (clamp / peak)));
        }
    }

    // Only a ring wholly above the horizon measures the sun's own glow.
    // One that crosses it measures the sky's horizon gradient, which
    // toward a low sun *is* the sunset: a sun on the horizon is only
    // clamped, and keeps its glow.
    let radius = radius.min(centre[1].clamp(-1.0, 1.0).asin());
    if radius <= 0.0 {
        return;
    }
    let cos_radius = radius.cos();

    // The profile: one bin per texel row's angular height, each the
    // per-channel median of its ring above the horizon.
    let bin = PI / height as f32;
    let bins = (radius / bin).ceil().max(1.0) as usize;
    let mut rings: Vec<[Vec<f32>; 3]> = vec![[Vec::new(), Vec::new(), Vec::new()]; bins];
    let mut texels_in_reach = Vec::new();
    for y in rows {
        for x in 0..width {
            let dir = texel_direction(x, y, width, height);
            if dot(dir, centre) < cos_radius {
                continue;
            }
            let angle = angle_between(dir, centre);
            texels_in_reach.push((y * width + x, angle));
            if dir[1] <= 0.0 || clipped[y * width + x] {
                continue;
            }
            let rgb = decode_rgb9e5(map.texels[y * width + x]);
            let ring = &mut rings[((angle / bin) as usize).min(bins - 1)];
            for c in 0..3 {
                ring[c].push(rgb[c]);
            }
        }
    }
    let profile: Vec<Option<Rgb>> = rings
        .into_iter()
        .map(|mut ring| {
            if ring[0].is_empty() {
                return None;
            }
            Some(std::array::from_fn(|c| {
                let values = &mut ring[c];
                values.sort_by(f32::total_cmp);
                values[values.len() / 2]
            }))
        })
        .collect();
    // Empty bins (the clipped core, or rings below the horizon) take the
    // next filled one outward; then non-increasing.
    let Some(mut next) = profile.iter().rev().flatten().next().copied() else {
        return;
    };
    let mut filled = vec![[0.0; 3]; bins];
    for i in (0..bins).rev() {
        if let Some(rgb) = profile[i] {
            next = rgb;
        }
        filled[i] = next;
    }
    for i in 1..bins {
        let inner = filled[i - 1];
        filled[i] = std::array::from_fn(|c| filled[i][c].min(inner[c]));
    }
    let sky = filled[bins - 1];

    for (index, angle) in texels_in_reach {
        // Linear between bin centres.
        let at = (angle / bin - 0.5).clamp(0.0, (bins - 1) as f32);
        let i = (at as usize).min(bins.saturating_sub(2));
        let profile_here = if bins == 1 {
            filled[0]
        } else {
            lerp(filled[i], filled[i + 1], at - i as f32)
        };
        // Full strength out to half the radius, then smoothly none, so
        // the sky's slope doesn't break where the correction stops.
        let t = ((angle / radius - 0.5) * 2.0).clamp(0.0, 1.0);
        let weight = 1.0 - t * t * (3.0 - 2.0 * t);
        if weight <= 0.0 {
            continue;
        }
        let rgb = decode_rgb9e5(map.texels[index]);
        let scaled: Rgb = std::array::from_fn(|c| {
            if clipped[index] {
                rgb[c] + weight * (sky[c] - rgb[c])
            } else if profile_here[c] > sky[c] {
                rgb[c] * (1.0 + weight * (sky[c] / profile_here[c] - 1.0))
            } else {
                rgb[c]
            }
        });
        if scaled != rgb {
            map.texels[index] = encode_rgb9e5(scaled);
        }
    }
}

fn max3(rgb: Rgb) -> f32 {
    rgb[0].max(rgb[1]).max(rgb[2])
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn lerp(a: Rgb, b: Rgb, t: f32) -> Rgb {
    std::array::from_fn(|c| a[c] + (b[c] - a[c]) * t)
}

/// The angle between two unit vectors, from the chord, so it keeps its
/// precision near zero.
fn angle_between(a: [f32; 3], b: [f32; 3]) -> f32 {
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    2.0 * (0.5 * dot(d, d).sqrt()).min(1.0).asin()
}

/// A texel's relative solid angle: rows shrink toward the poles.
fn solid_angle_weight(y: usize, height: usize) -> f32 {
    ((y as f32 + 0.5) / height as f32 * PI).sin()
}

/// The direction at the centre of texel `(x, y)`, in the equirect
/// convention the sky shader and `ibl.rs` use: u = 0.5 faces +X, +Z three
/// quarters across, the top row +Y.
fn texel_direction(x: usize, y: usize, width: usize, height: usize) -> [f32; 3] {
    let phi = ((x as f32 + 0.5) / width as f32 - 0.5) * 2.0 * PI;
    let theta = (y as f32 + 0.5) / height as f32 * PI;
    let s = theta.sin();
    [s * phi.cos(), theta.cos(), s * phi.sin()]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sky of `sky` everywhere, plus a sun: `core` within `core_deg` of
    /// `sun`, and a glow falling off as 1/angle² out to 20°.
    fn sky_with_sun(
        width: u32,
        sky: f32,
        sun: [f32; 3],
        core_deg: f32,
        core: f32,
    ) -> EnvironmentMap {
        let height = width / 2;
        let texels = (0..height as usize)
            .flat_map(|y| (0..width as usize).map(move |x| (x, y)))
            .map(|(x, y)| {
                let dir = texel_direction(x, y, width as usize, height as usize);
                let angle = angle_between(dir, sun).to_degrees();
                let value = if angle < core_deg {
                    core
                } else if angle < 20.0 {
                    sky + 4.0 / (angle * angle)
                } else {
                    sky
                };
                encode_rgb9e5([value; 3])
            })
            .collect();
        EnvironmentMap {
            width,
            height,
            texels,
        }
    }

    fn sun_dir(elevation_deg: f32) -> [f32; 3] {
        let e = elevation_deg.to_radians();
        [e.cos(), e.sin(), 0.0]
    }

    #[test]
    fn a_map_with_nothing_above_the_clamp_is_untouched() {
        let mut map = sky_with_sun(256, 1.0, sun_dir(30.0), 2.0, 12.0);
        let before = map.clone();
        remove_sun(&mut map, 16.0);
        assert_eq!(map, before);
    }

    #[test]
    fn the_sun_and_its_glow_fall_to_the_sky_around_them() {
        let mut map = sky_with_sun(512, 1.0, sun_dir(30.0), 1.5, 65408.0);
        remove_sun(&mut map, 16.0);
        let peak = map
            .texels
            .iter()
            .map(|&t| max3(decode_rgb9e5(t)))
            .fold(0.0, f32::max);
        // From 65408 at the core and 2.8 at its edge: what's left is
        // within a few percent of the sky, at the core's ragged edge
        // (texels brighter than their ring's median).
        assert!(peak <= 1.15, "brightest texel after removal: {peak}");
    }

    #[test]
    fn texels_outside_the_aureole_keep_their_exact_bits() {
        let mut map = sky_with_sun(256, 1.0, sun_dir(30.0), 1.5, 65408.0);
        let before = map.clone();
        remove_sun(&mut map, 16.0);
        let sun = sun_dir(30.0);
        for (i, (a, b)) in map.texels.iter().zip(&before.texels).enumerate() {
            let dir = texel_direction(i % 256, i / 256, 256, 128);
            if angle_between(dir, sun).to_degrees() > AUREOLE_RADIUS_DEGREES + 3.0 {
                assert_eq!(a, b, "texel {i} changed");
            }
        }
    }

    /// A sun at or below the horizon has no ring wholly above it, so its
    /// glow stays (it's the sunset) and only its clipped core is clamped.
    #[test]
    fn a_sun_on_the_horizon_is_only_clamped() {
        let mut map = sky_with_sun(256, 1.0, sun_dir(-1.0), 3.0, 65408.0);
        let expected: Vec<u32> = map
            .texels
            .iter()
            .map(|&t| {
                let rgb = decode_rgb9e5(t);
                let peak = max3(rgb);
                if peak > 16.0 {
                    encode_rgb9e5(rgb.map(|c| c * (16.0 / peak)))
                } else {
                    t
                }
            })
            .collect();
        remove_sun(&mut map, 16.0);
        assert_eq!(map.texels, expected);
    }

    #[test]
    fn removal_is_deterministic() {
        let mut a = sky_with_sun(256, 0.5, sun_dir(5.0), 1.0, 65408.0);
        let mut b = a.clone();
        remove_sun(&mut a, 16.0);
        remove_sun(&mut b, 16.0);
        assert_eq!(a, b);
    }
}
