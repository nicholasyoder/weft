use std::collections::{HashMap, HashSet};

use engine_core::entity_label;
use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::Transform;
use rapier3d::prelude as rp;

use crate::components::{BodyType, Collider, ColliderShape, RigidBody};
use crate::error::PhysicsError;

/// Cross-tick rapier state, held in a `Sim`'s `Resources` bag (see
/// ADR-0008) — never touched from a scene file or agent-facing surface
/// directly. Gravity is a fixed `(0, -9.81, 0)` for this phase (rapier's
/// own `PhysicsWorld` default); no concrete need yet for it to be
/// scene-configurable.
#[derive(Default)]
pub struct PhysicsState {
    pub world: rp::PhysicsWorld,
    pub(crate) bodies: HashMap<hecs::Entity, rp::RigidBodyHandle>,
    /// Entity -> its collider's rapier handle. Alongside `entity_by_collider`
    /// below, lets later queries (overlap/raycast/character-controller
    /// mechanisms) translate between an entity and the collider rapier's
    /// narrow-phase/query-pipeline results are actually keyed on. Unused by
    /// this phase's own logic — populated and evicted here so those don't
    /// need a second bookkeeping pass.
    pub(crate) colliders: HashMap<hecs::Entity, rp::ColliderHandle>,
    /// The reverse of `colliders` — a raycast/overlap hit only gives back a
    /// `ColliderHandle`; this is what resolves it to the owning `Entity`.
    pub(crate) entity_by_collider: HashMap<rp::ColliderHandle, hecs::Entity>,
    /// Kinematic bodies given a target through this API
    /// (`set_kinematic_translation`, `set_character_rotation`,
    /// `move_character*`) since the last step. A body in here whose
    /// `Transform` was also written is two writers disagreeing about one
    /// pose: `physics_step` fails with `PHYSICS_POSE_CONFLICT` (ADR-0059).
    /// Only membership is read, so its iteration order never matters.
    pub(crate) staged: HashSet<hecs::Entity>,
}

impl PhysicsState {
    /// Applies a force to `entity`'s dynamic rigid body for this tick only.
    /// Call this from a system registered *before* "physics" in scene order
    /// so the force is still pending when `physics_step` steps the world.
    ///
    /// Rapier's own `add_force` does **not** clear itself after stepping —
    /// its doc comment is explicit that a force "keeps being applied at
    /// every physics step until you change it or clear it." `physics_step`
    /// is what makes this a one-tick-only force: it calls `reset_forces` on
    /// every body right after stepping. Don't call `apply_force` from
    /// anywhere that isn't guaranteed to run before "physics" every tick a
    /// force should be active — there's no other mechanism keeping it
    /// applied.
    ///
    /// Returns `false` (silent no-op, never a panic) if `entity` has no
    /// registered body yet — e.g. its very first tick, before
    /// `physics_step` has run once and lazily registered it.
    pub fn apply_force(&mut self, entity: hecs::Entity, force: glam::Vec3, wake_up: bool) -> bool {
        let Some(&handle) = self.bodies.get(&entity) else {
            return false;
        };
        let Some(body) = self.world.bodies.get_mut(handle) else {
            return false;
        };
        body.add_force(force, wake_up);
        true
    }

    /// Sets a `KinematicPositionBased` body's target translation for the
    /// next physics step. Rapier computes the velocity needed to reach it
    /// and applies it exactly — nothing else in the solver ever touches a
    /// kinematic body's pose (gravity/forces are gated to dynamic bodies
    /// only; see `RigidBody::add_force`'s own guard), so whatever was set
    /// here is exactly what `physics_step`'s pose write-back copies into
    /// `Transform` next tick.
    ///
    /// Returns `false` (silent no-op, never a panic) if `entity` has no
    /// registered body yet, mirroring `apply_force`. Also a harmless no-op
    /// — via rapier's own internal `is_kinematic()` guard — if `entity`'s
    /// body exists but isn't actually `KinematicPositionBased`.
    pub fn set_kinematic_translation(
        &mut self,
        entity: hecs::Entity,
        translation: glam::Vec3,
    ) -> bool {
        let Some(&handle) = self.bodies.get(&entity) else {
            return false;
        };
        let Some(body) = self.world.bodies.get_mut(handle) else {
            return false;
        };
        body.set_next_kinematic_translation(translation);
        self.staged.insert(entity);
        true
    }
}

/// A terrain collider's heights (ADR-0070), loaded before it's built.
fn terrain_shape(grid: &engine_assets::TerrainGrid) -> rp::SharedShape {
    use rapier3d::parry::shape::HeightFieldFlags;
    use rapier3d::parry::utils::Array2;
    // Rows along z, columns along x, column-major, as parry's heightfield
    // reads them; its cells are split along the same diagonal as
    // `TerrainGrid`'s, so the collider is the surface the renderer draws
    // at its finest level.
    let (rows, columns) = (grid.rows as usize, grid.columns as usize);
    let mut heights = Vec::with_capacity(rows * columns);
    for column in 0..columns {
        for row in 0..rows {
            heights.push(grid.heights[row * columns + column]);
        }
    }
    rp::SharedShape::heightfield_with_flags(
        Array2::new(rows, columns, heights),
        rp::Vector::new(grid.size[0], 1.0, grid.size[1]),
        // Contacts on a triangle's inner edges take the surface's normal,
        // not the edge's, so a capsule slides across cells without
        // catching (the seams of trail P4).
        HeightFieldFlags::FIX_INTERNAL_EDGES,
    )
}

fn build_collider(
    collider: &Collider,
    terrain: Option<&engine_assets::TerrainGrid>,
) -> rp::ColliderBuilder {
    let builder = match collider.shape {
        ColliderShape::Box { half_extents } => {
            rp::ColliderBuilder::cuboid(half_extents.x, half_extents.y, half_extents.z)
        }
        ColliderShape::Sphere { radius } => rp::ColliderBuilder::ball(radius),
        ColliderShape::Capsule {
            half_height,
            radius,
        } => rp::ColliderBuilder::capsule_y(half_height, radius),
        ColliderShape::Cylinder {
            half_height,
            radius,
        } => rp::ColliderBuilder::cylinder(half_height, radius),
        ColliderShape::HalfSpace {} => {
            rp::ColliderBuilder::new(rp::SharedShape::halfspace(rp::Vector::Y))
        }
        ColliderShape::Terrain {} => rp::ColliderBuilder::new(terrain_shape(
            terrain.expect("a terrain collider's heights are loaded before it's built"),
        )),
    };
    builder
        // Relative to the body, so it turns with the body's rotation
        // (ADR-0034). A zero offset is rapier's own default identity pose.
        .translation(collider.offset)
        .restitution(collider.restitution)
        .friction(collider.friction)
        .sensor(collider.sensor)
        .collision_groups(rp::InteractionGroups::new(
            rp::Group::from_bits_truncate(collider.membership),
            rp::Group::from_bits_truncate(collider.filter),
            rp::InteractionTestMode::And,
        ))
        // Rapier's own default `ActiveCollisionTypes` only computes contacts/
        // intersections for pairs involving at least one dynamic body — e.g.
        // a Fixed sensor overlapping a KinematicPositionBased body (exactly
        // the pickup-vs-player shape Phase 6/7 of the physics-substrate plan
        // calls for) is silently untracked otherwise. A poll-based sensor
        // query (`PhysicsState::overlapping`) should work regardless of
        // which body types are involved, so every combination is enabled
        // here rather than left at rapier's narrower default.
        .active_collision_types(rp::ActiveCollisionTypes::all())
}

