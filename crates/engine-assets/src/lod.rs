//! Levels of detail generated at import (ADR-0068).
//!
//! [`generate`] turns one mesh into a chain of coarser stand-ins, each
//! about a quarter of the triangles of the one before. Two methods, picked
//! per mesh by its shape:
//!
//! - **Pruning**, for a mesh made of many small separate pieces: needle
//!   cards, leaves, a sapling's needles (*aggregate detail*). A level keeps
//!   a fixed, seeded subset of the pieces and scales each one up about its
//!   own centre so the kept pieces cover the area all of them did (Cook,
//!   Halstead, Planck and Ryu 2007, "Stochastic simplification of aggregate
//!   detail"). Each level's pieces are a subset of the level before's, so a
//!   crossfade between two levels only thins and grows.
//! - **Simplification**, for everything else (trunks, rocks): meshoptimizer's
//!   edge collapse, weighing normals as well as positions, keeping UV seams.
//!
//! Every level is a plain [`MeshData`] (with tangents when the source has
//! them), its vertices compacted to the ones it uses. All of it is a pure
//! function of the input mesh, so re-importing stores the same hashes.
//!
//! A skinned mesh's levels ([`generate_skinned`], ADR-0102) are made the
//! same ways, and each carries its own joints and weights: a level's every
//! vertex is one of the mesh's, so it keeps that vertex's influences.
//!
//! [`switch_sizes`] says when to draw each level: the screen size (the
//! fraction of the view's height a sphere's diameter covers) below which
//! it takes over.

use std::collections::HashMap;

use crate::mesh::MeshData;
use crate::skin::SkinData;

/// At most this many coarser levels.
pub const MAX_LEVELS: usize = 4;

/// Each level aims for this fraction of the one before's triangles.
const LEVEL_RATIO: f64 = 0.25;

/// A level that keeps more than this fraction of the one before's
/// triangles isn't worth having: the chain stops.
const MIN_REDUCTION: f64 = 0.6;

/// The chain stops before a level would have fewer triangles than this.
const MIN_TRIANGLES: usize = 32;

/// A mesh is aggregate detail (pruned, not simplified) when it has at least
/// this many separate pieces...
const AGGREGATE_MIN_PIECES: usize = 256;
/// ... and its median piece has at most this many triangles.
const AGGREGATE_MAX_PIECE_TRIANGLES: usize = 16;

/// A pruned level stops the chain before it would keep fewer pieces.
const MIN_PIECES: usize = 24;

/// The seed of the pruning order. Changing it changes every pruned level's
/// hash.
const PRUNE_SEED: u64 = 0x4c4f_445f_7072_756e; // "LOD_prun"

/// meshoptimizer's error limit for a simplified level, relative to the
/// mesh's extent: the level stops collapsing past it even if it hasn't
/// reached its triangle target.
const SIMPLIFY_MAX_ERROR: f32 = 0.08;

/// How much a normal's change weighs against a position's in
/// simplification, as gltfpack weighs them.
const NORMAL_WEIGHT: f32 = 0.5;

/// How much moving a skinned vertex's *centre of influence* (its joints'
/// rest positions, averaged by its weights) weighs against moving the
/// vertex itself, in a skinned mesh's simplification (ADR-0102): a
/// collapse between two vertices that follow different joints is flat in
/// the bind pose and creases once it's posed.
const INFLUENCE_WEIGHT: f32 = 0.25;

/// The screen height `switch_sizes` budgets triangles and error for, in
/// pixels. Screen sizes are fractions of the view's height, so a level is
/// chosen the same way at any resolution.
pub const REFERENCE_HEIGHT: f32 = 1080.0;

/// A level takes over once the level before would put more than this many
/// triangles on each pixel of the reference screen its sphere covers
/// (its bounding square, `(size * REFERENCE_HEIGHT)^2`).
pub const TRIANGLES_PER_PIXEL: f32 = 1.0;

/// A simplified level takes over only once its error projects to at most
/// this many pixels of the reference screen.
pub const MAX_ERROR_PIXELS: f32 = 1.0;

