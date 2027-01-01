//! Settling `Grounded` placements onto the scene's terrain (ADR-0075):
//! after a scene loads and before its first tick, each placement's height
//! becomes the one at which every one of its feet reaches the ground.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use engine_assets::{AssetStore, TerrainGrid};
use engine_core::sim::Sim;
use engine_core::{
    entity_label, AssetsDir, GroundAnchor, Grounded, Resources, Scatter, ScatterPlacement, Terrain,
    Transform,
};
use glam::{Quat, Vec2, Vec3};

use crate::error::SceneError;

/// One terrain as ground: its placement and its grid.
struct Ground {
    transform: Transform,
    grid: Arc<TerrainGrid>,
}

impl Ground {
    /// The ground's world height and upward normal under world `(x, z)`,
    /// if the point is over this terrain. Measured along the terrain's own
    /// up, which is the world's for a terrain only turned about Y.
    fn under(&self, at: Vec2) -> Option<(f32, Vec3)> {
        let t = &self.transform;
        let local = t.rotation.inverse() * (Vec3::new(at.x, t.position.y, at.y) - t.position);
        let [half_x, half_z] = [self.grid.size[0] * 0.5, self.grid.size[1] * 0.5];
        // A foot exactly on the edge is on the terrain, whatever rounding
        // the turn back introduced.
        let slack = 1e-4 * half_x.max(half_z).max(1.0);
        if local.x.abs() > half_x + slack || local.z.abs() > half_z + slack {
            return None;
        }
        let h = self.grid.height_at(local.x, local.z);
        let world = t.position + t.rotation * Vec3::new(local.x, h, local.z);
        let normal = t.rotation * self.grid.normal_at(local.x, local.z);
        Some((world.y, normal))
    }
}

/// The highest ground under `at`, over every terrain.
fn ground_under(grounds: &[Ground], at: Vec2) -> Option<(f32, Vec3)> {
    grounds
        .iter()
        .filter_map(|g| g.under(at))
        .fold(None, |best: Option<(f32, Vec3)>, (h, n)| match best {
            Some((b, _)) if b >= h => best,
            _ => Some((h, n)),
        })
}

/// Settles every `Grounded` placement in `sim`'s world onto its terrain
/// (ADR-0075): its height becomes the one at which every foot is at or
/// below the ground and the one that would float most is `sink` below
/// it, after tilting it `align` of the way toward the ground's normal.
/// The entities of one placement (a prefab's parts, which carry its
/// `GroundAnchor`) move together. Each terrain's heightmap is read from
/// the store in the `AssetsDir` resource.
///
/// Settling consumes `Grounded`, as expansion consumes a prefab: the
/// world afterwards (and its dump) has the settled `Transform`s only, so
/// settling again changes nothing.
///
/// The engine's commands do this after loading a scene; a `Sim` loaded
/// with [`crate::load`] in Rust calls it once its `AssetsDir` is in. A
/// world with no `Grounded` entity is left alone and reads nothing.
/// `path` is the scene's, for errors.
pub fn settle_on_ground(sim: &mut Sim, path: &Path) -> Result<(), SceneError> {
    let path_str = path.display().to_string();
    settle(
        &mut sim.world,
        &sim.resources,
        &path_str,
        None,
        &mut Grids::new(),
    )
}

/// The heights of the terrains read so far, by heightmap, size and height
/// range.
pub(crate) type Grids = BTreeMap<(String, [u32; 4]), Arc<TerrainGrid>>;

