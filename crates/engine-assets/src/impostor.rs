//! Impostors baked at import (ADR-0069): an object captured from many
//! directions into two atlases, which the renderer draws on one
//! camera-facing card in place of the object's farthest levels of detail.
//!
//! The views cover the upper hemisphere on a hemi-octahedral grid of
//! [`VIEWS`] × [`VIEWS`] directions, the horizon included: grid point
//! `(i, j)` is the direction [`view_direction`] gives, and the renderer
//! finds a direction's place on the grid with the inverse mapping
//! (`impostor.wgsl`). Each view is an orthographic capture of the object's
//! bounding sphere, `TILE` texels across, looking at the sphere's centre
//! along `-d` with `right` and `up` from [`view_basis`]. Tile `(i, j)`
//! sits at texel `(i * TILE, j * TILE)`; within it `x` runs along `right`
//! and `y` down `up`.
//!
//! - **Color** (sRGB RGBA): the surface's base color (texture times
//!   factor, unlit), and in alpha the share of the texel the object
//!   covers. Captured at `SUPERSAMPLE`² samples a texel, so thin needles
//!   leave a partial coverage instead of vanishing or filling the texel.
//! - **Normal** (linear RGBA): in red and green the surface's normal,
//!   turned toward the view (foliage is thin and two-sided) and so in the
//!   view's front hemisphere, hemi-octahedrally encoded in the view's
//!   `right`, `up`, `d` frame (the same mapping as the grid's, so it
//!   filters without seams); in blue its visibility (see
//!   `crown_visibility`); in alpha its depth toward the viewer from the
//!   sphere's centre, as `z / radius * 0.5 + 0.5`.
//!
//! Uncovered texels take their nearest covered neighbour's color, normal
//! and depth (with zero coverage), so filtering at a silhouette doesn't
//! pull in black. Everything is a pure function of the input, so the same
//! object bakes to the same bytes.

use glam::{Vec2, Vec3};

use crate::mesh::MeshData;

/// Views along each side of the hemi-octahedral grid.
pub const VIEWS: u32 = 8;

/// Texels along each side of one view.
pub const TILE: u32 = 256;

/// Samples along each side of a texel.
const SUPERSAMPLE: u32 = 2;

/// How many texels the dilation of uncovered texels reaches.
const DILATE: u32 = 4;

/// One part of the object, as it's drawn: its mesh (in the space the
/// sphere is given in), its base color factor (linear RGB and alpha) and
/// texture (sRGB RGBA, with the material's UV transform applied to the
/// mesh's UVs first), and the alpha below which a texel is cut out
/// (`None` for an opaque material).
pub struct BakePart<'a> {
    pub mesh: &'a MeshData,
    pub color: [f32; 4],
    pub texture: Option<&'a image::RgbaImage>,
    /// Scale, counter-clockwise rotation (radians), offset: glTF's
    /// `KHR_texture_transform` order.
    pub uv_transform: ([f32; 2], f32, [f32; 2]),
    pub cutoff: Option<f32>,
}

/// The two atlases, `VIEWS * TILE` texels square.
pub struct Atlas {
    pub color: image::RgbaImage,
    pub normal: image::RgbaImage,
}

/// The direction grid point `(i, j)` looks from, toward the centre: the
/// hemi-octahedral decoding of `a = i / (VIEWS - 1) * 2 - 1`, `b` likewise.
pub fn view_direction(i: u32, j: u32) -> Vec3 {
    let step = 2.0 / (VIEWS - 1) as f32;
    let (a, b) = (i as f32 * step - 1.0, j as f32 * step - 1.0);
    let (x, z) = ((a + b) * 0.5, (a - b) * 0.5);
    let y = 1.0 - x.abs() - z.abs();
    Vec3::new(x, y, z).normalize()
}

/// A view's `right` and `up` for the direction `d` toward the viewer: up
/// is as close to +Y as `d` allows, and straight down from above `right`
/// is +X.
pub fn view_basis(d: Vec3) -> (Vec3, Vec3) {
    let c = Vec3::Y.cross(d);
    let right = if c.length_squared() < 1e-8 {
        Vec3::X
    } else {
        c.normalize()
    };
    (right, d.cross(right))
}

/// A normal in a view's frame (`z` toward the viewer, so `z >= 0`) as two
/// values in 0..1: the hemi-octahedral mapping [`view_direction`] decodes,
/// with `x` along `a + b` and `y` along `a - b`.
fn encode_normal(n: Vec3) -> Vec2 {
    let s = n.x.abs() + n.y.abs() + n.z.max(0.0);
    let p = Vec2::new(n.x, n.y) / s.max(1e-6);
    Vec2::new(p.x + p.y, p.x - p.y) * 0.5 + 0.5
}