/// The heights of `entity`'s `Terrain` (ADR-0070), for its terrain
/// collider: read from the store in `AssetsDir`. Fails if the entity has
/// no valid `Terrain`, its `Transform` is scaled, there's no store, or the
/// heightmap can't be read (its asset error's own code, so a missing
/// heightmap is `ASSET_NOT_FOUND` here as in the renderer).
fn terrain_grid(
    world: &hecs::World,
    entity: hecs::Entity,
    transform: &Transform,
    assets_dir: Option<&std::path::Path>,
) -> Result<engine_assets::TerrainGrid, PhysicsError> {
    let name = entity_label(world, entity);
    let invalid = |reason: String| PhysicsError::InvalidCollider {
        entity: name.clone(),
        reason,
    };
    let terrain = world
        .get::<&engine_core::Terrain>(entity)
        .map_err(|_| invalid("a terrain collider needs a Terrain on its entity".to_string()))?
        .clone();
    terrain.validate().map_err(&invalid)?;
    if transform.scale != glam::Vec3::ONE {
        return Err(invalid(format!(
            "a terrain's Transform must have a scale of 1 (its size and height_range are its extent), got {:?}",
            transform.scale.to_array()
        )));
    }
    let Some(assets_dir) = assets_dir else {
        return Err(PhysicsError::NoAssetStore { entity: name });
    };
    let store = engine_assets::AssetStore::new(assets_dir);
    let map =
        engine_assets::heightmap::load_heightmap(&store, &terrain.heightmap).map_err(|source| {
            PhysicsError::Asset {
                entity: name.clone(),
                source,
            }
        })?;
    Ok(engine_assets::TerrainGrid::new(
        &map,
        terrain.size,
        terrain.height_range,
    ))
}

/// Removes any rapier body whose owning entity no longer exists in `world`
/// (despawned via `world.despawn` since physics last ran), evicted in
/// `Entity::to_bits()` order per ADR-0002. See ADR-0011.
fn evict_despawned(state: &mut PhysicsState, world: &hecs::World) {
    let mut stale: Vec<hecs::Entity> = state
        .bodies
        .keys()
        .copied()
        .filter(|e| !world.contains(*e))
        .collect();
    stale.sort_by_key(|e| e.to_bits());
    for entity in stale {
        if let Some(handle) = state.bodies.remove(&entity) {
            state.world.remove_body(handle); // also drops its rapier-side collider
        }
        if let Some(collider_handle) = state.colliders.remove(&entity) {
            state.entity_by_collider.remove(&collider_handle);
        }
    }
}

/// Fails on the first entity, in id order, that physics would otherwise
/// skip without a word (ADR-0064): one with a `RigidBody` or a `Collider`
/// that lacks any of `RigidBody`, `Collider` and `Transform`, or a body
/// already registered whose entity has since lost one. Scene files are
/// checked at load (`SCENE_MISSING_COMPONENT`); this catches entities
/// built or changed in Rust.
fn check_complete_bodies(state: &PhysicsState, world: &hecs::World) -> Result<(), PhysicsError> {
    let mut entities: Vec<hecs::Entity> = world
        .query::<hecs::Or<&RigidBody, &Collider>>()
        .iter()
        .map(|(entity, _)| entity)
        .chain(state.bodies.keys().copied().filter(|e| world.contains(*e)))
        .collect();
    entities.sort_by_key(|e| e.to_bits());
    entities.dedup();
    for entity in entities {
        let present = [
            (
                "RigidBody",
                world.satisfies::<&RigidBody>(entity).unwrap_or(false),
            ),
            (
                "Collider",
                world.satisfies::<&Collider>(entity).unwrap_or(false),
            ),
            (
                "Transform",
                world.satisfies::<&Transform>(entity).unwrap_or(false),
            ),
        ];
        let missing: Vec<String> = present
            .iter()
            .filter(|(_, has)| !has)
            .map(|(name, _)| name.to_string())
            .collect();
        if missing.is_empty() {
            continue;
        }
        // What makes it a body: its RigidBody and/or Collider, or, when it
        // has lost both, the body physics already registered for it.
        let has: Vec<&str> = present[..2]
            .iter()
            .filter(|(_, has)| *has)
            .map(|(name, _)| *name)
            .collect();
        return Err(PhysicsError::IncompleteBody {
            entity: entity_label(world, entity),
            has: if has.is_empty() {
                "a registered physics body".to_string()
            } else {
                has.join(" and ")
            },
            missing,
        });
    }
    Ok(())
}

/// Gives every kinematic body whose `Transform` was written since the last
/// step that pose as its target for this step (ADR-0059), so a system or a
/// script moves a door, a curtain or a platform by writing its `Transform`
/// and the collider follows. A write is found by comparing, not marking:
/// `physics_step` leaves each moving body's `Transform` equal to its rapier
/// pose bit for bit, so a position or rotation that differs from the
/// body's pose was written by someone else. Scale is never compared;
/// colliders don't scale.
///
/// Checks that `transform` is a pose physics can take: a finite position
/// and a finite, non-zero rotation (`PHYSICS_INVALID_POSE`). Returns the
/// rotation's length, for a caller that normalizes it.
fn check_pose(
    world: &hecs::World,
    entity: hecs::Entity,
    transform: &Transform,
) -> Result<f32, PhysicsError> {
    let invalid = |reason| PhysicsError::InvalidPose {
        entity: entity_label(world, entity),
        reason,
    };
    if !transform.position.is_finite() {
        return Err(invalid(format!(
            "position {} is not finite",
            transform.position
        )));
    }
    let rotation = transform.rotation;
    let length = rotation.length();
    if !rotation.is_finite() || !length.is_normal() {
        return Err(invalid(format!(
            "rotation {rotation} is not finite and non-zero"
        )));
    }
    Ok(length)
}

/// Fails, before changing anything, when a written pose is invalid
/// (`PHYSICS_INVALID_POSE`), when the body is fixed or dynamic
/// (`PHYSICS_BODY_NOT_KINEMATIC`), or when the same body was also given a
/// target through `PhysicsState` this tick (`PHYSICS_POSE_CONFLICT`).
fn follow_written_transforms(
    state: &mut PhysicsState,
    world: &hecs::World,
) -> Result<(), PhysicsError> {
    let mut bodies: Vec<(hecs::Entity, rp::RigidBodyHandle)> =
        state.bodies.iter().map(|(&e, &h)| (e, h)).collect();
    bodies.sort_by_key(|(e, _)| e.to_bits());

    let mut targets = Vec::new();
    for (entity, handle) in bodies {
        let Some(body) = state.world.bodies.get(handle) else {
            continue;
        };
        let Ok(transform) = world.get::<&Transform>(entity) else {
            continue;
        };
        let same_bits =
            |a: &[f32], b: &[f32]| a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits());
        if same_bits(
            &transform.position.to_array(),
            &body.translation().to_array(),
        ) && same_bits(&transform.rotation.to_array(), &body.rotation().to_array())
        {
            continue;
        }
        let label = entity_label(world, entity);
        if !body.is_kinematic() {
            return Err(PhysicsError::BodyNotKinematic {
                entity: label,
                body_type: if body.is_fixed() { "fixed" } else { "dynamic" }.to_string(),
            });
        }
        if state.staged.contains(&entity) {
            return Err(PhysicsError::PoseConflict { entity: label });
        }
        let length = check_pose(world, entity, &transform)?;
        targets.push((
            handle,
            rp::Pose::from_parts(transform.position, transform.rotation / length),
        ));
    }
    for (handle, pose) in targets {
        if let Some(body) = state.world.bodies.get_mut(handle) {
            body.set_next_kinematic_position(pose);
        }
    }
    Ok(())
}

