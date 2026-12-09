use serde::{Deserialize, Serialize};

use crate::error::AssetError;
use crate::vertex_codec::{self as codec, Reader, Writer, OCT_BITS};

/// Plain mesh data, deliberately free of any wgpu/bytemuck types — this
/// crate stays renderer-agnostic; `engine-render` depends on it, not the
/// reverse.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeshData {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
}

/// The first bytes of a stored mesh (ADR-0084). A mesh stored before it
/// is a `bincode` `MeshData`, whose first 8 bytes are its vertex count:
/// these, as a count, are over 10^18.
const MAGIC: &[u8; 8] = b"weftmsh1";

/// Encodes `data` for the store (ADR-0084): positions on a power-of-two
/// grid of at least 2^16 steps across the mesh (each moves at most
/// 1/131,072 of the mesh's longest side), UVs on a grid of 2^-15, normals
/// as 12-bit octahedral pairs (at most 0.07° off), through meshoptimizer's
/// vertex and index codecs, then zstd. Deterministic, so the same mesh
/// always stores under the same hash; `decode` gives back
/// [`quantize`]`(data)`, and encoding that gives the same bytes.
pub fn encode(data: &MeshData) -> Result<Vec<u8>, AssetError> {
    encode_inner(data).map_err(AssetError::MeshEncodeFailed)
}

fn encode_inner(data: &MeshData) -> Result<Vec<u8>, String> {
    let n = data.positions.len();
    if data.normals.len() != n || data.uvs.len() != n {
        return Err(format!(
            "{n} positions, {} normals and {} UVs: a vertex needs one of each",
            data.normals.len(),
            data.uvs.len()
        ));
    }
    if let Some(i) = data.indices.iter().find(|&&i| i as usize >= n) {
        return Err(format!("index {i} is past the {n} vertices"));
    }
    if let Some(v) = data
        .normals
        .iter()
        .find(|v| v.iter().any(|c| !c.is_finite()))
    {
        return Err(format!("normal {v:?} isn't finite"));
    }
    let (position_grid, positions) =
        codec::quantize(&data.positions, "position", codec::position_exp)?;
    let (uv_grid, uvs) = codec::quantize(&data.uvs, "UV", codec::uv_exp)?;
    let vertices: Vec<StoredVertex> = (0..n)
        .map(|i| StoredVertex {
            position: positions[i],
            uv: uvs[i],
            normal: codec::oct_encode(data.normals[i], OCT_BITS),
        })
        .collect();

    let mut w = Writer::default();
    w.u32(n as u32);
    w.u32(data.indices.len() as u32);
    w.u8(OCT_BITS as u8);
    w.grid(&position_grid);
    w.grid(&uv_grid);
    w.block(&codec::encode_vertices(&vertices)?);
    let (sequence, indices) = encode_indices(&data.indices, n)?;
    w.u8(u8::from(sequence));
    w.block(&indices);
    codec::seal(MAGIC, &w.0)
}

/// The index codec takes triangle lists, and may start a triangle at
/// another of its corners (its winding kept); anything that isn't
/// triangles (a test's line, say) goes as a plain sequence, as it is.
fn encode_indices(indices: &[u32], vertices: usize) -> Result<(bool, Vec<u8>), String> {
    let sequence = !indices.len().is_multiple_of(3);
    let bytes = match sequence {
        false => meshopt::encode_index_buffer(indices, vertices),
        true => meshopt::encode_index_sequence(indices, vertices),
    };
    Ok((sequence, bytes.map_err(|e| e.to_string())?))
}

fn decode_indices(sequence: bool, bytes: &[u8], count: usize) -> Result<Vec<u32>, String> {
    // Either codec takes at least a byte for every 3 indices.
    if count > (bytes.len() + 64) * 4 {
        return Err(format!("{count} indices can't be in {} bytes", bytes.len()));
    }
    match sequence {
        false => meshopt::decode_index_buffer(bytes, count),
        true => meshopt::decode_index_sequence(bytes, count),
    }
    .map_err(|e| e.to_string())
}

/// One vertex as the vertex codec sees it: 24 bytes, grid steps and an
/// octahedral normal.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct StoredVertex {
    position: [u32; 3],
    uv: [u32; 2],
    normal: [i16; 2],
}

/// Decodes a stored mesh: the quantized form `encode` writes, or the plain
/// `f32` form stored before it (ADR-0084), which still loads as it was.
pub fn decode(bytes: &[u8]) -> Result<MeshData, AssetError> {
    match codec::unseal(MAGIC, bytes) {
        Some(payload) => payload
            .and_then(|p| decode_payload(&p))
            .map_err(AssetError::MeshDecodeFailed),
        None => {
            bincode::deserialize(bytes).map_err(|e| AssetError::MeshDecodeFailed(e.to_string()))
        }
    }
}

fn decode_payload(payload: &[u8]) -> Result<MeshData, String> {
    let mut r = Reader::new(payload);
    let n = r.u32()? as usize;
    let index_count = r.u32()? as usize;
    let bits = u32::from(r.u8()?);
    if !(2..=16).contains(&bits) {
        return Err(format!("{bits}-bit normals aren't a stored format"));
    }
    let position_grid = r.grid::<3>()?;
    let uv_grid = r.grid::<2>()?;
    let vertices: Vec<StoredVertex> = codec::decode_vertices(n, r.block()?)?;
    let sequence = r.u8()? != 0;
    let index_bytes = r.block()?;
    r.finish()?;
    let indices = decode_indices(sequence, index_bytes, index_count)?;
    if let Some(i) = indices.iter().find(|&&i| i as usize >= n) {
        return Err(format!("index {i} is past the {n} vertices"));
    }
    Ok(MeshData {
        positions: vertices
            .iter()
            .map(|v| position_grid.value(v.position))
            .collect(),
        normals: vertices
            .iter()
            .map(|v| codec::oct_decode(v.normal, bits))
            .collect(),
        uvs: vertices.iter().map(|v| uv_grid.value(v.uv)).collect(),
        indices,
    })
}

