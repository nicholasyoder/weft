//! Cards modelled on both sides, in a material that is double-sided too
//! (ADR-0104). Each triangle then has a twin at the same three positions,
//! wound the other way, and both are drawn from either side at one depth:
//! which of the two a pixel shows is chance, and the one facing away is
//! lit by its own normal turned round. Where the file's normals on the
//! hidden side are wrong, that is a dark band. One of each pair is enough,
//! since a double-sided material lights both its sides.

use std::collections::HashMap;

use glam::Vec3;

/// How far apart twins' UVs may be, at any corner: a texel of a 64-texel
/// texture. Farther, the back shows another picture, and both stay.
const UV_TOLERANCE: f32 = 1.0 / 64.0;

/// Agreements this close count as equal, and the earlier side is kept.
const TIE: f32 = 1e-3;

/// A mesh without its twins.
pub(crate) struct Untwinned {
    /// The triangles kept, in their order, over the vertices kept.
    pub indices: Vec<u32>,
    /// The old index of each vertex kept, ascending.
    pub vertices: Vec<u32>,
    /// How many triangles were dropped.
    pub dropped: usize,
}

impl Untwinned {
    /// `attribute` (one value per vertex) for the vertices kept.
    pub fn keep<T: Copy>(&self, attribute: &[T]) -> Vec<T> {
        self.vertices
            .iter()
            .map(|&v| attribute[v as usize])
            .collect()
    }
}

/// Finds every pair of triangles at the same three positions (exactly),
/// wound opposite ways, with the same UVs, and drops one of each: the one
/// on the side whose normals agree less with its faces. A side is
/// everything joined by shared vertices, so a card is kept whole. `None`
/// when the mesh has no twins, and so stays as it is.
pub(crate) fn drop_twins(
    positions: &[[f32; 3]],
    normals: &[[f32; 3]],
    uvs: &[[f32; 2]],
    indices: &[u32],
) -> Option<Untwinned> {
    let triangles = indices.as_chunks::<3>().0;
    let pairs = twin_pairs(positions, uvs, triangles);
    if pairs.is_empty() {
        return None;
    }

    let sides = Sides::of(positions.len(), triangles);
    // How much better the first side's normals agree with its faces than
    // the second's, over every pair the two sides make.
    let mut lead: HashMap<(u32, u32), f32> = HashMap::new();
    let agreement = |t: u32| {
        let corners = triangles[t as usize];
        let [a, b, c] = corners.map(|v| Vec3::from(positions[v as usize]));
        let face = (b - a).cross(c - a).normalize_or_zero();
        corners
            .iter()
            .map(|&v| face.dot(Vec3::from(normals[v as usize])))
            .sum::<f32>()
            / 3.0
    };
    let measured: Vec<_> = pairs
        .iter()
        .map(|&(first, second)| {
            let key = (
                sides.of_triangle(triangles, first),
                sides.of_triangle(triangles, second),
            );
            let by = agreement(first) - agreement(second);
            if key.0 < key.1 {
                *lead.entry(key).or_default() += by;
            } else if key.0 > key.1 {
                *lead.entry((key.1, key.0)).or_default() -= by;
            }
            (first, second, key, by)
        })
        .collect();
    let mut drop = vec![false; triangles.len()];
    for (first, second, key, by) in measured {
        // How far `first` leads: its side, or itself where the two are of
        // one side (they share vertices).
        let by = match key.0.cmp(&key.1) {
            std::cmp::Ordering::Less => lead[&key],
            std::cmp::Ordering::Greater => -lead[&(key.1, key.0)],
            std::cmp::Ordering::Equal => by,
        };
        // Even: the side that comes first in the file (a side is named by
        // its first vertex).
        let keep_first = match by.abs() <= TIE {
            true => key.0 <= key.1,
            false => by > 0.0,
        };
        drop[if keep_first { second } else { first } as usize] = true;
    }

    let kept = || {
        triangles
            .iter()
            .zip(&drop)
            .filter(|(_, &dropped)| !dropped)
            .flat_map(|(t, _)| *t)
    };
    let mut new_index = vec![u32::MAX; positions.len()];
    for v in kept() {
        new_index[v as usize] = 0;
    }
    let mut vertices = Vec::new();
    for (old, new) in new_index.iter_mut().enumerate() {
        if *new == 0 {
            *new = vertices.len() as u32;
            vertices.push(old as u32);
        }
    }
    Some(Untwinned {
        indices: kept().map(|v| new_index[v as usize]).collect(),
        vertices,
        dropped: pairs.len(),
    })
}