/// Adjacent switch sizes are at least this ratio apart, so the renderer's
/// crossfade bands (ADR-0068) never overlap.
pub const MIN_SWITCH_RATIO: f32 = 0.8;

/// A group of parts (a kit node, or a whole file) of at least this many
/// triangles gets an impostor as its last level (ADR-0069).
pub const IMPOSTOR_MIN_TRIANGLES: usize = 20_000;

/// An impostor is baked from each part's finest level of at most this
/// many triangles.
pub const IMPOSTOR_BAKE_TRIANGLES: usize = 300_000;

/// Screen pixels (of the reference height) per impostor texel at which the
/// impostor takes over.
pub const IMPOSTOR_PIXELS_PER_TEXEL: f32 = 1.0;

/// The screen size below which an impostor stands in: where its sphere's
/// diameter is `IMPOSTOR_PIXELS_PER_TEXEL` reference pixels per texel of
/// a view (ADR-0069).
pub const IMPOSTOR_SIZE: f32 =
    crate::impostor::TILE as f32 * IMPOSTOR_PIXELS_PER_TEXEL / REFERENCE_HEIGHT;

/// How a level was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LodMethod {
    /// A seeded subset of the mesh's pieces, each scaled up about its
    /// centre.
    Prune,
    /// meshoptimizer's edge collapse.
    Simplify,
}

impl LodMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Prune => "prune",
            Self::Simplify => "simplify",
        }
    }
}

/// One generated level.
#[derive(Debug, Clone)]
pub struct LodLevel {
    pub mesh: MeshData,
    /// The level's tangents, when the source mesh's were given.
    pub tangents: Option<Vec<[f32; 4]>>,
    /// The level's joints and weights, exactly for a skinned mesh's
    /// ([`generate_skinned`]): one of each per vertex, a vertex's weights
    /// summing to one.
    pub skin: Option<SkinData>,
    pub method: LodMethod,
    /// A simplified level's geometric error, in the mesh's own units
    /// (meshoptimizer's, made absolute); 0 for a pruned level, whose
    /// switch is budgeted by triangles alone.
    pub error: f32,
}

impl LodLevel {
    pub fn triangles(&self) -> usize {
        self.mesh.indices.len() / 3
    }
}

/// The coarser levels of `mesh` (with `tangents`, one per vertex, when it
/// has them), finest first; empty when the mesh is too small to be worth
/// any. See the module's docs for the methods.
pub fn generate(mesh: &MeshData, tangents: Option<&[[f32; 4]]>) -> Vec<LodLevel> {
    generate_with(mesh, tangents, None)
}

/// What a skinned mesh's levels are made from besides the mesh (ADR-0102).
#[derive(Debug, Clone, Copy)]
pub struct Skinning<'a> {
    /// The mesh's joints and weights, one of each per vertex.
    pub skin: &'a SkinData,
    /// Where each joint rests in the mesh's space, by joint.
    pub joints: &'a [[f32; 3]],
    /// The vertices every level keeps where they are, by vertex: those on
    /// a seam with another part of the character (a neck between a body
    /// and a head), which would open if each part simplified it its own
    /// way.
    pub locked: &'a [bool],
}

/// [`generate`] for a skinned mesh (ADR-0102): the same methods, each
/// level with its own [`LodLevel::skin`].
pub fn generate_skinned(
    mesh: &MeshData,
    tangents: Option<&[[f32; 4]]>,
    skinning: Skinning<'_>,
) -> Vec<LodLevel> {
    generate_with(mesh, tangents, Some(skinning))
}