/// sRGB-encoded byte to linear.
fn srgb_to_linear(c: u8) -> f32 {
    let c = c as f32 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Linear to an sRGB-encoded byte.
fn linear_to_srgb(c: f32) -> u8 {
    let c = c.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0 + 0.5) as u8
}

fn unorm(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

/// A texture's texel at `uv`, nearest, wrapping: linear RGB and alpha.
fn sample(texture: &image::RgbaImage, lut: &[f32; 256], uv: Vec2) -> [f32; 4] {
    let (w, h) = texture.dimensions();
    let x = ((uv.x - uv.x.floor()) * w as f32) as u32 % w;
    let y = ((uv.y - uv.y.floor()) * h as f32) as u32 % h;
    let p = texture.get_pixel(x, y).0;
    [
        lut[p[0] as usize],
        lut[p[1] as usize],
        lut[p[2] as usize],
        p[3] as f32 / 255.0,
    ]
}

/// One sample of a view: what's nearest the viewer there.
#[derive(Clone, Copy)]
struct Sample {
    depth: f32,
    albedo: Vec3,
    normal: Vec3,
}

/// Captures one view at `SUPERSAMPLE` samples a texel: each sample's
/// nearest surface, or `None`.
fn capture(
    parts: &[BakePart],
    lut: &[f32; 256],
    center: Vec3,
    radius: f32,
    d: Vec3,
) -> Vec<Option<Sample>> {
    let size = TILE * SUPERSAMPLE;
    let n = size as f32;
    let (right, up) = view_basis(d);
    let mut samples: Vec<Option<Sample>> = vec![None; (size * size) as usize];
    for part in parts {
        let mesh = part.mesh;
        // Each vertex in the view: x, y in samples, z toward the viewer in
        // radii.
        let screen: Vec<Vec3> = mesh
            .positions
            .iter()
            .map(|p| {
                let q = Vec3::from(*p) - center;
                Vec3::new(
                    (q.dot(right) / radius + 1.0) * 0.5 * n,
                    (1.0 - q.dot(up) / radius) * 0.5 * n,
                    q.dot(d) / radius,
                )
            })
            .collect();
        let (scale, rotation, offset) = part.uv_transform;
        let (sin, cos) = rotation.sin_cos();
        let uv = |k: usize| {
            let s = Vec2::from(mesh.uvs.get(k).copied().unwrap_or([0.0; 2])) * Vec2::from(scale);
            let r = if rotation == 0.0 {
                s
            } else {
                Vec2::new(cos * s.x + sin * s.y, cos * s.y - sin * s.x)
            };
            r + Vec2::from(offset)
        };
        for tri in mesh.indices.as_chunks::<3>().0 {
            let [a, b, c] = tri.map(|k| k as usize);
            let (pa, pb, pc) = (screen[a], screen[b], screen[c]);
            let area = (pb.x - pa.x) * (pc.y - pa.y) - (pb.y - pa.y) * (pc.x - pa.x);
            if area.abs() < 1e-12 {
                continue;
            }
            let min_x = pa.x.min(pb.x).min(pc.x).floor().max(0.0) as u32;
            let max_x = (pa.x.max(pb.x).max(pc.x).ceil() as i64).clamp(0, size as i64) as u32;
            let min_y = pa.y.min(pb.y).min(pc.y).floor().max(0.0) as u32;
            let max_y = (pa.y.max(pb.y).max(pc.y).ceil() as i64).clamp(0, size as i64) as u32;
            for y in min_y..max_y {
                for x in min_x..max_x {
                    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                    // Barycentric weights; inside when all share the
                    // triangle's winding.
                    let wa = ((pb.x - px) * (pc.y - py) - (pb.y - py) * (pc.x - px)) / area;
                    let wb = ((pc.x - px) * (pa.y - py) - (pc.y - py) * (pa.x - px)) / area;
                    let wc = 1.0 - wa - wb;
                    if wa < 0.0 || wb < 0.0 || wc < 0.0 {
                        continue;
                    }
                    let depth = wa * pa.z + wb * pb.z + wc * pc.z;
                    let slot = &mut samples[(y * size + x) as usize];
                    if slot.is_some_and(|s| s.depth >= depth) {
                        continue;
                    }
                    let mut color = part.color;
                    let at = uv(a) * wa + uv(b) * wb + uv(c) * wc;
                    if let Some(texture) = part.texture {
                        let t = sample(texture, lut, at);
                        for (c, t) in color.iter_mut().zip(t) {
                            *c *= t;
                        }
                    }
                    if part.cutoff.is_some_and(|cutoff| color[3] < cutoff) {
                        continue;
                    }
                    let normal = |k: usize| {
                        Vec3::from(mesh.normals.get(k).copied().unwrap_or([0.0, 1.0, 0.0]))
                    };
                    let mut normal =
                        (normal(a) * wa + normal(b) * wb + normal(c) * wc).normalize_or(d);
                    if normal.dot(d) < 0.0 {
                        normal = -normal;
                    }
                    *slot = Some(Sample {
                        depth,
                        albedo: Vec3::new(color[0], color[1], color[2]),
                        normal,
                    });
                }
            }
        }
    }
    samples
}

/// One texel of a view: coverage, mean albedo, normal and depth.
#[derive(Clone, Copy, Default)]
struct Texel {
    coverage: f32,
    albedo: Vec3,
    normal: Vec3,
    depth: f32,
}

/// Averages each texel's samples, then gives every uncovered texel within
/// `DILATE` of a covered one that one's surface.
fn resolve(samples: &[Option<Sample>]) -> Vec<Texel> {
    let s = SUPERSAMPLE;
    let size = TILE * s;
    let mut texels = vec![Texel::default(); (TILE * TILE) as usize];
    for ty in 0..TILE {
        for tx in 0..TILE {
            let mut t = Texel::default();
            let mut count = 0;
            for sy in 0..s {
                for sx in 0..s {
                    if let Some(sample) = samples[((ty * s + sy) * size + tx * s + sx) as usize] {
                        t.albedo += sample.albedo;
                        t.normal += sample.normal;
                        t.depth += sample.depth;
                        count += 1;
                    }
                }
            }
            if count > 0 {
                t.coverage = count as f32 / (s * s) as f32;
                t.albedo /= count as f32;
                t.normal = t.normal.normalize_or(Vec3::Z);
                t.depth /= count as f32;
            }
            texels[(ty * TILE + tx) as usize] = t;
        }
    }
    // Dilation, a ring at a time, so a texel takes its nearest surface.
    let mut filled: Vec<bool> = texels.iter().map(|t| t.coverage > 0.0).collect();
    for _ in 0..DILATE {
        let before = filled.clone();
        let source = texels.clone();
        for y in 0..TILE as i32 {
            for x in 0..TILE as i32 {
                let i = (y * TILE as i32 + x) as usize;
                if before[i] {
                    continue;
                }
                let mut sum = Texel::default();
                let mut count = 0;
                for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
                    let (nx, ny) = (x + dx, y + dy);
                    if nx < 0 || ny < 0 || nx >= TILE as i32 || ny >= TILE as i32 {
                        continue;
                    }
                    let j = (ny * TILE as i32 + nx) as usize;
                    if before[j] {
                        sum.albedo += source[j].albedo;
                        sum.normal += source[j].normal;
                        sum.depth += source[j].depth;
                        count += 1;
                    }
                }
                if count > 0 {
                    texels[i] = Texel {
                        coverage: 0.0,
                        albedo: sum.albedo / count as f32,
                        normal: sum.normal.normalize_or(Vec3::Z),
                        depth: sum.depth / count as f32,
                    };
                    filled[i] = true;
                }
            }
        }
    }
    texels
}