/// Every twin pair, the earlier triangle first, each triangle in at most
/// one pair.
fn twin_pairs(positions: &[[f32; 3]], uvs: &[[f32; 2]], triangles: &[[u32; 3]]) -> Vec<(u32, u32)> {
    // A position's exact bits, the two zeros as one.
    let bits = |v: u32| positions[v as usize].map(|x| (x + 0.0).to_bits());
    // Triangles by a hash of their positions in any order, so that a mesh
    // of millions costs one sort.
    let mut by_place: Vec<(u64, u32)> = triangles
        .iter()
        .enumerate()
        .filter_map(|(t, corners)| {
            let [a, b, c] = corners.map(bits);
            // One with no area has no sides.
            (a != b && b != c && c != a).then(|| {
                let place = hash(a).wrapping_add(hash(b)).wrapping_add(hash(c));
                (place, t as u32)
            })
        })
        .collect();
    by_place.sort_unstable();

    let twins = |first: u32, second: u32| {
        let (a, b) = (triangles[first as usize], triangles[second as usize]);
        // `b` read backwards from each of its corners.
        (0..3).any(|k| {
            let back = [b[k], b[(k + 2) % 3], b[(k + 1) % 3]];
            a.iter().zip(back).all(|(&v, w)| {
                let (p, q) = (uvs[v as usize], uvs[w as usize]);
                bits(v) == bits(w) && (0..2).all(|i| (p[i] - q[i]).abs() <= UV_TOLERANCE)
            })
        })
    };
    let mut pairs = Vec::new();
    for group in by_place.chunk_by(|a, b| a.0 == b.0) {
        let mut paired = vec![false; group.len()];
        for i in 0..group.len() {
            if paired[i] {
                continue;
            }
            let other = (i + 1..group.len()).find(|&j| !paired[j] && twins(group[i].1, group[j].1));
            if let Some(j) = other {
                paired[j] = true;
                pairs.push((group[i].1, group[j].1));
            }
        }
    }
    pairs.sort_unstable();
    pairs
}

/// A position's hash (SplitMix64's mixing).
fn hash(bits: [u32; 3]) -> u64 {
    bits.iter().fold(0x9e37_79b9_7f4a_7c15, |h, &b| {
        let mut x = (h ^ u64::from(b)).wrapping_add(0x9e37_79b9_7f4a_7c15);
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^ (x >> 31)
    })
}

/// The mesh's vertices, grouped by the triangles that join them. A group
/// goes by its first vertex.
struct Sides(Vec<u32>);

impl Sides {
    fn of(vertices: usize, triangles: &[[u32; 3]]) -> Self {
        let mut sides = Self((0..vertices as u32).collect());
        for &[a, b, c] in triangles {
            for (x, y) in [(a, b), (b, c)] {
                let (x, y) = (sides.first(x), sides.first(y));
                let (low, high) = (x.min(y), x.max(y));
                sides.0[high as usize] = low;
            }
        }
        for v in 0..vertices as u32 {
            sides.0[v as usize] = sides.first(v);
        }
        sides
    }

    fn first(&mut self, mut v: u32) -> u32 {
        while self.0[v as usize] != v {
            let up = self.0[self.0[v as usize] as usize];
            self.0[v as usize] = up;
            v = up;
        }
        v
    }

