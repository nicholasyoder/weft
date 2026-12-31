//! Levels of detail for skinned meshes (ADR-0102), on `figure.glb` (a
//! body, a head and hair cards on one skeleton, `generate_figure.py`):
//! each level carries its own joints and weights, valid and summing to
//! one; the parts switch together and stay closed where they meet; posed,
//! a level stays near the mesh; and the same file gives the same hashes.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use engine_assets::mesh::MeshData;
use engine_assets::skin::SkinData;
use engine_assets::{
    import_gltf_with, lod, mesh, skeleton, skin, AssetStore, GltfImportOptions, ImportedAsset,
};
use glam::{Mat4, Quat, Vec3};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        Self(std::env::temp_dir().join(format!(
            "engine-assets-skinned-lod-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        )))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn import(store: &AssetStore, lod: bool) -> ImportedAsset {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/figure.glb");
    let options = GltfImportOptions {
        lod,
        ..Default::default()
    };
    import_gltf_with(&path, store, options).unwrap()
}

fn load(store: &AssetStore, mesh_hash: &str, skin_hash: &Option<String>) -> (MeshData, SkinData) {
    let skin_hash = skin_hash.as_ref().expect("a skinned mesh's skin");
    (
        mesh::decode(&store.get(mesh_hash).unwrap()).unwrap(),
        skin::decode(&store.get(skin_hash).unwrap()).unwrap(),
    )
}

#[test]
fn every_level_has_valid_joints_and_weights_that_sum_to_one() {
    let scratch = Scratch::new();
    let store = AssetStore::new(&scratch.0);
    let imported = import(&store, true);
    let joints = imported.joints.len();
    let mut levels = 0;
    for part in &imported.parts {
        let (full, full_skin) = load(&store, &part.mesh_hash, &part.skin_hash);
        for level in &part.lods {
            levels += 1;
            let (m, s) = load(&store, &level.mesh_hash, &level.skin_hash);
            assert_eq!(s.joints.len(), m.positions.len(), "{}", part.name);
            assert_eq!(s.weights.len(), m.positions.len(), "{}", part.name);
            for (j, w) in s.joints.iter().zip(&s.weights) {
                assert!(j.iter().all(|&j| (j as usize) < joints), "{j:?}");
                assert!(w.iter().all(|w| (0.0..=1.0).contains(w)), "{w:?}");
                assert!((w.iter().sum::<f32>() - 1.0).abs() < 1e-6, "{w:?}");
            }
            // Each vertex is one of the mesh's (to the stored grid, which
            // is the mesh's own only when their extents match), with its
            // influences.
            for (v, p) in m.positions.iter().enumerate() {
                let near = full
                    .positions
                    .iter()
                    .enumerate()
                    .filter(|(_, q)| Vec3::from(**q).distance(Vec3::from(*p)) < 1e-4);
                let same = near.into_iter().any(|(f, _)| {
                    full_skin.joints[f] == s.joints[v]
                        && full_skin.weights[f]
                            .iter()
                            .zip(s.weights[v])
                            .all(|(a, b)| (a - b).abs() < 1e-6)
                });
                assert!(same, "{}: vertex {v} isn't one of the mesh's", part.name);
            }
        }
    }
    assert!(levels >= 4, "only {levels} levels to check");
}

#[test]
fn a_level_scales_weights_that_dont_sum_to_one() {
    // A grid with every weight halved.
    let n = 12u32;
    let mut grid = MeshData {
        positions: vec![],
        normals: vec![],
        uvs: vec![],
        indices: vec![],
    };
    for y in 0..=n {
        for x in 0..=n {
            grid.positions.push([x as f32, y as f32, 0.0]);
            grid.normals.push([0.0, 0.0, 1.0]);
            grid.uvs.push([x as f32, y as f32]);
            if x < n && y < n {
                let a = y * (n + 1) + x;
                grid.indices
                    .extend([a, a + 1, a + n + 1, a + 1, a + n + 2, a + n + 1]);
            }
        }
    }
    let count = grid.positions.len();
    let halved = SkinData {
        joints: vec![[3, 1, 0, 0]; count],
        weights: vec![[0.35, 0.15, 0.0, 0.0]; count],
    };
    let levels = engine_assets::lod::generate_skinned(
        &grid,
        None,
        engine_assets::lod::Skinning {
            skin: &halved,
            joints: &[[0.0; 3]; 4],
            locked: &vec![false; count],
        },
    );
    assert!(!levels.is_empty());
    for level in &levels {
        let skin = level.skin.as_ref().unwrap();
        assert!(skin.joints.iter().all(|j| *j == [3, 1, 0, 0]));
        for w in &skin.weights {
            assert!((w[0] - 0.7).abs() < 1e-6 && (w[1] - 0.3).abs() < 1e-6);
        }
    }
}

#[test]
fn a_characters_parts_switch_together_and_have_no_impostor() {
    let scratch = Scratch::new();
    let store = AssetStore::new(&scratch.0);
    let imported = import(&store, true);
    let [body, head, hair] = &imported.parts[..] else {
        panic!("{:?}", imported.parts);
    };
    assert_eq!(body.lod_sphere, head.lod_sphere);
    let below =
        |p: &engine_assets::ImportedPart| -> Vec<f32> { p.lods.iter().map(|l| l.below).collect() };
    assert!(body.lods.len() >= 2);
    assert_eq!(below(body), below(head));
    // Too few triangles for a level: drawn as it is at any distance.
    assert!(hair.lods.is_empty() && hair.lod_sphere.is_none());
    assert!(imported.parts.iter().all(|p| p.impostor.is_none()));
}

#[test]
fn levels_keep_the_seam_two_parts_share() {
    let scratch = Scratch::new();
    let store = AssetStore::new(&scratch.0);
    let imported = import(&store, true);
    let (body, head) = (&imported.parts[0], &imported.parts[1]);
    // The neck: the ring of 24 vertices at 1.5 m, in every level of both.
    let ring = |mesh_hash: &str, skin_hash: &Option<String>| -> Vec<([i32; 3], [u16; 4])> {
        let (m, s) = load(&store, mesh_hash, skin_hash);
        let mut ring: Vec<_> = (0..m.positions.len())
            .filter(|&v| (m.positions[v][1] - 1.5).abs() < 1e-4)
            .map(|v| {
                let p = m.positions[v].map(|c| (c * 5_000.0).round() as i32);
                (p, s.joints[v])
            })
            .collect();
        ring.sort_unstable();
        ring.dedup();
        ring
    };
    let full = ring(&body.mesh_hash, &body.skin_hash);
    assert_eq!(full.len(), 24);
    for part in [body, head] {
        assert_eq!(ring(&part.mesh_hash, &part.skin_hash), full);
        for level in &part.lods {
            assert_eq!(ring(&level.mesh_hash, &level.skin_hash), full);
        }
    }
}

/// Where a pose puts a mesh's vertices, as `skin.wgsl` does.
fn posed(mesh: &MeshData, skin: &SkinData, palette: &[Mat4]) -> Vec<Vec3> {
    (0..mesh.positions.len())
        .map(|v| {
            let p = Vec3::from(mesh.positions[v]);
            let (mut sum, mut total) = (Vec3::ZERO, 0.0);
            for (j, w) in skin.joints[v].into_iter().zip(skin.weights[v]) {
                sum += palette[j as usize].transform_point3(p) * w;
                total += w;
            }
            sum / total
        })
        .collect()
}

/// How far `p` is from a triangle, by the nearest of many points on it.
fn distance_to(p: Vec3, [a, b, c]: [Vec3; 3]) -> f32 {
    const N: u32 = 8;
    let mut nearest = f32::INFINITY;
    for i in 0..=N {
        for j in 0..=N - i {
            let (u, v) = (i as f32 / N as f32, j as f32 / N as f32);
            nearest = nearest.min(p.distance(a + (b - a) * u + (c - a) * v));
        }
    }
    nearest
}

#[test]
fn posed_levels_stay_near_the_posed_mesh() {
    let scratch = Scratch::new();
    let store = AssetStore::new(&scratch.0);
    let imported = import(&store, true);
    let skeleton =
        skeleton::decode(&store.get(imported.skeleton_hash.as_ref().unwrap()).unwrap()).unwrap();
    // The chest turned `degrees` about Z, and the skull with it.
    let palette = |degrees: f32| -> Vec<Mat4> {
        let mut world: Vec<Mat4> = Vec::new();
        for (j, joint) in skeleton.joints.iter().enumerate() {
            let t = joint.local_rest_transform;
            let turn = if j == 1 { degrees.to_radians() } else { 0.0 };
            let local = Mat4::from_scale_rotation_translation(
                Vec3::from(t.scale),
                Quat::from_array(t.rotation) * Quat::from_rotation_z(turn),
                Vec3::from(t.translation),
            );
            world.push(match joint.parent {
                Some(p) => world[p as usize] * local,
                None => local,
            });
        }
        world
            .iter()
            .zip(&skeleton.joints)
            .map(|(w, j)| *w * Mat4::from_cols_array_2d(&j.inverse_bind_matrix))
            .collect()
    };
    let radius = imported.parts[0].lod_sphere.unwrap().radius;
    for part in &imported.parts {
        let (full, full_skin) = load(&store, &part.mesh_hash, &part.skin_hash);
        for level in &part.lods {
            let (m, s) = load(&store, &level.mesh_hash, &level.skin_hash);
            for degrees in [0.0, 40.0, 80.0] {
                let palette = palette(degrees);
                let reference = posed(&full, &full_skin, &palette);
                let coarse = posed(&m, &s, &palette);
                let farthest = reference
                    .iter()
                    .map(|&p| {
                        m.indices
                            .as_chunks::<3>()
                            .0
                            .iter()
                            .map(|t| distance_to(p, t.map(|v| coarse[v as usize])))
                            .fold(f32::INFINITY, f32::min)
                    })
                    .fold(0.0, f32::max);
                // In pixels of the reference screen where the level takes
                // over: a joint's bend can't be seen to change with it.
                let pixels = farthest * level.below * lod::REFERENCE_HEIGHT / (2.0 * radius);
                assert!(
                    pixels <= 1.25,
                    "{} at {} triangles, bent {degrees}: {farthest} m, {pixels} px, from the mesh",
                    part.name,
                    level.triangles
                );
            }
        }
    }
}

#[test]
fn the_same_file_gives_the_same_levels_and_leaves_the_mesh_as_it_was() {
    let (a, b, c) = (Scratch::new(), Scratch::new(), Scratch::new());
    let first = import(&AssetStore::new(&a.0), true);
    let again = import(&AssetStore::new(&b.0), true);
    let plain = import(&AssetStore::new(&c.0), false);
    for ((x, y), p) in first.parts.iter().zip(&again.parts).zip(&plain.parts) {
        assert_eq!((&x.mesh_hash, &x.skin_hash), (&p.mesh_hash, &p.skin_hash));
        assert_eq!(x.tangent_hash, p.tangent_hash);
        assert!(p.lods.is_empty() && p.lod_sphere.is_none());
        assert_eq!(x.lods.len(), y.lods.len());
        for (x, y) in x.lods.iter().zip(&y.lods) {
            assert_eq!(
                (&x.mesh_hash, &x.skin_hash, &x.tangent_hash),
                (&y.mesh_hash, &y.skin_hash, &y.tangent_hash)
            );
            assert_eq!(x.below.to_bits(), y.below.to_bits());
        }
    }
}