fn generate_with(
    mesh: &MeshData,
    tangents: Option<&[[f32; 4]]>,
    skinning: Option<Skinning<'_>>,
) -> Vec<LodLevel> {
    let triangles = mesh.indices.len() / 3;
    if triangles < 2 * MIN_TRIANGLES || mesh.positions.is_empty() {
        return Vec::new();
    }
    let pieces = Pieces::of(mesh);
    let mut sizes: Vec<usize> = pieces.triangles.iter().map(|t| t.len()).collect();
    let median = {
        let mid = sizes.len() / 2;
        *sizes.select_nth_unstable(mid).1
    };
    let aggregate =
        pieces.triangles.len() >= AGGREGATE_MIN_PIECES && median <= AGGREGATE_MAX_PIECE_TRIANGLES;
    let mut levels = Vec::new();
    let mut previous = triangles;
    for level in 1..=MAX_LEVELS {
        let target = (triangles as f64 * LEVEL_RATIO.powi(level as i32)).round() as usize;
        if target < MIN_TRIANGLES {
            break;
        }
        let Some(next) = (match aggregate {
            true => prune(mesh, tangents, skinning, &pieces, target),
            false => simplify(mesh, tangents, skinning, target),
        }) else {
            break;
        };
        let count = next.triangles();
        if count < MIN_TRIANGLES || count as f64 > previous as f64 * MIN_REDUCTION {
            break;
        }
        previous = count;
        levels.push(next);
    }
    levels
}

/// The joints and weights of a level whose vertices are the mesh's
/// `sources`, each vertex's weights scaled to sum to one. (A vertex no
/// joint moves, which no valid file has, follows its first joint.)
fn level_skin(skin: &SkinData, sources: &[u32]) -> SkinData {
    let weights = |v: u32| -> [f32; 4] {
        let w = skin.weights[v as usize];
        let sum: f32 = w.iter().sum();
        match sum > 0.0 {
            true => w.map(|w| w / sum),
            false => [1.0, 0.0, 0.0, 0.0],
        }
    };
    SkinData {
        joints: sources.iter().map(|&v| skin.joints[v as usize]).collect(),
        weights: sources.iter().map(|&v| weights(v)).collect(),
    }
}

/// The screen size below which each level takes over, for a mesh of
/// `triangles` drawn with `levels` (each its triangles and its
/// [`LodLevel::error`]) and selected by a sphere of `radius`
/// (in the mesh's units): the level before it would put more than
/// [`TRIANGLES_PER_PIXEL`] on the reference screen's pixels, and (for a
/// simplified level) its own error projects to at most
/// [`MAX_ERROR_PIXELS`]. Each is at most [`MIN_SWITCH_RATIO`] of the one
/// before, so the sizes strictly fall.
pub fn switch_sizes(triangles: usize, levels: &[(usize, f32)], radius: f32) -> Vec<f32> {
    let mut sizes = Vec::with_capacity(levels.len());
    let mut before = triangles;
    let mut last = f32::INFINITY;
    for &(level_triangles, level_error) in levels {
        let density = (before as f32 / TRIANGLES_PER_PIXEL).sqrt() / REFERENCE_HEIGHT;
        // The sphere covers `size * H` pixels of height and the error
        // `error * size * H / (2 * radius)` of them (a size is the
        // diameter's share of the view's height).
        let error = match level_error > 0.0 && radius > 0.0 {
            true => 2.0 * radius * MAX_ERROR_PIXELS / (level_error * REFERENCE_HEIGHT),
            false => f32::INFINITY,
        };
        let size = density.min(error).min(last * MIN_SWITCH_RATIO);
        sizes.push(size);
        last = size;
        before = level_triangles;
    }
    sizes
}

/// A mesh's separate pieces: its triangles grouped by connectivity, with
/// vertices at the same position joined (a UV seam doesn't split a
/// piece). Pieces are numbered by their first triangle.
struct Pieces {
    /// Each piece's triangles, in the mesh's order.
    triangles: Vec<Vec<u32>>,
}