    fn of_triangle(&self, triangles: &[[u32; 3]], t: u32) -> u32 {
        self.0[triangles[t as usize][0] as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A two-triangle card in the z = 0 plane facing +Z, its corners' normals
    /// `normal`, appended to the mesh; `back` winds it the other way.
    #[derive(Default)]
    struct Cards {
        positions: Vec<[f32; 3]>,
        normals: Vec<[f32; 3]>,
        uvs: Vec<[f32; 2]>,
        indices: Vec<u32>,
    }

    impl Cards {
        fn card(mut self, x: f32, back: bool, normals: [[f32; 3]; 4], uv: f32) -> Self {
            let base = self.positions.len() as u32;
            for (i, (u, v)) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]
                .into_iter()
                .enumerate()
            {
                self.positions.push([x + u, v, 0.0]);
                self.normals.push(normals[i]);
                self.uvs.push([u + uv, v]);
            }
            let order = match back {
                false => [0, 1, 2, 0, 2, 3],
                true => [2, 1, 0, 3, 2, 0],
            };
            self.indices.extend(order.map(|i| base + i));
            self
        }

        fn drop_twins(&self) -> Option<Untwinned> {
            drop_twins(&self.positions, &self.normals, &self.uvs, &self.indices)
        }
    }

    const OUT: [[f32; 3]; 4] = [[0.0, 0.0, 1.0]; 4];
    const IN: [[f32; 3]; 4] = [[0.0, 0.0, -1.0]; 4];

    #[test]
    fn a_card_without_a_twin_is_left_alone() {
        let cards = Cards::default()
            .card(0.0, false, OUT, 0.0)
            .card(3.0, true, IN, 0.0);
        assert!(cards.drop_twins().is_none());
        // Twice the same way round isn't a twin either.
        let cards = Cards::default()
            .card(0.0, false, OUT, 0.0)
            .card(0.0, false, OUT, 0.0);
        assert!(cards.drop_twins().is_none());
    }

    #[test]
    fn the_side_whose_normals_face_its_way_stays() {
        // The back's normals point out of the front: wrong for it.
        for wrong_first in [false, true] {
            let cards = match wrong_first {
                false => Cards::default()
                    .card(0.0, false, OUT, 0.0)
                    .card(0.0, true, OUT, 0.0),
                true => Cards::default()
                    .card(0.0, true, OUT, 0.0)
                    .card(0.0, false, OUT, 0.0),
            };
            let kept = cards.drop_twins().unwrap();
            assert_eq!(kept.dropped, 2);
            assert_eq!(kept.indices, [0, 1, 2, 0, 2, 3]);
            let first = if wrong_first { 4 } else { 0 };
            assert_eq!(kept.vertices, [first, first + 1, first + 2, first + 3]);
        }
        // Both right: the earlier one.
        let cards = Cards::default()
            .card(0.0, true, IN, 0.0)
            .card(0.0, false, OUT, 0.0);
        assert_eq!(cards.drop_twins().unwrap().vertices, [0, 1, 2, 3]);
    }

    #[test]
    fn a_card_is_kept_whole() {
        // The back wins one of its triangles by a little (vertex 3's
        // normal), and loses the card.
        let tilted = Vec3::new(0.0, 0.8, 0.6).to_array();
        let front = [OUT[0], OUT[1], OUT[2], tilted];
        let cards = Cards::default().card(0.0, false, front, 0.0).card(
            0.0,
            true,
            [IN[0], tilted, IN[2], IN[3]],
            0.0,
        );
        assert_eq!(cards.drop_twins().unwrap().vertices, [0, 1, 2, 3]);
    }

    #[test]
    fn a_back_with_its_own_picture_stays() {
        let same = |uv| {
            Cards::default()
                .card(0.0, false, OUT, 0.0)
                .card(0.0, true, IN, uv)
                .drop_twins()
                .is_some()
        };
        assert!(same(0.01));
        assert!(!same(0.5));
    }

    #[test]
    fn twins_that_share_their_vertices_leave_one() {
        let mut cards = Cards::default().card(0.0, false, OUT, 0.0);
        cards.indices.splice(0..0, [2, 1, 0]);
        let kept = cards.drop_twins().unwrap();
        assert_eq!(kept.dropped, 1);
        assert_eq!(kept.indices, [0, 1, 2, 0, 2, 3]);
    }

    #[test]
    fn a_triangle_with_no_area_is_left_alone() {
        let flat = Cards {
            positions: vec![[0.0; 3], [0.0; 3], [1.0, 0.0, 0.0]],
            normals: vec![[0.0, 1.0, 0.0]; 3],
            uvs: vec![[0.0; 2]; 3],
            indices: vec![0, 1, 2, 2, 1, 0],
        };
        assert!(flat.drop_twins().is_none());
    }
}
