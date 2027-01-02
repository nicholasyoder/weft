//! What the ground is at a point (ADR-0101): the terrain under it, its
//! height and slope, and which of its painted layers shows there.

use std::collections::BTreeMap;
use std::sync::Arc;

use engine_assets::layer_mask::{layer_weights, LayerMask};
use engine_assets::{AssetStore, TerrainGrid};
use engine_core::{entity_label, AssetsDir, Resources, Terrain, Transform};
use glam::Vec3;

use crate::components::Collider;
use crate::error::PhysicsError;
use crate::system::terrain_grid;

/// The ground at a point, from [`ground_at`].
#[derive(Debug, Clone, PartialEq)]
pub struct Ground {
    /// The entity with the `Terrain`.
    pub entity: hecs::Entity,
    /// World metres.
    pub height: f32,
    /// Upward, of the triangle there.
    pub normal: Vec3,
    /// Each of the terrain's `layers`' share of the point, summing to 1.
    pub weights: Vec<f32>,
    /// The layer with the largest share, by its place in `layers`.
    pub layer: usize,
    /// The `surface` with the largest share, over every layer that has it;
    /// `None` where that is the layers with none.
    pub surface: Option<String>,
}

/// The terrains read so far, kept in `Resources`.
#[derive(Default)]
pub struct GroundCache {
    grids: BTreeMap<u64, (GridKey, Arc<TerrainGrid>)>,
    masks: BTreeMap<String, Arc<LayerMask>>,
}

type GridKey = (String, [u32; 4]);

fn key(terrain: &Terrain) -> GridKey {
    let ([w, d], [lo, hi]) = (terrain.size, terrain.height_range);
    (terrain.heightmap.clone(), [w, d, lo, hi].map(f32::to_bits))
}

/// The ground under or over the world point `(x, z)`: the highest terrain's
/// there, `None` off them all. For any system: the heightmap and masks are
/// read from the store in `AssetsDir` the first time they're needed, and
/// kept. What the renderer draws there, but for how the layers' own relief
/// shapes the edge between two (ADR-0101).
///
/// Fails, naming the terrain, as a terrain collider does:
/// `PHYSICS_NO_ASSET_STORE`, `PHYSICS_INVALID_COLLIDER` for a `Terrain`
/// that isn't valid or is scaled, and the asset error's own code for a
/// heightmap or mask that can't be read.
pub fn ground_at(
    world: &hecs::World,
    resources: &mut Resources,
    x: f32,
    z: f32,
) -> Result<Option<Ground>, PhysicsError> {
    let mut terrains: Vec<(hecs::Entity, Terrain, Transform)> = world
        .query::<(&Terrain, &Transform)>()
        .iter()
        .map(|(e, (terrain, t))| (e, terrain.clone(), *t))
        .collect();
    terrains.sort_by_key(|(e, ..)| e.to_bits());
    if terrains.is_empty() {
        return Ok(None);
    }
    let assets_dir = resources.get::<AssetsDir>().map(|a| a.0.clone());
    let cache = resources.get_or_insert_with(GroundCache::default);
    let mut best: Option<(f32, Vec3, Vec3, usize)> = None;
    for (i, (entity, terrain, t)) in terrains.iter().enumerate() {
        let bits = entity.to_bits().get();
        let grid = match cache.grids.get(&bits) {
            Some((k, grid)) if *k == key(terrain) && t.scale == Vec3::ONE => grid.clone(),
            _ => {
                let grid = Arc::new(terrain_grid(world, *entity, t, assets_dir.as_deref())?);
                // Something changed: keep only what the world still has.
                cache.grids.retain(|e, _| {
                    terrains
                        .iter()
                        .any(|(other, ..)| other.to_bits().get() == *e)
                });
                cache.masks.retain(|hash, _| {
                    let layers = terrains.iter().flat_map(|(_, t, _)| &t.layers);
                    layers.filter_map(|l| l.mask.as_ref()).any(|m| m == hash)
                });
                cache.grids.insert(bits, (key(terrain), grid.clone()));
                grid
            }
        };
        // Measured along the terrain's own up, the world's for one that's
        // only turned.
        let local = t.rotation.inverse() * (Vec3::new(x, t.position.y, z) - t.position);
        let [half_x, half_z] = grid.size.map(|s| s * 0.5);
        if !(local.x.abs() <= half_x && local.z.abs() <= half_z) {
            continue;
        }
        let height = grid.height_at(local.x, local.z);
        let at = t.position + t.rotation * Vec3::new(local.x, height, local.z);
        if best.is_none_or(|(h, ..)| at.y > h) {
            let normal = t.rotation * grid.normal_at(local.x, local.z);
            best = Some((at.y, normal, local, i));
        }
    }
    let Some((height, normal, local, i)) = best else {
        return Ok(None);
    };
    let (entity, terrain, _) = &terrains[i];
    let (u, v) = (
        local.x / terrain.size[0] + 0.5,
        local.z / terrain.size[1] + 0.5,
    );
    let mut over = Vec::with_capacity(terrain.layers.len());
    for layer in &terrain.layers {
        let Some(hash) = &layer.mask else { continue };
        let mask = match cache.masks.get(hash) {
            Some(mask) => mask.clone(),
            None => {
                let label = || entity_label(world, *entity);
                let Some(dir) = &assets_dir else {
                    return Err(PhysicsError::NoAssetStore {
                        entity: label(),
                        what: "terrain",
                    });
                };
                let mask = LayerMask::load(&AssetStore::new(dir), hash).map_err(|source| {
                    PhysicsError::Asset {
                        what: "terrain",
                        entity: label(),
                        source: Box::new(source),
                    }
                })?;
                let mask = Arc::new(mask);
                cache.masks.insert(hash.clone(), mask.clone());
                mask
            }
        };
        over.push((mask.at(u, v), layer.height_blend));
    }
    let weights = layer_weights(over);
    // The first of equals, bottom up.
    let largest = |shares: &[f32]| {
        (0..shares.len()).fold(0, |best, i| if shares[i] > shares[best] { i } else { best })
    };
    let layer = largest(&weights);
    let shared: Vec<f32> = terrain
        .layers
        .iter()
        .map(|a| {
            let same = terrain.layers.iter().zip(&weights);
            same.filter(|(b, _)| a.surface == b.surface)
                .map(|(_, w)| w)
                .sum()
        })
        .collect();
    let surface = terrain.layers[largest(&shared)].surface.clone();
    Ok(Some(Ground {
        entity: *entity,
        height,
        normal,
        weights,
        layer,
        surface,
    }))
}

/// Resolves the surface material name of `entity` at world `point`.
///
/// If `entity`'s [`Collider`] carries a `surface` tag, that tag is returned
/// directly. Otherwise, if `entity` is a `Terrain`, the dominant painted
/// layer's `surface` at `(point.x, point.z)` is returned via [`ground_at`].
/// Works uniformly on entities reported by [`crate::PhysicsState::ground_entity`],
/// [`crate::CharacterMoveResult::ground`], [`crate::RaycastHit::entity`], and
/// [`crate::ShapeHit::entity`].
pub fn surface_of(
    world: &hecs::World,
    resources: &mut Resources,
    entity: hecs::Entity,
    point: Vec3,
) -> Result<Option<String>, PhysicsError> {
    if let Ok(collider) = world.get::<&Collider>(entity) {
        if let Some(surface) = &collider.surface {
            return Ok(Some(surface.clone()));
        }
    }
    if world.satisfies::<&Terrain>(entity).unwrap_or(false) {
        return Ok(ground_at(world, resources, point.x, point.z)?.and_then(|g| g.surface));
    }
    Ok(None)
}