impl Pieces {
    fn of(mesh: &MeshData) -> Self {
        // Weld by exact position, then union-find over each triangle's
        // edges.
        let mut weld: HashMap<[u32; 3], u32> = HashMap::with_capacity(mesh.positions.len());
        let welded: Vec<u32> = mesh
            .positions
            .iter()
            .map(|p| {
                let next = weld.len() as u32;
                *weld.entry(p.map(f32::to_bits)).or_insert(next)
            })
            .collect();
        let mut parent: Vec<u32> = (0..weld.len() as u32).collect();
        fn find(parent: &mut [u32], mut x: u32) -> u32 {
            while parent[x as usize] != x {
                let up = parent[parent[x as usize] as usize];
                parent[x as usize] = up;
                x = up;
            }
            x
        }
        for tri in mesh.indices.as_chunks::<3>().0 {
            let a = find(&mut parent, welded[tri[0] as usize]);
            for &v in &tri[1..] {
                let b = find(&mut parent, welded[v as usize]);
                if a != b {
                    // The smaller root wins, so the result doesn't depend
                    // on which edge came first.
                    let (lo, hi) = (a.min(b), a.max(b));
                    parent[hi as usize] = lo;
                }
            }
        }
        let mut number: HashMap<u32, u32> = HashMap::new();
        let mut triangles: Vec<Vec<u32>> = Vec::new();
        for (t, tri) in mesh.indices.as_chunks::<3>().0.iter().enumerate() {
            let root = find(&mut parent, welded[tri[0] as usize]);
            let next = triangles.len() as u32;
            let piece = *number.entry(root).or_insert(next);
            if piece == next {
                triangles.push(Vec::new());
            }
            triangles[piece as usize].push(t as u32);
        }
        Self { triangles }
    }
}

/// A 64-bit mix (splitmix64's finalizer): the pruning order's hash.
fn mix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// The pruned level with about `target` triangles: the pieces first in a
/// seeded order (the same order for every level, so each level's pieces
/// are a subset of the finer one's) until their triangles reach the
/// target, each scaled about its centre by `sqrt(total area / kept area)`.
fn prune(
    mesh: &MeshData,
    tangents: Option<&[[f32; 4]]>,
    skinning: Option<Skinning<'_>>,
    pieces: &Pieces,
    target: usize,
) -> Option<LodLevel> {
    let area = |t: u32| -> f64 {
        let i = 3 * t as usize;
        let p = |k: usize| {
            glam::DVec3::from(mesh.positions[mesh.indices[i + k] as usize].map(f64::from))
        };
        0.5 * (p(1) - p(0)).cross(p(2) - p(0)).length()
    };
    let areas: Vec<f64> = pieces
        .triangles
        .iter()
        .map(|tris| tris.iter().map(|&t| area(t)).sum())
        .collect();
    let total: f64 = areas.iter().sum();
    let mut order: Vec<u32> = (0..pieces.triangles.len() as u32).collect();
    order.sort_by_key(|&p| (mix(PRUNE_SEED ^ u64::from(p)), p));
    let mut keep = vec![false; pieces.triangles.len()];
    let (mut kept_triangles, mut kept_area, mut kept_pieces) = (0usize, 0.0f64, 0usize);
    for &p in &order {
        if kept_triangles >= target {
            break;
        }
        keep[p as usize] = true;
        kept_triangles += pieces.triangles[p as usize].len();
        kept_area += areas[p as usize];
        kept_pieces += 1;
    }
    if kept_pieces < MIN_PIECES || kept_area <= 0.0 {
        return None;
    }
    let scale = (total / kept_area).sqrt();

    // The kept triangles in the mesh's order, each piece's vertices moved
    // about its centre (the mean of its distinct vertices).
    let mut piece_of = vec![u32::MAX; mesh.indices.len() / 3];
    for (p, tris) in pieces.triangles.iter().enumerate() {
        for &t in tris {
            piece_of[t as usize] = p as u32;
        }
    }
    let mut centres: Vec<Option<glam::DVec3>> = vec![None; pieces.triangles.len()];
    let mut remap: HashMap<u32, u32> = HashMap::new();
    // The mesh's vertex each of the level's is.
    let mut sources: Vec<u32> = Vec::new();
    let mut out = MeshData {
        positions: Vec::new(),
        normals: Vec::new(),
        uvs: Vec::new(),
        indices: Vec::with_capacity(kept_triangles * 3),
    };
    let mut out_tangents = tangents.map(|_| Vec::new());
    for (t, tri) in mesh.indices.as_chunks::<3>().0.iter().enumerate() {
        let p = piece_of[t] as usize;
        if !keep[p] {
            continue;
        }
        let centre = *centres[p].get_or_insert_with(|| {
            let mut seen: Vec<u32> = pieces.triangles[p]
                .iter()
                .flat_map(|&t| {
                    mesh.indices[3 * t as usize..3 * t as usize + 3]
                        .iter()
                        .copied()
                })
                .collect();
            seen.sort_unstable();
            seen.dedup();
            let sum: glam::DVec3 = seen
                .iter()
                .map(|&v| glam::DVec3::from(mesh.positions[v as usize].map(f64::from)))
                .sum();
            sum / seen.len() as f64
        });
        for &v in tri {
            let next = out.positions.len() as u32;
            let index = *remap.entry(v).or_insert_with(|| {
                let p = glam::DVec3::from(mesh.positions[v as usize].map(f64::from));
                let moved = centre + (p - centre) * scale;
                out.positions.push(moved.as_vec3().to_array());
                out.normals.push(mesh.normals[v as usize]);
                out.uvs.push(mesh.uvs[v as usize]);
                sources.push(v);
                if let (Some(out), Some(src)) = (out_tangents.as_mut(), tangents) {
                    out.push(src[v as usize]);
                }
                next
            });
            out.indices.push(index);
        }
    }
    Some(LodLevel {
        mesh: out,
        tangents: out_tangents,
        skin: skinning.map(|s| level_skin(s.skin, &sources)),
        method: LodMethod::Prune,
        error: 0.0,
    })
}

