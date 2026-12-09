//! A swaying mesh's pieces (ADR-0083): what each vertex's detail motion
//! needs, found from the mesh itself when it's first drawn swaying.
//!
//! A piece is what a mesh's triangles join up into, vertices at the same
//! position counted as one (a branch, a needle card, a frond, a blade).
//! Each piece hangs on a pivot: its point nearest the plant's stem (the
//! mesh's vertical axis through its origin) or its lowest point
//! (`SwayPivot`). Each vertex gets how far it is from what it hangs on,
//! and its piece's phase and amplitude, so the shader moves a piece as a
//! whole, more toward its tip, and never ripples along it.

use engine_core::SwayPivot;

/// One vertex's sway data, the second vertex buffer of a swaying mesh's
/// pipelines (`vs_main_sway`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct SwayVertex {
    /// In the mesh's metres: the vertex's distance out from the stem
    /// (`SwayPivot::Stem`), a field continuous over the whole plant, so a
    /// needle card moves as the branch it sits on does there; or its
    /// height above its piece's lowest point (`SwayPivot::Base`).
    pub reach: f32,
    /// `[phase, amplitude, 0, 0]` of its piece, each 0–1 (unorm): the
    /// phase in cycles, the amplitude a share of the `Sway`'s detail.
    pub piece: [u8; 4],
}

/// The second vertex buffer's layout for a swaying mesh (locations 6
/// and 7).
pub(crate) fn sway_vertex_layout() -> wgpu::VertexBufferLayout<'static> {
    const ATTRIBUTES: [wgpu::VertexAttribute; 2] =
        wgpu::vertex_attr_array![6 => Float32, 7 => Unorm8x4];
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<SwayVertex>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &ATTRIBUTES,
    }
}

/// Pieces around a stem get a phase that changes smoothly with the
/// direction they grow out toward, over this many cells a turn...
const STEM_CELLS_AROUND: u32 = 6;
/// ...and with their height, over cells this many metres high, so the
/// needle cards along a branch share its phase and branches beside each
/// other move nearly together, while those across the plant don't.
const STEM_CELL_HEIGHT: f32 = 1.5;
/// A piece's amplitude is from this share of the detail to all of it.
const MIN_PIECE_AMPLITUDE: f32 = 0.6;

/// Every vertex's `SwayVertex` for the mesh `positions` drawn by
/// `indices`, its pieces hanging on `pivot`. Deterministic: integer
/// hashes and the vertices' order, never a hash map's.
pub(crate) fn sway_vertices(
    positions: &[[f32; 3]],
    indices: &[u32],
    pivot: SwayPivot,
) -> Vec<SwayVertex> {
    let piece = pieces(positions, indices);
    // Each piece's pivot vertex: the one nearest the stem (ties lower
    // first), or the lowest (ties nearer the stem first).
    let radial = |p: [f32; 3]| p[0] * p[0] + p[2] * p[2];
    let rank = |v: usize| {
        let p = positions[v];
        match pivot {
            SwayPivot::Stem => (radial(p), p[1]),
            SwayPivot::Base => (p[1], radial(p)),
        }
    };
    let mut best = vec![u32::MAX; positions.len()];
    for (v, &root) in piece.iter().enumerate() {
        let slot = &mut best[root as usize];
        if *slot == u32::MAX || rank(v) < rank(*slot as usize) {
            *slot = v as u32;
        }
    }
    let unorm = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as u8;
    positions
        .iter()
        .zip(&piece)
        .map(|(p, &root)| {
            let q = positions[best[root as usize] as usize];
            let (reach, phase, amplitude) = match pivot {
                SwayPivot::Stem => {
                    let around = (q[2].atan2(q[0]) / std::f32::consts::TAU).rem_euclid(1.0);
                    let u = around * STEM_CELLS_AROUND as f32;
                    let v = q[1] / STEM_CELL_HEIGHT;
                    (
                        radial(*p).sqrt(),
                        value_noise(u, v, 1),
                        value_noise(u, v, 2),
                    )
                }
                SwayPivot::Base => {
                    let h = hash3(q.map(|c| (c + 0.0).to_bits()));
                    ((p[1] - q[1]).max(0.0), unit(h), unit(mix(h ^ 0x9e37_79b9)))
                }
            };
            let amplitude = MIN_PIECE_AMPLITUDE + (1.0 - MIN_PIECE_AMPLITUDE) * amplitude;
            SwayVertex {
                reach,
                piece: [unorm(phase), unorm(amplitude), 0, 0],
            }
        })
        .collect()
}