/// `data` as the store keeps it: what `decode(encode(data))` gives,
/// without the codecs. The importer quantizes a mesh first, so its
/// tangents, bounds, levels and impostors are made from the mesh that's
/// drawn.
pub fn quantize(data: &MeshData) -> Result<MeshData, AssetError> {
    let fail = AssetError::MeshEncodeFailed;
    if let Some(v) = data
        .normals
        .iter()
        .find(|v| v.iter().any(|c| !c.is_finite()))
    {
        return Err(fail(format!("normal {v:?} isn't finite")));
    }
    let (pg, positions) =
        codec::quantize(&data.positions, "position", codec::position_exp).map_err(fail)?;
    let (ug, uvs) = codec::quantize(&data.uvs, "UV", codec::uv_exp).map_err(fail)?;
    Ok(MeshData {
        positions: positions.iter().map(|q| pg.value(*q)).collect(),
        normals: data
            .normals
            .iter()
            .map(|n| codec::oct_decode(codec::oct_encode(*n, OCT_BITS), OCT_BITS))
            .collect(),
        uvs: uvs.iter().map(|q| ug.value(*q)).collect(),
        indices: (|| {
            let (sequence, bytes) = encode_indices(&data.indices, data.positions.len())?;
            decode_indices(sequence, &bytes, data.indices.len())
        })()
        .map_err(fail)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> MeshData {
        let mut positions = Vec::new();
        let mut normals = Vec::new();
        let mut uvs = Vec::new();
        let mut indices = Vec::new();
        for i in 0..40u32 {
            let a = i as f32 * 0.37;
            positions.push([a.cos() * 2.3, i as f32 * 0.21 - 1.0, a.sin() * 2.3]);
            normals.push([a.cos(), 0.0, a.sin()]);
            uvs.push([i as f32 / 39.0, (a * 3.0).fract() * 4.0 - 1.5]);
            if i >= 2 {
                indices.extend_from_slice(&[i - 2, i - 1, i]);
            }
        }
        MeshData {
            positions,
            normals,
            uvs,
            indices,
        }
    }

    #[test]
    fn round_trips_within_its_error_and_is_deterministic() {
        let data = sample();
        let a = encode(&data).unwrap();
        assert_eq!(a, encode(&data).unwrap());
        assert!(a.starts_with(MAGIC));
        let d = decode(&a).unwrap();
        assert_eq!(d, quantize(&data).unwrap());
        // Each triangle is the same, maybe started at another corner.
        for (t, s) in d.indices.chunks(3).zip(data.indices.chunks(3)) {
            let turns = [[t[0], t[1], t[2]], [t[1], t[2], t[0]], [t[2], t[0], t[1]]];
            assert!(turns.contains(&[s[0], s[1], s[2]]), "{t:?} {s:?}");
        }
        for i in 0..data.positions.len() {
            for c in 0..3 {
                // 2^16 steps or more across the 8.2 m extent.
                assert!((d.positions[i][c] - data.positions[i][c]).abs() <= 8.2 / 131_072.0);
            }
            for c in 0..2 {
                assert!((d.uvs[i][c] - data.uvs[i][c]).abs() <= 1.0 / 65_536.0);
            }
            let dot: f32 = (0..3).map(|c| d.normals[i][c] * data.normals[i][c]).sum();
            assert!(dot.min(1.0).acos().to_degrees() < 0.07);
        }
        // Stored again, the decoded mesh is the same bytes.
        assert_eq!(encode(&d).unwrap(), a);
    }

    #[test]
    fn a_mesh_stored_before_adr_0084_still_decodes() {
        let data = sample();
        let old = bincode::serialize(&data).unwrap();
        assert_eq!(decode(&old).unwrap(), data);
    }

    #[test]
    fn non_triangle_indices_and_empty_meshes_round_trip() {
        let line = MeshData {
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]],
            normals: vec![[0.0, 1.0, 0.0], [0.0, 1.0, 0.0]],
            uvs: vec![[0.0, 0.0], [1.0, 0.0]],
            indices: vec![0, 1],
        };
        assert_eq!(decode(&encode(&line).unwrap()).unwrap(), line);
        let empty = MeshData {
            positions: vec![],
            normals: vec![],
            uvs: vec![],
            indices: vec![],
        };
        assert_eq!(decode(&encode(&empty).unwrap()).unwrap(), empty);
    }

    #[test]
    fn bad_meshes_fail_to_encode_and_corrupt_blobs_to_decode() {
        let mut data = sample();
        data.indices.push(400);
        assert_eq!(encode(&data).unwrap_err().code(), "ASSET_ENCODE_ERROR");
        let mut data = sample();
        data.positions[3][1] = f32::NAN;
        assert!(encode(&data)
            .unwrap_err()
            .to_string()
            .contains("isn't finite"));
        let bytes = encode(&sample()).unwrap();
        for cut in [8, 12, 20, bytes.len() - 1] {
            assert_eq!(
                decode(&bytes[..cut]).unwrap_err().code(),
                "ASSET_ENCODE_ERROR"
            );
        }
    }
}