/// The simplified level with about `target` triangles (fewer collapses if
/// meshoptimizer reaches its error limit first), its vertices compacted.
/// A skinned mesh's also weighs each vertex's centre of influence
/// ([`INFLUENCE_WEIGHT`]) and keeps its locked vertices.
fn simplify(
    mesh: &MeshData,
    tangents: Option<&[[f32; 4]]>,
    skinning: Option<Skinning<'_>>,
    target: usize,
) -> Option<LodLevel> {
    let positions = meshopt::typed_to_bytes(&mesh.positions);
    let adapter = meshopt::VertexDataAdapter::new(positions, 12, 0).ok()?;
    let mut attributes: Vec<f32> = Vec::new();
    let mut weights = vec![NORMAL_WEIGHT; 3];
    match skinning {
        None => attributes.extend(mesh.normals.iter().flatten()),
        Some(s) => {
            // In the mesh's extent, as meshoptimizer measures positions.
            weights.extend([INFLUENCE_WEIGHT; 3]);
            let extent = meshopt::simplify_scale(&adapter);
            let to_extent = if extent > 0.0 { 1.0 / extent } else { 0.0 };
            for (v, normal) in mesh.normals.iter().enumerate() {
                attributes.extend(normal);
                attributes.extend((influence_centre(s, v) * to_extent).to_array());
            }
        }
    }
    // One per vertex: meshoptimizer reads the array whenever it's given,
    // and the wrapper always gives it.
    let unlocked;
    let locks = match skinning {
        Some(s) => s.locked,
        None => {
            unlocked = vec![false; mesh.positions.len()];
            &unlocked
        }
    };
    let mut error = 0.0f32;
    let indices = meshopt::simplify_with_attributes_and_locks(
        &mesh.indices,
        &adapter,
        &attributes,
        &weights,
        weights.len() * 4,
        locks,
        target * 3,
        SIMPLIFY_MAX_ERROR,
        meshopt::SimplifyOptions::None,
        Some(&mut error),
    );
    if indices.is_empty() {
        return None;
    }
    // meshoptimizer's error is relative to the mesh's extent.
    let error = error * meshopt::simplify_scale(&adapter);

    // Compact: the vertices the level uses, in first-use order.
    let mut remap = vec![u32::MAX; mesh.positions.len()];
    let mut sources: Vec<u32> = Vec::new();
    let mut out = MeshData {
        positions: Vec::new(),
        normals: Vec::new(),
        uvs: Vec::new(),
        indices: Vec::with_capacity(indices.len()),
    };
    let mut out_tangents = tangents.map(|_| Vec::new());
    for v in indices {
        let slot = &mut remap[v as usize];
        if *slot == u32::MAX {
            *slot = out.positions.len() as u32;
            out.positions.push(mesh.positions[v as usize]);
            out.normals.push(mesh.normals[v as usize]);
            out.uvs.push(mesh.uvs[v as usize]);
            sources.push(v);
            if let (Some(out), Some(src)) = (out_tangents.as_mut(), tangents) {
                out.push(src[v as usize]);
            }
        }
        out.indices.push(*slot);
    }
    Some(LodLevel {
        mesh: out,
        tangents: out_tangents,
        skin: skinning.map(|s| level_skin(s.skin, &sources)),
        method: LodMethod::Simplify,
        error,
    })
}