/// [`settle_on_ground`] for every `Grounded` entity, or those of `among`,
/// reading the heights it needs that aren't in `grids` yet.
pub(crate) fn settle(
    world: &mut hecs::World,
    resources: &Resources,
    path_str: &str,
    among: Option<&[hecs::Entity]>,
    grids: &mut Grids,
) -> Result<(), SceneError> {
    let name = |e: hecs::Entity, world: &hecs::World| entity_label(world, e);

    let mut placed: Vec<(
        hecs::Entity,
        Grounded,
        Transform,
        Transform,
        Option<Scatter>,
    )> = world
        .query::<(
            &Grounded,
            &Transform,
            Option<&GroundAnchor>,
            Option<&Scatter>,
        )>()
        .iter()
        .map(|(e, (g, t, a, scatter))| (e, g.clone(), *t, a.map_or(*t, |a| a.0), scatter.cloned()))
        .collect();
    if let Some(among) = among {
        placed.retain(|(e, ..)| among.contains(e));
    }
    if placed.is_empty() {
        return Ok(());
    }
    // Spawn order, so the first error is the first entity in the file.
    placed.sort_by_key(|(e, ..)| e.id());

    let mut terrains: Vec<(hecs::Entity, Terrain, Transform)> = world
        .query::<(&Terrain, &Transform)>()
        .iter()
        .map(|(e, (terrain, t))| (e, terrain.clone(), *t))
        .collect();
    terrains.sort_by_key(|(e, ..)| e.id());
    if terrains.is_empty() {
        return Err(SceneError::GroundNoTerrain {
            path: path_str.to_string(),
            entity: name(placed[0].0, world),
        });
    }
    let store = resources
        .get::<AssetsDir>()
        .map(|a| AssetStore::new(&a.0))
        .ok_or_else(|| SceneError::GroundNoAssetStore {
            path: path_str.to_string(),
        })?;
    let mut grounds = Vec::with_capacity(terrains.len());
    for (e, terrain, transform) in &terrains {
        let key = (
            terrain.heightmap.clone(),
            [
                terrain.size[0].to_bits(),
                terrain.size[1].to_bits(),
                terrain.height_range[0].to_bits(),
                terrain.height_range[1].to_bits(),
            ],
        );
        if !grids.contains_key(&key) {
            let map = engine_assets::heightmap::load_heightmap(&store, &terrain.heightmap)
                .map_err(|source| SceneError::GroundHeightmap {
                    path: path_str.to_string(),
                    terrain: name(*e, world),
                    hash: terrain.heightmap.clone(),
                    source: Box::new(source),
                })?;
            grids.insert(
                key.clone(),
                Arc::new(TerrainGrid::new(&map, terrain.size, terrain.height_range)),
            );
        }
        grounds.push(Ground {
            transform: *transform,
            grid: grids[&key].clone(),
        });
    }

    let mut settled = Vec::with_capacity(placed.len());
    for (e, grounded, transform, anchor, scatter) in placed {
        let off = |placement: Option<usize>, at: Vec2| SceneError::GroundOffTerrain {
            path: path_str.to_string(),
            entity: name(e, world),
            placement,
            point: at.to_array(),
        };
        if let Some(scatter) = scatter {
            // A scatter (ADR-0078): each placement settles on its own, its
            // feet in its own space; the entity's Transform, the pose inside
            // every placement, stays.
            let placements = scatter
                .placements
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    let (rotation, y) = settle_one(&grounds, &grounded, &p.transform())
                        .map_err(|at| off(Some(i), at))?;
                    Ok(ScatterPlacement {
                        position: Vec3::new(p.position.x, y, p.position.z),
                        rotation,
                        scale: p.scale,
                    })
                })
                .collect::<Result<Vec<_>, SceneError>>()?;
            settled.push((
                e,
                Settled::Scatter(Scatter {
                    placements: placements.into(),
                    ..scatter
                }),
            ));
            continue;
        }
        let (rotation, y) = settle_one(&grounds, &grounded, &anchor).map_err(|at| off(None, at))?;
        let moved = if rotation == anchor.rotation {
            Transform {
                position: transform.position + Vec3::Y * (y - anchor.position.y),
                ..transform
            }
        } else {
            let to = Transform {
                position: Vec3::new(anchor.position.x, y, anchor.position.z),
                rotation,
                scale: anchor.scale,
            };
            reanchor(&transform, &anchor, &to)
        };
        settled.push((e, Settled::Transform(moved)));
    }
    for (e, settled) in settled {
        match settled {
            Settled::Transform(moved) => {
                *world
                    .get::<&mut Transform>(e)
                    .expect("queried with a Transform") = moved;
            }
            Settled::Scatter(scatter) => {
                *world
                    .get::<&mut Scatter>(e)
                    .expect("queried with a Scatter") = scatter;
            }
        }
        let _ = world.remove_one::<GroundAnchor>(e);
        let _ = world.remove_one::<Grounded>(e);
    }
    // What stands on what has settled goes with it (ADR-0125).
    crate::place_children(world, path_str)
}