/// Each vertex's piece, as the lowest index of a vertex at a position in
/// it: vertices at the same position (bit for bit, `-0` as `0`) are
/// one, and a triangle joins its three.
fn pieces(positions: &[[f32; 3]], indices: &[u32]) -> Vec<u32> {
    let n = positions.len();
    // Weld: each vertex to the first vertex at its position.
    let mut order: Vec<([u32; 3], u32)> = positions
        .iter()
        .enumerate()
        .map(|(i, p)| (p.map(|c| (c + 0.0).to_bits()), i as u32))
        .collect();
    order.sort_unstable();
    let mut weld = vec![0u32; n];
    let mut first = 0;
    for k in 0..order.len() {
        if order[k].0 != order[first].0 {
            first = k;
        }
        weld[order[k].1 as usize] = order[first].1;
    }
    drop(order);
    let mut parent: Vec<u32> = (0..n as u32).collect();
    fn find(parent: &mut [u32], mut x: u32) -> u32 {
        while parent[x as usize] != x {
            let up = parent[parent[x as usize] as usize];
            parent[x as usize] = up;
            x = up;
        }
        x
    }
    fn union(parent: &mut [u32], a: u32, b: u32) {
        let (a, b) = (find(parent, a), find(parent, b));
        if a != b {
            // The lower root wins, so the result doesn't depend on order.
            parent[a.max(b) as usize] = a.min(b);
        }
    }
    for (v, &w) in weld.iter().enumerate() {
        union(&mut parent, v as u32, w);
    }
    for tri in indices.as_chunks::<3>().0 {
        if tri.iter().all(|&i| (i as usize) < n) {
            union(&mut parent, tri[0], tri[1]);
            union(&mut parent, tri[0], tri[2]);
        }
    }
    (0..n as u32).map(|v| find(&mut parent, v)).collect()
}

/// A 32-bit integer mix (a murmur3 finalizer).
fn mix(mut h: u32) -> u32 {
    h ^= h >> 16;
    h = h.wrapping_mul(0x85eb_ca6b);
    h ^= h >> 13;
    h = h.wrapping_mul(0xc2b2_ae35);
    h ^ (h >> 16)
}

fn hash3(k: [u32; 3]) -> u32 {
    mix(k[0] ^ mix(k[1] ^ mix(k[2].wrapping_add(0x6a09_e667))))
}

/// `h` as a number in [0, 1).
fn unit(h: u32) -> f32 {
    (h >> 8) as f32 / (1u32 << 24) as f32
}

