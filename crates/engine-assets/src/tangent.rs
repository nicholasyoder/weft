use serde::{Deserialize, Serialize};

use crate::error::AssetError;
use crate::vertex_codec::{self as codec, Reader, Writer, OCT_BITS};

/// Per-vertex tangent data, vertex-index-aligned to a `MeshData`'s
/// `positions` — same convention `SkinData` already uses. Stored as a
/// separate content-addressed asset (not folded into `MeshData`) so meshes
/// without a normal map never pay for it and their content hash never
/// changes (see ADR-0015's precedent, `visual-realism-plan.md` Phase 3).
/// `xyz` is the tangent direction, `w` its handedness sign (`+1.0`/`-1.0`)
/// used to derive the bitangent as `cross(normal, tangent) * w`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TangentData {
    pub tangents: Vec<[f32; 4]>,
}

/// The first bytes of stored tangents (ADR-0084); before it they were a
/// `bincode` `TangentData`, whose first 8 bytes are a count.
const MAGIC: &[u8; 8] = b"wefttan1";

/// Encodes `data` for the store (ADR-0084): each direction as a 12-bit
/// octahedral pair (at most 0.07° off) and its handedness as a bit, through
/// meshoptimizer's vertex codec, then zstd. Deterministic; `decode` gives
/// back [`quantize`]`(data)`, and encoding that gives the same bytes.
pub fn encode(data: &TangentData) -> Result<Vec<u8>, AssetError> {
    (|| {
        let stored = data
            .tangents
            .iter()
            .map(|t| {
                if t.iter().any(|c| !c.is_finite()) {
                    return Err(format!("tangent {t:?} isn't finite"));
                }
                Ok(pack(t))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut w = Writer::default();
        w.u32(stored.len() as u32);
        w.u8(OCT_BITS as u8);
        w.block(&codec::encode_vertices(&stored)?);
        codec::seal(MAGIC, &w.0)
    })()
    .map_err(AssetError::TangentEncodeFailed)
}

/// A tangent as the vertex codec sees it: the octahedral pair, the second
/// shifted up a bit to hold the handedness (set for -1).
fn pack(t: &[f32; 4]) -> [i16; 2] {
    let [x, y] = codec::oct_encode([t[0], t[1], t[2]], OCT_BITS);
    [x, (y << 1) | i16::from(t[3] < 0.0)]
}

fn unpack(q: [i16; 2], bits: u32) -> [f32; 4] {
    let [x, y, z] = codec::oct_decode([q[0], q[1] >> 1], bits);
    [x, y, z, if q[1] & 1 == 1 { -1.0 } else { 1.0 }]
}

/// Decodes stored tangents: the quantized form `encode` writes, or the
/// plain `f32` form stored before it (ADR-0084).
pub fn decode(bytes: &[u8]) -> Result<TangentData, AssetError> {
    let fail = AssetError::TangentDecodeFailed;
    match codec::unseal(MAGIC, bytes) {
        Some(payload) => {
            let payload = payload.map_err(fail)?;
            (|| {
                let mut r = Reader::new(&payload);
                let n = r.u32()? as usize;
                let bits = u32::from(r.u8()?);
                if !(2..=14).contains(&bits) {
                    return Err(format!("{bits}-bit tangents aren't a stored format"));
                }
                let stored: Vec<[i16; 2]> = codec::decode_vertices(n, r.block()?)?;
                r.finish()?;
                Ok(TangentData {
                    tangents: stored.into_iter().map(|q| unpack(q, bits)).collect(),
                })
            })()
            .map_err(fail)
        }
        None => bincode::deserialize(bytes).map_err(|e| fail(e.to_string())),
    }
}

/// `tangents` as the store keeps them: what `decode(encode(..))` gives.
pub fn quantize(tangents: &[[f32; 4]]) -> Vec<[f32; 4]> {
    tangents.iter().map(|t| unpack(pack(t), OCT_BITS)).collect()
}

/// Generates per-vertex tangents for a triangle mesh via the standard
/// Lengyel per-triangle accumulation: each triangle's tangent/bitangent
/// (derived from its edge vectors and UV deltas) is accumulated onto its 3
/// vertices, then each vertex's accumulated tangent is Gram-Schmidt
/// orthogonalized against its normal, with the handedness sign recovered
/// from the accumulated bitangent.
///
/// Never panics or produces NaN: a triangle with (near-)zero UV area
/// contributes nothing (rather than dividing by ~zero), and a vertex whose
/// accumulated tangent is (near-)zero (isolated, or every incident
/// triangle was degenerate) falls back to an arbitrary unit vector
/// orthogonal to its normal instead of normalizing a zero vector.
pub fn generate(
    positions: &[[f32; 3]],
    normals: &[[f32; 3]],
    uvs: &[[f32; 2]],
    indices: &[u32],
) -> Vec<[f32; 4]> {
    use glam::Vec3;

    const EPSILON: f32 = 1e-8;

    let mut tan_accum = vec![Vec3::ZERO; positions.len()];
    let mut bitan_accum = vec![Vec3::ZERO; positions.len()];

    for tri in indices.as_chunks::<3>().0 {
        let (i0, i1, i2) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
        let p0 = Vec3::from(positions[i0]);
        let p1 = Vec3::from(positions[i1]);
        let p2 = Vec3::from(positions[i2]);
        let [u0, v0] = uvs[i0];
        let [u1, v1] = uvs[i1];
        let [u2, v2] = uvs[i2];

        let e1 = p1 - p0;
        let e2 = p2 - p0;
        let (du1, dv1) = (u1 - u0, v1 - v0);
        let (du2, dv2) = (u2 - u0, v2 - v0);

        let f = du1 * dv2 - du2 * dv1;
        if f.abs() < EPSILON {
            continue; // degenerate UV area — no contribution from this triangle
        }
        let r = 1.0 / f;
        let tangent = (e1 * dv2 - e2 * dv1) * r;
        let bitangent = (e2 * du1 - e1 * du2) * r;

        for i in [i0, i1, i2] {
            tan_accum[i] += tangent;
            bitan_accum[i] += bitangent;
        }
    }

    (0..positions.len())
        .map(|i| {
            let n = Vec3::from(normals[i]);
            let t = tan_accum[i];
            let orthogonal = t - n * n.dot(t);
            let tangent = if orthogonal.length_squared() < EPSILON {
                arbitrary_orthogonal(n)
            } else {
                orthogonal.normalize()
            };
            let handedness = if n.cross(tangent).dot(bitan_accum[i]) < 0.0 {
                -1.0
            } else {
                1.0
            };
            [tangent.x, tangent.y, tangent.z, handedness]
        })
        .collect()
}

/// An arbitrary unit vector orthogonal to `n` — used internally by
/// `generate` when a vertex's accumulated tangent degenerates to
/// (near-)zero, and exposed for the same reason a caller with no tangent
/// data at all needs a per-vertex fallback (see `engine_render::mesh`'s
/// `from_asset`/`from_skinned_asset`): a single hardcoded fallback
/// direction like `(1,0,0)` can end up exactly parallel to a real vertex
/// normal (an axis-aligned box face, say), degenerating the shader's own
/// Gram-Schmidt step to a zero-length/NaN tangent — deriving the fallback
/// from the actual normal avoids that regardless of mesh orientation.
pub fn arbitrary_orthogonal(n: glam::Vec3) -> glam::Vec3 {
    let helper = if n.x.abs() < 0.9 {
        glam::Vec3::X
    } else {
        glam::Vec3::Y
    };
    helper.cross(n).normalize()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_is_deterministic() {
        let data = TangentData {
            tangents: vec![[1.0, 0.0, 0.0, 1.0], [0.0, 0.0, 1.0, -1.0]],
        };
        let a = encode(&data).unwrap();
        let b = encode(&data).unwrap();
        assert_eq!(a, b);
        assert_eq!(decode(&a).unwrap(), data);
    }

    #[test]
    fn round_trips_within_its_error_keeping_handedness() {
        let tangents: Vec<[f32; 4]> = (0..500)
            .map(|i| {
                let a = i as f32 * 0.731;
                let v = glam::Vec3::new(a.cos(), (a * 1.7).sin(), a.sin() * 0.3).normalize();
                [v.x, v.y, v.z, if i % 3 == 0 { -1.0 } else { 1.0 }]
            })
            .collect();
        let data = TangentData {
            tangents: tangents.clone(),
        };
        let bytes = encode(&data).unwrap();
        let back = decode(&bytes).unwrap().tangents;
        assert_eq!(back, quantize(&tangents));
        for (t, b) in tangents.iter().zip(&back) {
            assert_eq!(t[3], b[3]);
            let dot: f32 = (0..3).map(|c| t[c] * b[c]).sum();
            assert!(dot.min(1.0).acos().to_degrees() < 0.07, "{t:?} {b:?}");
        }
        assert_eq!(
            encode(&TangentData { tangents: back }).unwrap(),
            bytes,
            "stored again, the same bytes"
        );
    }

    #[test]
    fn tangents_stored_before_adr_0084_still_decode() {
        let data = TangentData {
            tangents: vec![[0.6, 0.8, 0.0, -1.0], [0.0, 0.0, 1.0, 1.0]],
        };
        let old = bincode::serialize(&data).unwrap();
        assert_eq!(decode(&old).unwrap(), data);
    }

    /// A single triangle in the XY plane, normal +Z, UVs increasing along
    /// +X and +Y — the tangent (which follows increasing U) must point
    /// along +X.
    #[test]
    fn generate_produces_the_expected_tangent_for_a_simple_triangle() {
        let positions = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        let normals = [[0.0, 0.0, 1.0]; 3];
        let uvs = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];
        let indices = [0u32, 1, 2];

        let tangents = generate(&positions, &normals, &uvs, &indices);
        assert_eq!(tangents.len(), 3);
        for t in tangents {
            assert!(
                (t[0] - 1.0).abs() < 1e-5,
                "expected tangent along +X: {t:?}"
            );
            assert!(t[1].abs() < 1e-5);
            assert!(t[2].abs() < 1e-5);
        }
    }

    /// A triangle whose 3 UVs are identical (zero UV area) must not panic
    /// or produce NaN — every vertex falls back to `arbitrary_orthogonal`.
    #[test]
    fn generate_handles_a_degenerate_zero_uv_area_triangle_without_nan_or_panic() {
        let positions = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        let normals = [[0.0, 0.0, 1.0]; 3];
        let uvs = [[0.5, 0.5]; 3];
        let indices = [0u32, 1, 2];

        let tangents = generate(&positions, &normals, &uvs, &indices);
        assert_eq!(tangents.len(), 3);
        for t in tangents {
            for c in t {
                assert!(c.is_finite(), "expected finite tangent component: {t:?}");
            }
            let len_sq = t[0] * t[0] + t[1] * t[1] + t[2] * t[2];
            assert!((len_sq - 1.0).abs() < 1e-4, "expected unit tangent: {t:?}");
        }
    }
}