/// How far, in radii, a point may lie behind another view's nearest
/// surface and still count as seen from it: about two texels, for the
/// texel-sized steps the depth is sampled at.
const VISIBILITY_BIAS: f32 = 4.0 / TILE as f32;

/// Each texel's visibility: the share of the views in front of its
/// surface that see it, each weighted by the cosine of its angle to the
/// normal. It's 1 on an open face, less in a corner, and little for a twig
/// seen deep through a gap in a crown. A mesh drawn whole shows those inner
/// needles dark, shaded by the needles around them at a scale an
/// impostor's own shadow can't resolve; the renderer scales both the sun
/// and the ambient light by it (ADR-0069). The views in front are those `u`
/// with `n · u > 0`, `n` the texel's normal (turned toward the view that
/// baked it).
fn crown_visibility(views: &[(u32, u32)], tiles: &[Vec<Texel>], threads: usize) -> Vec<Vec<f32>> {
    let frames: Vec<(Vec3, Vec3, Vec3)> = views
        .iter()
        .map(|&(i, j)| {
            let d = view_direction(i, j);
            let (right, up) = view_basis(d);
            (right, up, d)
        })
        .collect();
    let mut out: Vec<Vec<f32>> = vec![Vec::new(); views.len()];
    let per = views.len().div_ceil(threads);
    std::thread::scope(|scope| {
        for (k0, slots) in out.chunks_mut(per).enumerate() {
            let frames = &frames;
            scope.spawn(move || {
                for (dk, slot) in slots.iter_mut().enumerate() {
                    let k = k0 * per + dk;
                    let (right, up, d) = frames[k];
                    let tile = &tiles[k];
                    *slot = (0..TILE * TILE)
                        .map(|t| {
                            let texel = tile[t as usize];
                            if texel.coverage == 0.0 {
                                return 1.0;
                            }
                            let (x, y) = (t % TILE, t / TILE);
                            let q = right * ((x as f32 + 0.5) / TILE as f32 * 2.0 - 1.0)
                                + up * (1.0 - (y as f32 + 0.5) / TILE as f32 * 2.0)
                                + d * texel.depth;
                            let (mut seen, mut facing) = (0.0f32, 0.0f32);
                            for (u, &(ru, uu, du)) in frames.iter().enumerate() {
                                let cos = texel.normal.dot(du);
                                if cos <= 0.0 {
                                    continue;
                                }
                                facing += cos;
                                // Slope-scaled: at a grazing view a texel
                                // spans more depth.
                                let bias = VISIBILITY_BIAS / cos.max(0.1);
                                let px = ((q.dot(ru) + 1.0) * 0.5 * TILE as f32) as i64;
                                let py = ((1.0 - q.dot(uu)) * 0.5 * TILE as f32) as i64;
                                let front = if (0..TILE as i64).contains(&px)
                                    && (0..TILE as i64).contains(&py)
                                {
                                    let other = tiles[u][(py as u32 * TILE + px as u32) as usize];
                                    (other.coverage > 0.0).then_some(other.depth)
                                } else {
                                    None
                                };
                                if front.is_none_or(|front| q.dot(du) >= front - bias) {
                                    seen += cos;
                                }
                            }
                            if facing == 0.0 {
                                1.0
                            } else {
                                seen / facing
                            }
                        })
                        .collect();
                }
            });
        }
    });
    out
}