/// Steps physics by one tick: evicts any despawned entity's body first
/// (see `evict_despawned`/ADR-0011), validates and lazily registers
/// newly-spawned `(RigidBody, Collider, Transform)` entities into the
/// rapier world (an invalid `Collider` fails the tick with
/// `PHYSICS_INVALID_COLLIDER`, and an entity with only some of the three
/// with `PHYSICS_BODY_INCOMPLETE`, ADR-0064),
/// advances the simulation by `args.dt`, then writes each non-fixed body's
/// updated pose back to its `Transform`. Registered into `SystemRegistry`
/// as `"physics"`.
pub fn physics_step(args: &mut SystemArgs) -> Result<(), SystemError> {
    let assets_dir = args
        .resources
        .get::<engine_core::AssetsDir>()
        .map(|a| a.0.clone());
    let state = args.resources.get_or_insert_with(PhysicsState::default);
    evict_despawned(state, args.world);
    check_complete_bodies(state, args.world)?;

    let new_entities: Vec<_> = args
        .world
        .query::<(&RigidBody, &Collider, &Transform)>()
        .iter()
        .filter(|(entity, _)| !state.bodies.contains_key(entity))
        .map(|(entity, (rb, col, transform))| (entity, *rb, *col, *transform))
        .collect();

    // Scene loading already rejects these (SCENE_COMPONENT_ERROR); this
    // catches colliders built in Rust, before rapier silently accepts a
    // negative radius or a NaN offset. All are checked before any is
    // registered, so a failing tick leaves the rapier world untouched.
    let mut terrains: HashMap<hecs::Entity, engine_assets::TerrainGrid> = HashMap::new();
    for (entity, rb, col, transform) in &new_entities {
        let infinite_on_a_moving_body = || -> Result<(), String> {
            if col.shape.needs_fixed_body() && rb.body_type != BodyType::Fixed {
                let kind = match col.shape {
                    ColliderShape::Terrain {} => "a terrain collider is ground",
                    _ => "a half_space collider is infinite",
                };
                return Err(format!(
                    "{kind}, so it needs a fixed body (got {:?})",
                    rb.body_type
                ));
            }
            Ok(())
        };
        let invalid = |reason| PhysicsError::InvalidCollider {
            entity: entity_label(args.world, *entity),
            reason,
        };
        col.validate()
            .and_then(|()| infinite_on_a_moving_body())
            .map_err(invalid)?;
        rb.validate().map_err(|reason| PhysicsError::InvalidBody {
            entity: entity_label(args.world, *entity),
            reason,
        })?;
        // Checked, not normalized: a fixed body's Transform must keep its
        // exact bits, or the next tick would see it as moved.
        check_pose(args.world, *entity, transform)?;
        if matches!(col.shape, ColliderShape::Terrain {}) {
            let grid = terrain_grid(args.world, *entity, transform, assets_dir.as_deref())?;
            terrains.insert(*entity, grid);
        }
    }
    for (entity, rb, col, transform) in new_entities {
        let pose = rp::Pose::from_parts(transform.position, transform.rotation);
        let body_builder = match rb.body_type {
            BodyType::Dynamic => rp::RigidBodyBuilder::dynamic(),
            BodyType::Fixed => rp::RigidBodyBuilder::fixed(),
            BodyType::KinematicPositionBased => rp::RigidBodyBuilder::kinematic_position_based(),
        }
        .pose(pose)
        .linear_damping(rb.linear_damping)
        .angular_damping(rb.angular_damping);
        let collider = build_collider(&col, terrains.get(&entity));
        let (body_handle, collider_handle) = state.world.insert(body_builder, collider);
        state.bodies.insert(entity, body_handle);
        state.colliders.insert(entity, collider_handle);
        state.entity_by_collider.insert(collider_handle, entity);
    }

    follow_written_transforms(state, args.world)?;
    state.staged.clear();

    state.world.integration_parameters.dt = args.dt;
    state.world.step();

    let mut poses: Vec<(hecs::Entity, rp::RigidBodyHandle)> =
        state.bodies.iter().map(|(&e, &h)| (e, h)).collect();
    poses.sort_by_key(|(e, _)| e.to_bits());
    for (entity, handle) in poses {
        let Some(body) = state.world.bodies.get_mut(handle) else {
            continue;
        };
        if body.is_fixed() {
            continue;
        }
        if let Ok(mut transform) = args.world.get::<&mut Transform>(entity) {
            transform.position = body.translation();
            transform.rotation = *body.rotation();
        }
        // rapier does NOT clear a force added via `PhysicsState::apply_force`
        // after stepping — its own doc comment on `reset_forces` is explicit
        // that a user force "keeps being applied at every physics step until
        // you change it or clear it." Without this, a single one-tick
        // `apply_force` call would push the body every subsequent tick
        // forever, not just the tick it was called on — exactly the
        // reported "tapping a key shoots the ball at the nearest wall" bug.
        // Cleared here (not woken by it — `wake_up: false` — clearing an
        // already-zero force is a no-op per `reset_forces`'s own check, so
        // this never spuriously wakes a sleeping body).
        body.reset_forces(false);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::sim::Sim;
    use glam::Vec3;

    fn spawn_ground(sim: &mut Sim) {
        sim.world.spawn((
            RigidBody {
                body_type: BodyType::Fixed,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            Collider {
                shape: ColliderShape::Box {
                    half_extents: Vec3::new(50.0, 0.1, 50.0),
                },
                restitution: 0.0,
                friction: 0.5,
                sensor: false,
                membership: 1,
                filter: u32::MAX,
                offset: Vec3::ZERO,
            },
            Transform::from_position(Vec3::ZERO),
        ));
    }

    fn spawn_ball(sim: &mut Sim, height: f32) -> hecs::Entity {
        sim.world.spawn((
            RigidBody {
                body_type: BodyType::Dynamic,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            Collider {
                shape: ColliderShape::Sphere { radius: 0.5 },
                restitution: 0.0,
                friction: 0.5,
                sensor: false,
                membership: 1,
                filter: u32::MAX,
                offset: Vec3::ZERO,
            },
            Transform::from_position(Vec3::new(0.0, height, 0.0)),
        ))
    }

    fn spawn_kinematic(sim: &mut Sim, position: Vec3) -> hecs::Entity {
        sim.world.spawn((
            RigidBody {
                body_type: BodyType::KinematicPositionBased,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            Collider {
                shape: ColliderShape::Capsule {
                    half_height: 0.5,
                    radius: 0.3,
                },
                restitution: 0.0,
                friction: 0.5,
                sensor: false,
                membership: 1,
                filter: u32::MAX,
                offset: Vec3::ZERO,
            },
            Transform::from_position(position),
        ))
    }

    /// A store holding one heightmap: a 33 x 17 grid over 64 m x 32 m,
    /// a ridge along x and a slope along z, its heights 0 to 8 m.
    fn terrain_store(name: &str) -> (std::path::PathBuf, engine_core::Terrain) {
        let dir = std::env::temp_dir().join(format!(
            "weft-physics-terrain-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let (width, depth) = (33u32, 17u32);
        let samples = (0..depth)
            .flat_map(|r| (0..width).map(move |c| (c, r)))
            .map(|(c, r)| {
                let ridge = 1.0 - ((c as f32 - 16.0) / 16.0).abs();
                ((0.6 * ridge + 0.4 * r as f32 / 16.0) * 65535.0) as u16
            })
            .collect();
        let map = engine_assets::Heightmap {
            width,
            depth,
            samples,
        };
        let store = engine_assets::AssetStore::new(&dir);
        let hash = store.put(&map.encode_png().unwrap()).unwrap();
        let terrain: engine_core::Terrain = serde_json::from_value(serde_json::json!({
            "heightmap": hash,
            "size": [64.0, 32.0],
            "height_range": [0.0, 8.0],
            "layers": [{}],
        }))
        .unwrap();
        (dir, terrain)
    }

    fn spawn_terrain(
        sim: &mut Sim,
        terrain: engine_core::Terrain,
        body_type: BodyType,
        at: Vec3,
    ) -> hecs::Entity {
        sim.world.spawn((
            RigidBody {
                body_type,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            Collider::new(ColliderShape::Terrain {}),
            terrain,
            Transform::from_position(at),
        ))
    }

    fn physics_sim(assets: Option<&std::path::Path>) -> Sim {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut().add_system("physics", physics_step);
        if let Some(dir) = assets {
            sim.resources
                .insert(engine_core::AssetsDir(dir.to_path_buf()));
        }
        sim
    }

    /// The heightfield is the terrain's own surface (ADR-0070): a ray
    /// straight down meets it at `TerrainGrid::height_at` everywhere, and a
    /// ball comes to rest on it.
    #[test]
    fn a_terrain_collider_is_the_surface_its_grid_describes() {
        let (dir, terrain) = terrain_store("surface");
        let grid = engine_assets::TerrainGrid::new(
            &engine_assets::heightmap::load_heightmap(
                &engine_assets::AssetStore::new(&dir),
                &terrain.heightmap,
            )
            .unwrap(),
            terrain.size,
            terrain.height_range,
        );
        let mut sim = physics_sim(Some(&dir));
        let origin = Vec3::new(5.0, 1.0, -3.0);
        let ground = spawn_terrain(&mut sim, terrain, BodyType::Fixed, origin);
        let ball = spawn_ball(&mut sim, 0.0);
        sim.world.get::<&mut Transform>(ball).unwrap().position =
            origin + Vec3::new(3.3, 12.0, 2.1);
        sim.step().unwrap();
        for (x, z) in [
            (0.0, 0.0),
            (-20.3, 7.7),
            (13.1, -9.9),
            (0.25, 0.75),
            (31.0, 15.0),
        ] {
            let state = sim.resources.required::<PhysicsState>();
            let hit = state
                .cast_ray(
                    origin + Vec3::new(x, 50.0, z),
                    Vec3::NEG_Y,
                    100.0,
                    Some(ball),
                )
                .expect("the terrain is under every point");
            assert_eq!(hit.entity, ground);
            let expected = origin.y + grid.height_at(x, z);
            assert!(
                (hit.point.y - expected).abs() < 1e-3,
                "({x}, {z}): {} vs {expected}",
                hit.point.y
            );
            let normal = grid.normal_at(x, z);
            assert!(hit.normal.dot(normal) > 0.999, "{} vs {normal}", hit.normal);
        }
        sim.run(240).unwrap();
        let rest = sim.world.get::<&Transform>(ball).unwrap().position;
        let below = origin.y + grid.height_at(rest.x - origin.x, rest.z - origin.z);
        assert!(
            rest.y - below > 0.4 && rest.y - below < 0.6,
            "{rest} over {below}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_terrain_collider_without_what_it_needs_fails_the_tick() {
        let (dir, terrain) = terrain_store("needs");
        // No store.
        let mut sim = physics_sim(None);
        spawn_terrain(&mut sim, terrain.clone(), BodyType::Fixed, Vec3::ZERO);
        assert_eq!(sim.step().unwrap_err().1.code, "PHYSICS_NO_ASSET_STORE");
        // A heightmap that isn't in it.
        let mut sim = physics_sim(Some(&dir));
        let missing = engine_core::Terrain {
            heightmap: "0".repeat(64),
            ..terrain.clone()
        };
        spawn_terrain(&mut sim, missing, BodyType::Fixed, Vec3::ZERO);
        assert_eq!(sim.step().unwrap_err().1.code, "ASSET_NOT_FOUND");
        // A moving body, a scaled Transform, no Terrain at all.
        let mut sim = physics_sim(Some(&dir));
        spawn_terrain(&mut sim, terrain.clone(), BodyType::Dynamic, Vec3::ZERO);
        let err = sim.step().unwrap_err().1;
        assert_eq!(err.code, "PHYSICS_INVALID_COLLIDER");
        assert!(err.message.contains("fixed body"), "{}", err.message);
        let mut sim = physics_sim(Some(&dir));
        let e = spawn_terrain(&mut sim, terrain, BodyType::Fixed, Vec3::ZERO);
        sim.world.get::<&mut Transform>(e).unwrap().scale = Vec3::splat(2.0);
        let err = sim.step().unwrap_err().1;
        assert!(err.message.contains("scale"), "{}", err.message);
        let mut sim = physics_sim(Some(&dir));
        sim.world.spawn((
            fixed_body(),
            Collider::new(ColliderShape::Terrain {}),
            Transform::default(),
        ));
        let err = sim.step().unwrap_err().1;
        assert!(err.message.contains("needs a Terrain"), "{}", err.message);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn build_collider_maps_capsule_shape_to_a_rapier_capsule() {
        let collider = Collider {
            shape: ColliderShape::Capsule {
                half_height: 1.0,
                radius: 0.3,
            },
            restitution: 0.0,
            friction: 0.5,
            sensor: false,
            membership: 1,
            filter: u32::MAX,
            offset: Vec3::ZERO,
        };
        let built = build_collider(&collider, None).build();
        let capsule = built
            .shape()
            .as_capsule()
            .expect("expected a capsule shape");
        assert_eq!(capsule.radius, 0.3);
        assert!(
            (capsule.height() - 2.0).abs() < 1e-6,
            "expected height = 2 * half_height = 2.0, got {}",
            capsule.height()
        );
    }

    #[test]
    fn build_collider_maps_cylinder_shape_to_an_upright_rapier_cylinder() {
        let built = build_collider(
            &Collider::new(ColliderShape::Cylinder {
                half_height: 0.45,
                radius: 0.28,
            }),
            None,
        )
        .build();
        let cylinder = built
            .shape()
            .as_cylinder()
            .expect("expected a cylinder shape");
        assert_eq!(cylinder.half_height, 0.45);
        assert_eq!(cylinder.radius, 0.28);
    }

    #[test]
    fn build_collider_places_the_shape_at_its_offset_relative_to_the_body() {
        let mut collider = Collider::new(ColliderShape::Sphere { radius: 0.5 });
        collider.offset = Vec3::new(0.25, 0.5, -1.0);
        let built = build_collider(&collider, None).build();
        assert_eq!(built.translation(), Vec3::new(0.25, 0.5, -1.0));
    }

    fn spawn_fixed(sim: &mut Sim, collider: Collider, transform: Transform) -> hecs::Entity {
        sim.world.spawn((
            RigidBody {
                body_type: BodyType::Fixed,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            collider,
            transform,
        ))
    }

    fn collider_world_translation(sim: &Sim, entity: hecs::Entity) -> Vec3 {
        let state = sim.resources.get::<PhysicsState>().unwrap();
        let handle = state.colliders[&entity];
        state.world.colliders.get(handle).unwrap().translation()
    }

    #[test]
    fn an_offset_turns_with_the_entity_rotation_but_ignores_its_scale() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut().add_system("physics", physics_step);
        let mut collider = Collider::new(ColliderShape::Box {
            half_extents: Vec3::splat(0.5),
        });
        collider.offset = Vec3::new(0.0, 2.0, 0.0);
        let mut transform = Transform::from_position(Vec3::new(1.0, 0.0, 0.0));
        // 90 degrees about +Z turns local +Y into world -X.
        transform.rotation = glam::Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
        transform.scale = Vec3::splat(10.0);
        let entity = spawn_fixed(&mut sim, collider, transform);

        sim.step().unwrap();

        let center = collider_world_translation(&sim, entity);
        assert!(
            (center - Vec3::new(-1.0, 0.0, 0.0)).length() < 1e-5,
            "expected the offset rotated into world -X and unscaled, got {center}"
        );
        // The entity itself stays where it was put.
        let position = sim.world.get::<&Transform>(entity).unwrap().position;
        assert_eq!(position, Vec3::new(1.0, 0.0, 0.0));
    }

    #[test]
    fn a_base_origin_dynamic_box_comes_to_rest_with_its_origin_on_the_ground() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut().add_system("physics", physics_step);
        spawn_ground(&mut sim);
        let mut collider = Collider::new(ColliderShape::Box {
            half_extents: Vec3::new(0.4, 0.5, 0.4),
        });
        collider.offset = Vec3::new(0.0, 0.5, 0.0);
        let crate_ = sim.world.spawn((
            RigidBody {
                body_type: BodyType::Dynamic,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            collider,
            Transform::from_position(Vec3::new(0.0, 2.0, 0.0)),
        ));

        sim.run(300).unwrap();

        // Ground top is at y=0.1; the box's bottom is the entity's origin.
        let resting_y = sim.world.get::<&Transform>(crate_).unwrap().position.y;
        assert!(
            (resting_y - 0.1).abs() < 0.02,
            "expected the box's origin (its base) to rest on the ground top at y=0.1, got y={resting_y}"
        );
    }

    #[test]
    fn a_ball_comes_to_rest_on_top_of_an_upright_base_origin_cylinder() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut().add_system("physics", physics_step);
        spawn_ground(&mut sim);
        let mut barrel = Collider::new(ColliderShape::Cylinder {
            half_height: 1.0,
            radius: 1.0,
        });
        barrel.offset = Vec3::new(0.0, 1.0, 0.0);
        spawn_fixed(&mut sim, barrel, Transform::from_position(Vec3::ZERO));
        let ball = spawn_ball(&mut sim, 5.0);

        sim.run(300).unwrap();

        // Flat cap at y=2 (offset 1 + half_height 1), ball radius 0.5. A
        // box/capsule/sphere stand-in would rest elsewhere or roll off.
        let resting = sim.world.get::<&Transform>(ball).unwrap().position;
        assert!(
            (resting.y - 2.5).abs() < 0.02 && resting.x.abs() < 1e-3 && resting.z.abs() < 1e-3,
            "expected the ball to rest on the cylinder's flat top at y=2.5, got {resting}"
        );
    }

    /// A half-space's surface is the entity's local XZ plane, through the
    /// collider's position: here offset 0.5 down from an entity at y=1.
    #[test]
    fn a_ball_comes_to_rest_on_a_half_space() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut().add_system("physics", physics_step);
        let mut ground = Collider::new(ColliderShape::HalfSpace {});
        ground.offset = Vec3::new(0.0, -0.5, 0.0);
        spawn_fixed(
            &mut sim,
            ground,
            Transform::from_position(Vec3::new(30.0, 1.0, -40.0)),
        );
        let ball = spawn_ball(&mut sim, 5.0);

        sim.run(300).unwrap();

        let resting = sim.world.get::<&Transform>(ball).unwrap().position;
        assert!(
            (resting.y - 1.0).abs() < 0.02,
            "expected the ball (radius 0.5) to rest on the plane at y=0.5, got {resting}"
        );
    }

    #[test]
    fn a_half_space_on_a_moving_body_fails_the_tick() {
        for body_type in [BodyType::Dynamic, BodyType::KinematicPositionBased] {
            let mut sim = Sim::new(0, 1.0 / 60.0);
            sim.scheduler_mut().add_system("physics", physics_step);
            sim.world.spawn((
                RigidBody {
                    body_type,
                    linear_damping: 0.0,
                    angular_damping: 0.0,
                },
                Collider::new(ColliderShape::HalfSpace {}),
                Transform::default(),
            ));
            let (_, error) = sim.step().unwrap_err();
            assert_eq!(error.code, "PHYSICS_INVALID_COLLIDER");
            assert!(
                error.message.contains("half_space") && error.message.contains("fixed"),
                "{}",
                error.message
            );
            assert_eq!(sim.tick, 0);
        }
    }

    fn fixed_body() -> RigidBody {
        RigidBody {
            body_type: BodyType::Fixed,
            linear_damping: 0.0,
            angular_damping: 0.0,
        }
    }

    /// ADR-0064: an entity physics can't place fails the tick, naming
    /// what it lacks, instead of being left out of the world silently.
    #[test]
    fn a_body_missing_part_of_its_set_fails_the_tick() {
        fn wall() -> Collider {
            Collider::new(ColliderShape::Box {
                half_extents: Vec3::ONE,
            })
        }
        type Spawn = fn(&mut Sim);
        let cases: [(&str, Spawn); 3] = [
            ("Transform", |sim| {
                sim.world.spawn((fixed_body(), wall()));
            }),
            ("RigidBody", |sim| {
                sim.world.spawn((wall(), Transform::default()));
            }),
            ("Collider", |sim| {
                sim.world.spawn((fixed_body(), Transform::default()));
            }),
        ];
        for (missing, spawn) in cases {
            let mut sim = Sim::new(0, 1.0 / 60.0);
            sim.scheduler_mut().add_system("physics", physics_step);
            spawn(&mut sim);
            let (_, error) = sim.step().unwrap_err();
            assert_eq!(error.code, "PHYSICS_BODY_INCOMPLETE", "{}", error.message);
            assert!(
                error.message.contains(&format!("but no {missing}")),
                "{}",
                error.message
            );
            assert_eq!(sim.tick, 0);
            let state = sim.resources.get::<PhysicsState>().unwrap();
            assert!(state.bodies.is_empty(), "nothing registered");
        }
    }

    /// A registered body whose entity loses its `Transform` (or its
    /// `Collider`) can no longer be written back or followed, so it fails
    /// too, rather than freezing where it was.
    #[test]
    fn a_registered_body_that_loses_its_transform_fails_the_tick() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut().add_system("physics", physics_step);
        let ball = spawn_ball(&mut sim, 5.0);
        sim.step().unwrap();
        sim.world.remove_one::<Transform>(ball).unwrap();
        let (_, error) = sim.step().unwrap_err();
        assert_eq!(error.code, "PHYSICS_BODY_INCOMPLETE");
        assert!(
            error.message.contains("but no Transform"),
            "{}",
            error.message
        );

        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut().add_system("physics", physics_step);
        let ball = spawn_ball(&mut sim, 5.0);
        sim.step().unwrap();
        sim.world.remove::<(RigidBody, Collider)>(ball).unwrap();
        let (_, error) = sim.step().unwrap_err();
        assert_eq!(error.code, "PHYSICS_BODY_INCOMPLETE");
        assert!(
            error.message.contains("a registered physics body")
                && error.message.contains("RigidBody or Collider"),
            "{}",
            error.message
        );
    }

    #[test]
    fn an_invalid_collider_built_in_rust_fails_the_tick_with_a_structured_code() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut().add_system("physics", physics_step);
        spawn_ground(&mut sim);
        let mut collider = Collider::new(ColliderShape::Cylinder {
            half_height: 0.5,
            radius: -0.3,
        });
        collider.offset = Vec3::ZERO;
        spawn_fixed(&mut sim, collider, Transform::from_position(Vec3::ZERO));

        let (system, error) = sim.step().unwrap_err();
        assert_eq!(system, "physics");
        assert_eq!(error.code, "PHYSICS_INVALID_COLLIDER");
        assert!(error.message.contains("radius"), "{}", error.message);
        assert_eq!(sim.tick, 0, "a failed tick isn't consumed");
        // Nothing was registered, not even the valid ground.
        assert!(sim
            .resources
            .get::<PhysicsState>()
            .unwrap()
            .bodies
            .is_empty());
    }

    #[test]
    fn build_collider_maps_sensor_and_collision_groups() {
        let collider = Collider {
            shape: ColliderShape::Sphere { radius: 0.5 },
            restitution: 0.0,
            friction: 0.5,
            sensor: true,
            membership: 4,
            filter: 8,
            offset: Vec3::ZERO,
        };
        let built = build_collider(&collider, None).build();
        assert!(built.is_sensor());
        let groups = built.collision_groups();
        assert_eq!(groups.memberships, rp::Group::from_bits_truncate(4));
        assert_eq!(groups.filter, rp::Group::from_bits_truncate(8));
    }

    #[test]
    fn collision_groups_with_no_shared_bits_let_bodies_pass_through_each_other() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut().add_system("physics", physics_step);
        sim.world.spawn((
            RigidBody {
                body_type: BodyType::Fixed,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            Collider {
                shape: ColliderShape::Box {
                    half_extents: Vec3::new(50.0, 0.1, 50.0),
                },
                restitution: 0.0,
                friction: 0.5,
                sensor: false,
                membership: 2, // GROUP_2
                filter: 2,     // only interacts with GROUP_2
                offset: Vec3::ZERO,
            },
            Transform::from_position(Vec3::ZERO),
        ));
        let ball = sim.world.spawn((
            RigidBody {
                body_type: BodyType::Dynamic,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            Collider {
                shape: ColliderShape::Sphere { radius: 0.5 },
                restitution: 0.0,
                friction: 0.5,
                sensor: false,
                membership: 1, // GROUP_1 — not in ground's filter (2)
                filter: u32::MAX,
                offset: Vec3::ZERO,
            },
            Transform::from_position(Vec3::new(0.0, 3.0, 0.0)),
        ));

        sim.run(300).unwrap(); // same duration as dynamic_body_comes_to_rest_on_fixed_ground

        let final_y = sim.world.get::<&Transform>(ball).unwrap().position.y;
        assert!(
            final_y < -5.0,
            "expected the ball to fall straight through the mismatched-group ground, got y={final_y}"
        );
    }

    #[test]
    fn collision_groups_with_shared_bits_still_collide() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut().add_system("physics", physics_step);
        sim.world.spawn((
            RigidBody {
                body_type: BodyType::Fixed,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            Collider {
                shape: ColliderShape::Box {
                    half_extents: Vec3::new(50.0, 0.1, 50.0),
                },
                restitution: 0.0,
                friction: 0.5,
                sensor: false,
                membership: 2, // GROUP_2
                filter: 1,     // interacts with GROUP_1
                offset: Vec3::ZERO,
            },
            Transform::from_position(Vec3::ZERO),
        ));
        let ball = sim.world.spawn((
            RigidBody {
                body_type: BodyType::Dynamic,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            Collider {
                shape: ColliderShape::Sphere { radius: 0.5 },
                restitution: 0.0,
                friction: 0.5,
                sensor: false,
                membership: 1, // GROUP_1 — in ground's filter (1)
                filter: 2,     // GROUP_2 — in ground's membership (2)
                offset: Vec3::ZERO,
            },
            Transform::from_position(Vec3::new(0.0, 3.0, 0.0)),
        ));

        sim.run(300).unwrap();

        let resting_y = sim.world.get::<&Transform>(ball).unwrap().position.y;
        assert!(
            (resting_y - 0.6).abs() < 0.05,
            "expected mutually-matching non-default groups to still collide and rest around y=0.6, got y={resting_y}"
        );
    }

    #[test]
    fn kinematic_body_pose_is_driven_by_set_kinematic_translation_not_the_solver() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut().add_system("physics", physics_step);
        let platform = spawn_kinematic(&mut sim, Vec3::new(0.0, 5.0, 0.0));

        sim.step().unwrap(); // registers the body at y=5.0

        // With no set_kinematic_translation call, gravity/the solver must NOT
        // move a kinematic body — unlike a dynamic body it has zero effective
        // mass for force purposes (see RigidBody::add_force's dynamic-only
        // guard), so nothing should touch its pose across many ticks.
        sim.run(30).unwrap();
        let untouched_y = sim.world.get::<&Transform>(platform).unwrap().position.y;
        assert!(
            (untouched_y - 5.0).abs() < 1e-5,
            "expected an undriven kinematic body to stay exactly where it was \
             registered (gravity/solver must not move it), got y={untouched_y}"
        );

        // Drive it externally; the next tick's Transform must equal EXACTLY
        // what was commanded, not something the solver derived independently.
        let target = Vec3::new(2.0, 9.0, -3.0);
        let moved = sim
            .resources
            .get_mut::<PhysicsState>()
            .unwrap()
            .set_kinematic_translation(platform, target);
        assert!(
            moved,
            "expected set_kinematic_translation to find the registered body"
        );

        sim.step().unwrap();
        let position = sim.world.get::<&Transform>(platform).unwrap().position;
        assert_eq!(
            position, target,
            "expected the kinematic body's Transform to be driven exactly by \
             set_kinematic_translation, not something the solver computed"
        );

        // And it must stay there next tick with no new command — proving the
        // pose isn't being reset or drifted by the solver on its own.
        sim.step().unwrap();
        let position_next_tick = sim.world.get::<&Transform>(platform).unwrap().position;
        assert_eq!(
            position_next_tick, target,
            "expected the kinematic body to hold its last commanded pose with \
             no further set_kinematic_translation calls"
        );
    }

    #[test]
    fn dynamic_body_falls_under_gravity() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut().add_system("physics", physics_step);
        let ball = spawn_ball(&mut sim, 10.0);

        sim.step().unwrap();
        let after_one_tick = sim.world.get::<&Transform>(ball).unwrap().position.y;
        assert!(
            after_one_tick < 10.0,
            "expected the ball to have fallen, got y={after_one_tick}"
        );
    }

    #[test]
    fn dynamic_body_comes_to_rest_on_fixed_ground() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut().add_system("physics", physics_step);
        spawn_ground(&mut sim);
        let ball = spawn_ball(&mut sim, 3.0);

        sim.run(300).unwrap();

        let resting_y = sim.world.get::<&Transform>(ball).unwrap().position.y;
        // Ground top is at y=0.1, ball radius 0.5: resting center ~= 0.6.
        assert!(
            (resting_y - 0.6).abs() < 0.05,
            "expected the ball to rest around y=0.6, got y={resting_y}"
        );
    }

    #[test]
    fn fixed_body_never_moves() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut().add_system("physics", physics_step);
        spawn_ground(&mut sim);
        let ground = sim.world.query::<&RigidBody>().iter().next().unwrap().0;

        sim.run(60).unwrap();

        let position = sim.world.get::<&Transform>(ground).unwrap().position;
        assert_eq!(position, Vec3::ZERO);
    }

    #[test]
    fn apply_force_accelerates_dynamic_body() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut().add_system("physics", physics_step);
        let ball = sim.world.spawn((
            RigidBody {
                body_type: BodyType::Dynamic,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            Collider {
                shape: ColliderShape::Sphere { radius: 0.5 },
                restitution: 0.0,
                friction: 0.5,
                sensor: false,
                membership: 1,
                filter: u32::MAX,
                offset: Vec3::ZERO,
            },
            Transform::from_position(Vec3::new(0.0, 100.0, 0.0)),
        ));

        // physics_step lazily registers a spawned entity into PhysicsState
        // on its first tick — apply_force needs that registration to have
        // happened before it can find a handle for `ball`.
        sim.step().unwrap();

        let applied = sim
            .resources
            .get_mut::<PhysicsState>()
            .expect("physics_step should have inserted PhysicsState by now")
            .apply_force(ball, Vec3::new(50.0, 0.0, 0.0), true);
        assert!(
            applied,
            "expected apply_force to find the now-registered body"
        );

        sim.step().unwrap();
        let x = sim.world.get::<&Transform>(ball).unwrap().position.x;
        assert!(
            x > 0.0,
            "expected a positive-X force to move the ball in +X, got x={x}"
        );
    }

    #[test]
    fn apply_force_on_unregistered_entity_is_a_silent_no_op() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        let ball = sim.world.spawn((
            RigidBody {
                body_type: BodyType::Dynamic,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            Collider {
                shape: ColliderShape::Sphere { radius: 0.5 },
                restitution: 0.0,
                friction: 0.5,
                sensor: false,
                membership: 1,
                filter: u32::MAX,
                offset: Vec3::ZERO,
            },
            Transform::from_position(Vec3::ZERO),
        ));

        // No `physics_step` has run, so nothing is registered yet.
        let mut state = PhysicsState::default();
        let applied = state.apply_force(ball, Vec3::new(1.0, 0.0, 0.0), true);
        assert!(
            !applied,
            "expected apply_force to no-op before physics_step registers the entity"
        );
    }

    #[test]
    fn apply_force_only_affects_the_tick_it_was_called_on() {
        // Regression test for the actual root cause of a reported bug
        // ("tapping a movement key shoots the ball all the way to the
        // nearest wall"): rapier's `add_force` does NOT clear itself after
        // stepping — its own doc comment on `reset_forces` says a force
        // "keeps being applied at every physics step until you change it
        // or clear it." Without `physics_step` calling `reset_forces` every
        // tick, one `apply_force` call would keep accelerating the body
        // forever, not just for the tick it was called on. `linear_damping`
        // is 0.0 here specifically so this test isolates *that* bug from
        // damping — X speed should be flat, not still rising, once
        // `apply_force` stops being called.
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut().add_system("physics", physics_step);
        let ball = sim.world.spawn((
            RigidBody {
                body_type: BodyType::Dynamic,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            Collider {
                shape: ColliderShape::Sphere { radius: 0.5 },
                restitution: 0.0,
                friction: 0.5,
                sensor: false,
                membership: 1,
                filter: u32::MAX,
                offset: Vec3::ZERO,
            },
            Transform::from_position(Vec3::new(0.0, 100.0, 0.0)),
        ));

        sim.step().unwrap(); // registers the body
        sim.resources
            .get_mut::<PhysicsState>()
            .unwrap()
            .apply_force(ball, Vec3::new(200.0, 0.0, 0.0), true);
        sim.step().unwrap(); // consumes the force for exactly this tick

        let linvel_x = |sim: &Sim| {
            let state = sim.resources.get::<PhysicsState>().unwrap();
            let handle = *state.bodies.get(&ball).unwrap();
            state.world.bodies.get(handle).unwrap().linvel().x
        };
        let speed_after_one_tick = linvel_x(&sim);

        // No more `apply_force` calls — with zero damping, X speed should
        // stay flat (only gravity, purely on Y, is still acting).
        sim.run(10).unwrap();
        let speed_after_more_ticks = linvel_x(&sim);

        assert!(
            (speed_after_more_ticks - speed_after_one_tick).abs() < 0.01,
            "expected X speed to stay constant once apply_force stopped being \
             called: speed_after_one_tick={speed_after_one_tick}, \
             speed_after_more_ticks={speed_after_more_ticks}"
        );
    }

    #[test]
    fn linear_damping_decelerates_a_body_once_no_force_is_applied() {
        // Regression test for a reported bug: a ball given a brief tap of
        // force would coast at that speed indefinitely (a rolling contact
        // loses very little speed to plain Coulomb friction) instead of
        // slowing down, "shooting" all the way to the nearest wall.
        // `linear_damping` is the fix — assert it actually decelerates a
        // body with no force being applied, not just that it's threaded
        // through to rapier without checking the resulting behavior.
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut().add_system("physics", physics_step);
        let ball = sim.world.spawn((
            RigidBody {
                body_type: BodyType::Dynamic,
                linear_damping: 4.0,
                angular_damping: 0.0,
            },
            Collider {
                shape: ColliderShape::Sphere { radius: 0.5 },
                restitution: 0.0,
                friction: 0.5,
                sensor: false,
                membership: 1,
                filter: u32::MAX,
                offset: Vec3::ZERO,
            },
            Transform::from_position(Vec3::new(0.0, 50.0, 0.0)),
        ));

        // Register the body, then give it a one-tick horizontal impulse.
        sim.step().unwrap();
        sim.resources
            .get_mut::<PhysicsState>()
            .unwrap()
            .apply_force(ball, Vec3::new(200.0, 0.0, 0.0), true);
        sim.step().unwrap();

        let linvel_x = |sim: &Sim| {
            let state = sim.resources.get::<PhysicsState>().unwrap();
            let handle = *state.bodies.get(&ball).unwrap();
            state.world.bodies.get(handle).unwrap().linvel().x
        };
        let speed_right_after_impulse = linvel_x(&sim);
        assert!(
            speed_right_after_impulse > 0.0,
            "expected the impulse to give the ball positive X speed, got {speed_right_after_impulse}"
        );

        // No more force applied — with damping, speed should drop
        // substantially (an undamped body would keep coasting at roughly
        // the same speed indefinitely).
        sim.run(30).unwrap();
        let speed_after_coasting = linvel_x(&sim);
        assert!(
            speed_after_coasting < speed_right_after_impulse * 0.5,
            "expected linear_damping to noticeably slow the ball down: \
             speed_right_after_impulse={speed_right_after_impulse}, \
             speed_after_coasting={speed_after_coasting}"
        );
    }

    #[test]
    fn despawning_an_entity_evicts_its_physics_body() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut().add_system("physics", physics_step);
        let ball = spawn_ball(&mut sim, 10.0);

        sim.step().unwrap(); // registers the body
        assert!(
            sim.resources
                .get::<PhysicsState>()
                .unwrap()
                .bodies
                .contains_key(&ball),
            "expected the body to be registered after its first tick"
        );

        sim.world.despawn(ball).unwrap();
        sim.step().unwrap(); // evict_despawned should now run and remove it

        assert!(
            !sim.resources
                .get::<PhysicsState>()
                .unwrap()
                .bodies
                .contains_key(&ball),
            "expected the despawned entity's body to be evicted"
        );
    }

    #[test]
    fn same_seed_and_ticks_produce_identical_output() {
        let run = || {
            let mut sim = Sim::new(0, 1.0 / 60.0);
            sim.scheduler_mut().add_system("physics", physics_step);
            spawn_ground(&mut sim);
            let ball = spawn_ball(&mut sim, 5.0);
            sim.run(120).unwrap();
            let position = sim.world.get::<&Transform>(ball).unwrap().position;
            position
        };

        assert_eq!(run(), run());
    }

    /// A system that swings `door` open about +Y by `rate` radians a tick,
    /// by writing its `Transform` (ADR-0059).
    fn swing(sim: &mut Sim, door: hecs::Entity, rate: f32) {
        let mut transform = sim.world.get::<&mut Transform>(door).unwrap();
        transform.rotation = glam::Quat::from_rotation_y(rate) * transform.rotation;
    }

    #[test]
    fn a_kinematic_body_follows_its_written_transform_and_its_collider_with_it() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut().add_system("physics", physics_step);
        // A 2 m leaf hinged at its origin, its box offset half a leaf along +X.
        let mut collider = Collider::new(ColliderShape::Box {
            half_extents: Vec3::new(1.0, 1.0, 0.05),
        });
        collider.offset = Vec3::new(1.0, 1.0, 0.0);
        let door = sim.world.spawn((
            RigidBody {
                body_type: BodyType::KinematicPositionBased,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            collider,
            Transform::from_position(Vec3::new(0.0, 0.0, 0.0)),
        ));
        sim.step().unwrap();
        assert!(
            (collider_world_translation(&sim, door) - Vec3::new(1.0, 1.0, 0.0)).length() < 1e-5
        );

        // Written after physics ran, as a script would be: the next step
        // takes it, and leaves the Transform exactly as written.
        let quarter = glam::Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let written = Transform {
            position: Vec3::new(0.5, 0.0, 0.0),
            rotation: quarter,
            scale: Vec3::ONE,
        };
        *sim.world.get::<&mut Transform>(door).unwrap() = written;
        sim.step().unwrap();
        let after = *sim.world.get::<&Transform>(door).unwrap();
        assert_eq!(after.position, written.position);
        assert!(
            after.rotation.dot(quarter).abs() > 1.0 - 1e-6,
            "{}",
            after.rotation
        );
        // +X turned a quarter about +Y is -Z.
        let center = collider_world_translation(&sim, door);
        assert!(
            (center - Vec3::new(0.5, 1.0, -1.0)).length() < 1e-5,
            "{center}"
        );

        // Nothing written: it stays.
        sim.run(10).unwrap();
        assert_eq!(
            sim.world.get::<&Transform>(door).unwrap().position,
            written.position
        );
        assert!((collider_world_translation(&sim, door) - center).length() < 1e-5);
    }

    #[test]
    fn a_door_written_open_pushes_a_dynamic_ball_out_of_its_way() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut().add_system("physics", physics_step);
        spawn_ground(&mut sim);
        let mut collider = Collider::new(ColliderShape::Box {
            half_extents: Vec3::new(1.0, 1.0, 0.05),
        });
        collider.offset = Vec3::new(1.0, 1.0, 0.0);
        let door = sim.world.spawn((
            RigidBody {
                body_type: BodyType::KinematicPositionBased,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            collider,
            Transform::from_position(Vec3::new(0.0, 0.1, 0.0)),
        ));
        // A ball resting 0.7 m behind the leaf's middle, in the swing's path.
        let ball = spawn_ball(&mut sim, 0.6);
        sim.world.get::<&mut Transform>(ball).unwrap().position = Vec3::new(1.0, 0.6, -0.7);
        sim.run(30).unwrap();
        let before = sim.world.get::<&Transform>(ball).unwrap().position;

        for _ in 0..60 {
            swing(&mut sim, door, std::f32::consts::FRAC_PI_2 / 60.0);
            sim.step().unwrap();
        }
        let after = sim.world.get::<&Transform>(ball).unwrap().position;
        assert!(
            (after - before).length() > 0.3,
            "the ball should have been swept along, it went from {before} to {after}"
        );
    }

    #[test]
    fn moving_a_fixed_or_dynamic_body_by_its_transform_fails_the_tick() {
        for body_type in [BodyType::Fixed, BodyType::Dynamic] {
            let mut sim = Sim::new(0, 1.0 / 60.0);
            sim.scheduler_mut().add_system("physics", physics_step);
            let entity = sim.world.spawn((
                RigidBody {
                    body_type,
                    linear_damping: 0.0,
                    angular_damping: 0.0,
                },
                Collider::new(ColliderShape::Sphere { radius: 0.5 }),
                Transform::from_position(Vec3::new(0.0, 5.0, 0.0)),
            ));
            sim.step().unwrap();
            // Scale alone isn't a move: colliders don't scale.
            sim.world.get::<&mut Transform>(entity).unwrap().scale = Vec3::splat(2.0);
            sim.step().unwrap();

            sim.world.get::<&mut Transform>(entity).unwrap().position.x += 1.0;
            let (system, error) = sim.step().unwrap_err();
            assert_eq!(system, "physics");
            assert_eq!(error.code, "PHYSICS_BODY_NOT_KINEMATIC");
            assert!(
                error.message.contains("kinematic_position_based"),
                "{}",
                error.message
            );
        }
    }

    #[test]
    fn a_transform_written_and_a_target_staged_in_one_tick_conflict() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut().add_system("physics", physics_step);
        let mover = spawn_kinematic(&mut sim, Vec3::new(0.0, 2.0, 0.0));
        sim.step().unwrap();

        // Either on its own is fine.
        sim.resources
            .get_mut::<PhysicsState>()
            .unwrap()
            .set_kinematic_translation(mover, Vec3::new(1.0, 2.0, 0.0));
        sim.step().unwrap();
        sim.world.get::<&mut Transform>(mover).unwrap().position.x = 2.0;
        sim.step().unwrap();
        assert_eq!(
            sim.world.get::<&Transform>(mover).unwrap().position,
            Vec3::new(2.0, 2.0, 0.0)
        );

        sim.world.get::<&mut Transform>(mover).unwrap().position.x = 3.0;
        sim.resources
            .get_mut::<PhysicsState>()
            .unwrap()
            .set_kinematic_translation(mover, Vec3::new(4.0, 2.0, 0.0));
        let (_, error) = sim.step().unwrap_err();
        assert_eq!(error.code, "PHYSICS_POSE_CONFLICT");
    }

    #[test]
    fn an_invalid_written_pose_fails_the_tick() {
        for bad in [
            Transform::from_position(Vec3::new(f32::NAN, 0.0, 0.0)),
            Transform {
                rotation: glam::Quat::from_xyzw(0.0, 0.0, 0.0, 0.0),
                ..Transform::default()
            },
        ] {
            let mut sim = Sim::new(0, 1.0 / 60.0);
            sim.scheduler_mut().add_system("physics", physics_step);
            let mover = spawn_kinematic(&mut sim, Vec3::new(0.0, 2.0, 0.0));
            sim.step().unwrap();
            *sim.world.get::<&mut Transform>(mover).unwrap() = bad;
            let (_, error) = sim.step().unwrap_err();
            assert_eq!(error.code, "PHYSICS_INVALID_POSE");
        }
    }

    #[test]
    fn a_new_body_with_an_invalid_pose_fails_the_tick_that_registers_it() {
        for bad in [
            Transform::from_position(Vec3::new(0.0, f32::INFINITY, 0.0)),
            Transform {
                rotation: glam::Quat::from_xyzw(f32::NAN, 0.0, 0.0, 1.0),
                ..Transform::default()
            },
        ] {
            let mut sim = Sim::new(0, 1.0 / 60.0);
            sim.scheduler_mut().add_system("physics", physics_step);
            let ball = spawn_ball(&mut sim, 1.0);
            *sim.world.get::<&mut Transform>(ball).unwrap() = bad;
            let (_, error) = sim.step().unwrap_err();
            assert_eq!(error.code, "PHYSICS_INVALID_POSE");
        }
    }

    #[test]
    fn a_body_built_in_rust_with_a_bad_damping_fails_the_tick() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut().add_system("physics", physics_step);
        let ball = spawn_ball(&mut sim, 1.0);
        sim.world
            .get::<&mut RigidBody>(ball)
            .unwrap()
            .linear_damping = f32::NAN;
        let (_, error) = sim.step().unwrap_err();
        assert_eq!(error.code, "PHYSICS_INVALID_BODY");
        assert!(
            error.message.contains("linear_damping"),
            "{}",
            error.message
        );
    }

    #[test]
    fn a_swinging_door_is_deterministic() {
        let run = || {
            let mut sim = Sim::new(0, 1.0 / 60.0);
            sim.scheduler_mut().add_system("physics", physics_step);
            spawn_ground(&mut sim);
            let door = spawn_kinematic(&mut sim, Vec3::new(0.0, 1.0, 0.0));
            let ball = spawn_ball(&mut sim, 3.0);
            for _ in 0..120 {
                swing(&mut sim, door, 0.01);
                sim.step().unwrap();
            }
            let door = *sim.world.get::<&Transform>(door).unwrap();
            let ball = *sim.world.get::<&Transform>(ball).unwrap();
            (door.rotation.to_array(), ball.position.to_array())
        };
        assert_eq!(run(), run());
    }
}