/// What settling one `Grounded` entity changes: its `Transform`, or a
/// scatter's placements.
enum Settled {
    Transform(Transform),
    Scatter(Scatter),
}

/// Settles one placement, `anchor` (ADR-0075): its rotation tilted `align`
/// of the way toward the ground's normal under its feet, and the height
/// at which every foot is at or below the ground and the one that would
/// float most is `sink` below it. Fails with the world x and z of a foot
/// off every terrain.
fn settle_one(
    grounds: &[Ground],
    grounded: &Grounded,
    anchor: &Transform,
) -> Result<(Quat, f32), Vec2> {
    let feet: Vec<Vec3> = grounded.feet.iter().map(|f| Vec3::from(*f)).collect();
    let offset = |rotation: Quat, foot: Vec3| rotation * (anchor.scale * foot);
    let xz = |v: Vec3| Vec2::new(anchor.position.x + v.x, anchor.position.z + v.z);

    let mut rotation = anchor.rotation;
    if grounded.align > 0.0 {
        let mut sum = Vec3::ZERO;
        for &foot in &feet {
            let at = xz(offset(rotation, foot));
            sum += ground_under(grounds, at).ok_or(at)?.1;
        }
        let normal = sum.normalize_or(Vec3::Y);
        let tilt = Quat::IDENTITY.slerp(Quat::from_rotation_arc(Vec3::Y, normal), grounded.align);
        rotation = tilt * rotation;
    }
    let mut y = f32::INFINITY;
    for &foot in &feet {
        let v = offset(rotation, foot);
        let at = xz(v);
        let (ground, _) = ground_under(grounds, at).ok_or(at)?;
        y = y.min(ground - v.y);
    }
    Ok((rotation, y - grounded.sink))
}

/// `transform`, which sat in `from`'s frame, moved with it to `to`: the
/// same placement relative to the anchor. The anchor's scale is uniform
/// or the parts aren't turned in it (expansion refuses to shear).
fn reanchor(transform: &Transform, from: &Transform, to: &Transform) -> Transform {
    let inverse = from.rotation.inverse();
    let relative = Transform {
        position: (inverse * (transform.position - from.position)) / from.scale,
        rotation: inverse * transform.rotation,
        scale: transform.scale / from.scale,
    };
    Transform {
        position: to.position + to.rotation * (to.scale * relative.position),
        rotation: to.rotation * relative.rotation,
        scale: to.scale * relative.scale,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reanchor_keeps_a_part_where_it_was_on_its_placement() {
        let from = Transform {
            position: Vec3::new(1.0, 2.0, 3.0),
            rotation: Quat::from_rotation_y(0.7),
            scale: Vec3::splat(2.0),
        };
        // A part 1.5 m up the placement, and turned.
        let part = Transform {
            position: from.position + from.rotation * (from.scale * Vec3::new(0.0, 1.5, 0.0)),
            rotation: from.rotation * Quat::from_rotation_x(0.2),
            scale: Vec3::splat(2.0),
        };
        let to = Transform {
            position: Vec3::new(1.0, -4.0, 3.0),
            rotation: Quat::from_rotation_z(0.3) * from.rotation,
            scale: from.scale,
        };
        let moved = reanchor(&part, &from, &to);
        let expect = to.position + to.rotation * Vec3::new(0.0, 3.0, 0.0);
        assert!((moved.position - expect).length() < 1e-5, "{moved:?}");
        assert!(moved
            .rotation
            .abs_diff_eq(to.rotation * Quat::from_rotation_x(0.2), 1e-6));
        assert!((moved.scale - Vec3::splat(2.0)).length() < 1e-6);
    }
}