/// The mean of a skinned vertex's joints' rest positions, by its weights.
fn influence_centre(s: Skinning<'_>, v: usize) -> glam::Vec3 {
    let (mut sum, mut total) = (glam::Vec3::ZERO, 0.0);
    for (j, w) in s.skin.joints[v].into_iter().zip(s.skin.weights[v]) {
        if let Some(p) = s.joints.get(j as usize) {
            sum += glam::Vec3::from(*p) * w;
            total += w;
        }
    }
    match total > 0.0 {
        true => sum / total,
        false => sum,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `n` separate unit-ish quads (two triangles each) on a grid.
    fn cards(n: usize) -> MeshData {
        let mut mesh = MeshData {
            positions: Vec::new(),
            normals: Vec::new(),
            uvs: Vec::new(),
            indices: Vec::new(),
        };
        for i in 0..n {
            let (x, z) = ((i % 64) as f32, (i / 64) as f32);
            let base = mesh.positions.len() as u32;
            for (dx, dy) in [(0.0, 0.0), (0.1, 0.0), (0.1, 0.1), (0.0, 0.1)] {
                mesh.positions.push([x + dx, dy, z]);
                mesh.normals.push([0.0, 0.0, 1.0]);
                mesh.uvs.push([dx * 10.0, dy * 10.0]);
            }
            mesh.indices
                .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
        mesh
    }

    /// A smooth grid surface, `n` by `n` quads: one connected piece.
    fn surface(n: usize) -> MeshData {
        let mut mesh = MeshData {
            positions: Vec::new(),
            normals: Vec::new(),
            uvs: Vec::new(),
            indices: Vec::new(),
        };
        for j in 0..=n {
            for i in 0..=n {
                let (x, z) = (i as f32 / n as f32, j as f32 / n as f32);
                mesh.positions.push([x, 0.05 * (6.0 * x).sin(), z]);
                mesh.normals.push([0.0, 1.0, 0.0]);
                mesh.uvs.push([x, z]);
            }
        }
        let row = n as u32 + 1;
        for j in 0..n as u32 {
            for i in 0..n as u32 {
                let a = j * row + i;
                mesh.indices
                    .extend_from_slice(&[a, a + row, a + 1, a + 1, a + row, a + row + 1]);
            }
        }
        mesh
    }

    fn area(mesh: &MeshData) -> f64 {
        mesh.indices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|t| {
                let p = |k: usize| glam::DVec3::from(mesh.positions[t[k] as usize].map(f64::from));
                0.5 * (p(1) - p(0)).cross(p(2) - p(0)).length()
            })
            .sum()
    }

    #[test]
    fn many_small_pieces_are_pruned_keeping_their_area() {
        let mesh = cards(16384);
        let levels = generate(&mesh, None);
        assert_eq!(levels.len(), MAX_LEVELS);
        let mut before = mesh.indices.len() / 3;
        for level in &levels {
            assert_eq!(level.method, LodMethod::Prune);
            let tris = level.triangles();
            // About a quarter each time.
            assert!(
                tris * 3 <= before && tris * 5 >= before,
                "{tris} after {before}"
            );
            before = tris;
            let ratio = area(&level.mesh) / area(&mesh);
            assert!((ratio - 1.0).abs() < 1e-4, "area ratio {ratio}");
            // Compacted: every vertex used.
            let mut used = vec![false; level.mesh.positions.len()];
            level
                .mesh
                .indices
                .iter()
                .for_each(|&v| used[v as usize] = true);
            assert!(used.iter().all(|&u| u));
        }
    }

    #[test]
    fn each_pruned_level_keeps_a_subset_of_the_finer_ones_pieces() {
        let mesh = cards(4096);
        let levels = generate(&mesh, None);
        // A card's uv (0, 0) corner keeps its uv, and its piece's centre
        // keeps its place: each kept card's centre is one of the source's.
        let centres = |m: &MeshData| -> Vec<[i64; 2]> {
            let mut c: Vec<[i64; 2]> = m
                .positions
                .as_chunks::<4>()
                .0
                .iter()
                .map(|q| {
                    let x = q.iter().map(|p| p[0] as f64).sum::<f64>() / 4.0;
                    let z = q.iter().map(|p| p[2] as f64).sum::<f64>() / 4.0;
                    [(x * 1000.0).round() as i64, (z * 1000.0).round() as i64]
                })
                .collect();
            c.sort_unstable();
            c
        };
        for pair in levels.windows(2) {
            let (fine, coarse) = (centres(&pair[0].mesh), centres(&pair[1].mesh));
            assert!(coarse.iter().all(|c| fine.binary_search(c).is_ok()));
        }
    }

    #[test]
    fn a_connected_surface_is_simplified_with_an_error() {
        let mesh = surface(64);
        let levels = generate(&mesh, Some(&vec![[1.0, 0.0, 0.0, 1.0]; 65 * 65]));
        assert!(!levels.is_empty());
        for level in &levels {
            assert_eq!(level.method, LodMethod::Simplify);
            assert!(level.error >= 0.0 && level.error < 0.2, "{}", level.error);
            let tangents = level.tangents.as_ref().unwrap();
            assert_eq!(tangents.len(), level.mesh.positions.len());
        }
    }

    #[test]
    fn generation_is_deterministic() {
        let mesh = cards(1024);
        let a = generate(&mesh, None);
        let b = generate(&mesh, None);
        assert_eq!(a.len(), b.len());
        for (a, b) in a.iter().zip(&b) {
            assert_eq!(a.mesh, b.mesh);
        }
        let s = surface(40);
        let (a, b) = (generate(&s, None), generate(&s, None));
        for (a, b) in a.iter().zip(&b) {
            assert_eq!(a.mesh, b.mesh);
            assert_eq!(a.error.to_bits(), b.error.to_bits());
        }
    }

    #[test]
    fn a_small_mesh_gets_no_levels() {
        assert!(generate(&cards(20), None).is_empty());
    }

    #[test]
    fn switch_sizes_fall_and_follow_the_triangle_budget() {
        let level = |tris: usize, error: f32| (tris, error);
        let sizes = switch_sizes(
            4_000_000,
            &[
                level(1_000_000, 0.0),
                level(250_000, 0.0),
                level(62_500, 0.0),
            ],
            10.0,
        );
        assert!(
            (sizes[0] - 2000.0 / REFERENCE_HEIGHT).abs() < 1e-3,
            "{sizes:?}"
        );
        assert!(
            (sizes[1] - 1000.0 / REFERENCE_HEIGHT).abs() < 1e-3,
            "{sizes:?}"
        );
        assert!(sizes.windows(2).all(|w| w[1] <= w[0] * MIN_SWITCH_RATIO));
        // A large error holds a simplified level back until it's small.
        let sizes = switch_sizes(10_000, &[level(2_500, 0.5)], 1.0);
        assert!(
            (sizes[0] - 2.0 / (0.5 * REFERENCE_HEIGHT)).abs() < 1e-6,
            "{sizes:?}"
        );
    }
}