/// Bakes `parts` around the sphere at `center` with `radius` (ADR-0069).
pub fn bake(parts: &[BakePart], center: Vec3, radius: f32) -> Atlas {
    let side = VIEWS * TILE;
    let mut lut = [0.0f32; 256];
    for (i, v) in lut.iter_mut().enumerate() {
        *v = srgb_to_linear(i as u8);
    }
    let views: Vec<(u32, u32)> = (0..VIEWS)
        .flat_map(|j| (0..VIEWS).map(move |i| (i, j)))
        .collect();
    // The views are independent: bake them on every core, then place them
    // in grid order, so the result doesn't depend on the thread count.
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(views.len());
    let mut tiles: Vec<Option<Vec<Texel>>> = vec![None; views.len()];
    std::thread::scope(|scope| {
        let chunks: Vec<_> = tiles
            .chunks_mut(views.len().div_ceil(threads))
            .zip(views.chunks(views.len().div_ceil(threads)))
            .collect();
        for (out, views) in chunks {
            let lut = &lut;
            scope.spawn(move || {
                for (slot, &(i, j)) in out.iter_mut().zip(views) {
                    let samples = capture(parts, lut, center, radius, view_direction(i, j));
                    *slot = Some(resolve(&samples));
                }
            });
        }
    });
    let tiles: Vec<Vec<Texel>> = tiles
        .into_iter()
        .map(|t| t.expect("every view baked"))
        .collect();
    let visibility = crown_visibility(&views, &tiles, threads);
    let mut color = image::RgbaImage::new(side, side);
    let mut normal = image::RgbaImage::new(side, side);
    for ((&(i, j), tile), visibility) in views.iter().zip(&tiles).zip(&visibility) {
        let d = view_direction(i, j);
        let (right, up) = view_basis(d);
        for y in 0..TILE {
            for x in 0..TILE {
                let t = tile[(y * TILE + x) as usize];
                let (ax, ay) = (i * TILE + x, j * TILE + y);
                color.put_pixel(
                    ax,
                    ay,
                    image::Rgba([
                        linear_to_srgb(t.albedo.x),
                        linear_to_srgb(t.albedo.y),
                        linear_to_srgb(t.albedo.z),
                        unorm(t.coverage),
                    ]),
                );
                let n = encode_normal(Vec3::new(
                    t.normal.dot(right),
                    t.normal.dot(up),
                    t.normal.dot(d),
                ));
                normal.put_pixel(
                    ax,
                    ay,
                    image::Rgba([
                        unorm(n.x),
                        unorm(n.y),
                        unorm(visibility[(y * TILE + x) as usize]),
                        unorm(t.depth * 0.5 + 0.5),
                    ]),
                );
            }
        }
    }
    Atlas { color, normal }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_grid_covers_the_hemisphere_from_the_top_to_the_horizon() {
        let mid = (VIEWS - 1) / 2;
        // An even grid has no centre point; its four middle points lean
        // toward the top.
        assert!(view_direction(mid, mid).y > 0.8);
        for (i, j) in [
            (0, 0),
            (VIEWS - 1, 0),
            (0, VIEWS - 1),
            (VIEWS - 1, VIEWS - 1),
        ] {
            assert!(
                view_direction(i, j).y.abs() < 1e-6,
                "({i}, {j}) is on the horizon"
            );
        }
        for j in 0..VIEWS {
            for i in 0..VIEWS {
                let d = view_direction(i, j);
                assert!((d.length() - 1.0).abs() < 1e-5 && d.y >= -1e-6);
                let (right, up) = view_basis(d);
                assert!(right.dot(d).abs() < 1e-5 && up.dot(d).abs() < 1e-5);
                assert!((right.cross(up) - d).length() < 1e-4, "right-handed");
            }
        }
    }

    /// A unit quad facing +Z, red, at the origin.
    fn quad() -> MeshData {
        MeshData {
            positions: vec![
                [-0.5, -0.5, 0.0],
                [0.5, -0.5, 0.0],
                [0.5, 0.5, 0.0],
                [-0.5, 0.5, 0.0],
            ],
            normals: vec![[0.0, 0.0, 1.0]; 4],
            uvs: vec![[0.0; 2]; 4],
            indices: vec![0, 1, 2, 0, 2, 3],
        }
    }

    #[test]
    fn a_quad_bakes_to_its_color_coverage_and_normal_and_is_deterministic() {
        let mesh = quad();
        let parts = [BakePart {
            mesh: &mesh,
            color: [1.0, 0.0, 0.0, 1.0],
            texture: None,
            uv_transform: ([1.0; 2], 0.0, [0.0; 2]),
            cutoff: None,
        }];
        let atlas = bake(&parts, Vec3::ZERO, 1.0);
        assert_eq!(atlas.color.dimensions(), (VIEWS * TILE, VIEWS * TILE));
        // The view nearest +Z sees the quad face on.
        let (mut best, mut best_dot) = ((0, 0), -1.0);
        for j in 0..VIEWS {
            for i in 0..VIEWS {
                let dot = view_direction(i, j).dot(Vec3::Z);
                if dot > best_dot {
                    (best, best_dot) = ((i, j), dot);
                }
            }
        }
        let c = TILE / 2;
        let p = atlas
            .color
            .get_pixel(best.0 * TILE + c, best.1 * TILE + c)
            .0;
        assert_eq!(p, [255, 0, 0, 255]);
        let n = atlas
            .normal
            .get_pixel(best.0 * TILE + c, best.1 * TILE + c)
            .0;
        // Decoded from the view's frame, the normal faces +Z.
        let d = view_direction(best.0, best.1);
        let (right, up) = view_basis(d);
        let a = Vec2::new(n[0] as f32, n[1] as f32) / 255.0 * 2.0 - 1.0;
        let (x, y) = ((a.x + a.y) * 0.5, (a.x - a.y) * 0.5);
        let local = Vec3::new(x, y, 1.0 - x.abs() - y.abs()).normalize();
        let world = right * local.x + up * local.y + d * local.z;
        assert!(world.dot(Vec3::Z) > 0.99, "the normal faces +Z: {world}");
        // Nothing hides its face but its own edge, from straight above.
        assert!(n[2] > 240, "barely occluded: {n:?}");
        // A corner of the tile, outside the quad: uncovered.
        assert_eq!(atlas.color.get_pixel(best.0 * TILE, best.1 * TILE).0[3], 0);
        let again = bake(&parts, Vec3::ZERO, 1.0);
        assert!(again.color == atlas.color && again.normal == atlas.normal);
    }
}