/// Smooth value noise in [0, 1] at `(u, v)`, wrapping around in `u` every
/// `STEM_CELLS_AROUND` cells (a turn about the stem); `seed` picks one of
/// several independent fields.
fn value_noise(u: f32, v: f32, seed: u32) -> f32 {
    let (iu, iv) = (u.floor(), v.floor());
    let (fu, fv) = (u - iu, v - iv);
    let smooth = |t: f32| t * t * (3.0 - 2.0 * t);
    let (su, sv) = (smooth(fu), smooth(fv));
    let lattice = |du: i32, dv: i32| {
        let a = (iu as i32 + du).rem_euclid(STEM_CELLS_AROUND as i32) as u32;
        let b = (iv as i32 + dv) as u32;
        unit(hash3([a, b, seed]))
    };
    let lo = lattice(0, 0) + (lattice(1, 0) - lattice(0, 0)) * su;
    let hi = lattice(0, 1) + (lattice(1, 1) - lattice(0, 1)) * su;
    lo + (hi - lo) * sv
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A vertical card from `(x0, z0)` at height `y0` out to `(x1, z1)`,
    /// `h` tall: two triangles, its own four vertices.
    fn card(out: &mut (Vec<[f32; 3]>, Vec<u32>), a: [f32; 3], b: [f32; 3], h: f32) {
        let base = out.0.len() as u32;
        out.0
            .extend([a, b, [b[0], b[1] + h, b[2]], [a[0], a[1] + h, a[2]]]);
        out.1
            .extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    #[test]
    fn a_triangle_joined_mesh_is_one_piece_and_separate_cards_are_their_own() {
        let mut mesh = (Vec::new(), Vec::new());
        card(&mut mesh, [0.1, 0.0, 0.0], [1.0, 0.0, 0.0], 0.2);
        card(&mut mesh, [0.0, 0.0, 0.1], [0.0, 0.0, 1.0], 0.2);
        // A third card split at a seam: two quads sharing positions, not
        // indices.
        card(&mut mesh, [-0.1, 0.0, 0.0], [-0.5, 0.0, 0.0], 0.2);
        card(&mut mesh, [-0.5, 0.0, 0.0], [-1.0, 0.0, 0.0], 0.2);
        let piece = pieces(&mesh.0, &mesh.1);
        assert_eq!(&piece[0..4], &[0; 4]);
        assert_eq!(&piece[4..8], &[4; 4]);
        assert!(piece[8..16].iter().all(|&p| p == 8), "{piece:?}");
    }

    #[test]
    fn around_a_stem_a_point_reaches_its_distance_out_and_a_piece_shares_one_phase() {
        let mut mesh = (Vec::new(), Vec::new());
        card(&mut mesh, [0.2, 1.0, 0.0], [2.0, 0.8, 0.0], 0.1);
        card(&mut mesh, [0.0, 1.0, -0.3], [0.0, 1.2, -1.5], 0.1);
        let data = sway_vertices(&mesh.0, &mesh.1, SwayPivot::Stem);
        assert!((data[0].reach - 0.2).abs() < 1e-6);
        assert!((data[1].reach - 2.0).abs() < 1e-6);
        assert!((data[5].reach - 1.5).abs() < 1e-6);
        assert!(data[..4].iter().all(|d| d.piece == data[0].piece));
        assert!(data[4..].iter().all(|d| d.piece == data[4].piece));
        let amplitude = data[0].piece[1] as f32 / 255.0;
        assert!((MIN_PIECE_AMPLITUDE - 0.01..=1.0).contains(&amplitude));
    }

    #[test]
    fn about_their_bases_blades_reach_their_height_above_their_roots() {
        let mut mesh = (Vec::new(), Vec::new());
        card(&mut mesh, [0.0, 0.0, 0.0], [0.05, 0.0, 0.0], 0.3);
        card(&mut mesh, [1.0, 0.2, 1.0], [1.05, 0.2, 1.0], 0.5);
        let data = sway_vertices(&mesh.0, &mesh.1, SwayPivot::Base);
        let reach: Vec<f32> = data.iter().map(|d| d.reach).collect();
        assert_eq!(reach, [0.0, 0.0, 0.3, 0.3, 0.0, 0.0, 0.5, 0.5]);
        assert!(data[..4].iter().all(|d| d.piece == data[0].piece));
        assert_ne!(data[0].piece, data[4].piece);
    }

    #[test]
    fn the_same_mesh_gets_the_same_data() {
        let mut mesh = (Vec::new(), Vec::new());
        for i in 0..50 {
            let a = i as f32 * 0.37;
            card(
                &mut mesh,
                [a.cos() * 0.1, i as f32 * 0.1, a.sin() * 0.1],
                [a.cos() * 1.5, i as f32 * 0.1 - 0.2, a.sin() * 1.5],
                0.05,
            );
        }
        let a = sway_vertices(&mesh.0, &mesh.1, SwayPivot::Stem);
        let b = sway_vertices(&mesh.0, &mesh.1, SwayPivot::Stem);
        assert_eq!(a, b);
        // Neighbouring branches mostly differ, but not wildly.
        let phases: Vec<u8> = a.chunks(4).map(|c| c[0].piece[0]).collect();
        assert!(
            phases.windows(2).filter(|w| w[0] != w[1]).count() > 25,
            "{phases:?}"
        );
    }

    #[test]
    fn value_noise_wraps_around_the_stem_and_stays_in_range() {
        for i in 0..100 {
            let v = i as f32 * 0.173;
            let n = value_noise(0.0, v, 3);
            assert!((0.0..=1.0).contains(&n));
            assert!((value_noise(STEM_CELLS_AROUND as f32 - 1e-4, v, 3) - n).abs() < 1e-2);
        }
    }
}
