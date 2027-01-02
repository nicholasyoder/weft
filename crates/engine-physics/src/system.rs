use std::collections::{BTreeMap, HashMap, HashSet};

use engine_core::entity_label;
use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::{ChildOf, Transform};
use rapier3d::prelude as rp;

use crate::character::CharacterSettings;
use crate::components::{BodyType, Collider, ColliderShape, InitialVelocity, RigidBody};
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
    /// Entity -> its collider's rapier handle, which rapier's queries and
    /// narrow phase are keyed on. Registered and evicted with `bodies`.
    pub(crate) colliders: HashMap<hecs::Entity, rp::ColliderHandle>,
    /// The reverse of `colliders` — a raycast/overlap hit only gives back a
    /// `ColliderHandle`; this is what resolves it to the owning `Entity`.
    pub(crate) entity_by_collider: HashMap<rp::ColliderHandle, hecs::Entity>,
    /// What each registered body was built from, compared with its
    /// entity's components at every sync: a difference is rebuilt in
    /// place (ADR-0080).
    built: HashMap<hecs::Entity, Built>,
    /// The terrain colliders among `colliders`, by entity id
    /// (`Entity::to_bits`): rays ask them apart (ADR-0131).
    pub(crate) terrains: BTreeMap<u64, rp::ColliderHandle>,
    /// Every registered body that isn't fixed, by entity id, which is the
    /// order a step goes through them in. The fixed ones, a town's worth,
    /// are only looked at when something writes them (ADR-0132).
    moving: BTreeMap<u64, rp::RigidBodyHandle>,
    /// What the last complete sync read of the world.
    synced: Synced,
    /// A change stamp taken as `follow_written_transforms` last finished:
    /// a fixed body's `Transform` written since has a newer one.
    followed_at: u64,
    /// Goes up whenever a fixed body comes, goes or changes
    /// ([`Self::fixed_revision`]).
    pub(crate) fixed_revision: u64,
    /// Bodies registered since the last step. A `Transform` written before
    /// a body's first step is where it starts, whatever its type
    /// (ADR-0080), as it was when bodies were only registered inside
    /// `physics_step`.
    unstepped: HashSet<hecs::Entity>,
    /// Kinematic bodies given a target through this API
    /// (`set_kinematic_translation`, `set_character_rotation`,
    /// `move_character*`) since the last step, and which part of the pose.
    /// A body in here whose `Transform` was also written is two writers
    /// disagreeing about one pose: `physics_step` fails with
    /// `PHYSICS_POSE_CONFLICT` (ADR-0059), and so does a second target for
    /// the same part (ADR-0080). Only looked up, so its iteration order
    /// never matters.
    pub(crate) staged: HashMap<hecs::Entity, Staged>,
    /// Synced per-body [`CharacterSettings`] (ADR-0094), read by
    /// `move_character` and updated on every `physics_sync` / `physics_step`.
    pub(crate) character_settings: HashMap<hecs::Entity, CharacterSettings>,
    /// The collider entity each kinematic character last stood on during
    /// `move_character`.
    pub(crate) character_ground: HashMap<hecs::Entity, hecs::Entity>,
    /// Living entities taken out of physics by removing their `RigidBody`
    /// or `Collider` (ADR-0124). What's left of the pair, and their
    /// `CharacterSettings`, wait there for the rest to come back; on an
    /// entity that never was a body, they're a mistake
    /// (`PHYSICS_BODY_INCOMPLETE`).
    released: HashSet<hecs::Entity>,
    /// Each `ChildOf` entity's parent (ADR-0125), as of the last sync.
    parents: HashMap<hecs::Entity, hecs::Entity>,
}

/// An archetype's change stamps (ADR-0077): equal ones mean the same
/// entities with the same components, as far as physics reads them.
#[derive(Clone, Copy, PartialEq)]
struct ArchetypeStamps {
    /// Which entities it holds.
    structure: u64,
    /// Its `RigidBody`, `Collider`, `Transform` and `Terrain` (0 for one
    /// it lacks).
    columns: [u64; 4],
}

impl ArchetypeStamps {
    fn of(a: &hecs::Archetype) -> Self {
        fn stamp<T: hecs::Component>(a: &hecs::Archetype) -> u64 {
            a.change_stamp::<T>().unwrap_or(0)
        }
        Self {
            structure: a.structure_stamp(),
            columns: [
                stamp::<RigidBody>(a),
                stamp::<Collider>(a),
                stamp::<Transform>(a),
                stamp::<engine_core::Terrain>(a),
            ],
        }
    }
}

/// What the last complete sync read: every archetype's stamps, in the
/// world's order, and a stamp taken as it began, which a row written since
/// is newer than.
#[derive(Default)]
struct Synced {
    archetypes: Vec<ArchetypeStamps>,
    at: u64,
}

/// What a sync has to do with one entity of an archetype.
#[derive(Clone, Copy, PartialEq)]
enum Row {
    /// Nothing wrote it since the last sync.
    Untouched,
    /// Registered, and maybe written since.
    Written,
    /// Its archetype gained, lost or moved entities since: it may be new.
    Unknown,
}

/// Marks the rows of `archetype` that may have had a `T` written since
/// `since`, in `rows`, one for each. Only means anything while its entities
/// are the same.
fn mark_written<T: hecs::Component>(archetype: &hecs::Archetype, since: u64, rows: &mut [Row]) {
    if let Some(stamps) = archetype.row_change_stamps::<T>() {
        for (row, stamp) in rows.iter_mut().zip(stamps) {
            if stamp > since {
                *row = Row::Written;
            }
        }
    }
}

/// Which parts of a kinematic body's next pose were set this tick.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Staged {
    pub(crate) translation: bool,
    pub(crate) rotation: bool,
}

/// The components a rapier body and collider were built from (ADR-0080).
#[derive(Debug, Clone, PartialEq)]
struct Built {
    body: RigidBody,
    collider: Collider,
    /// For a terrain collider: what of its entity's `Terrain` (and
    /// `Transform`) shapes it. `None` for any other shape, and for a
    /// terrain collider whose entity has no `Terrain` (which fails).
    terrain: Option<TerrainSource>,
    /// For a mesh collider: its `Transform`'s scale, which scales it.
    mesh_scale: Option<glam::Vec3>,
}

#[derive(Debug, Clone, PartialEq)]
struct TerrainSource {
    heightmap: String,
    size: [f32; 2],
    height_range: [f32; 2],
    /// Checked to be 1 whenever it changes: a heightfield doesn't scale.
    scale: glam::Vec3,
}

impl Built {
    /// What `entity` would be built from now.
    fn of(
        world: &hecs::World,
        entity: hecs::Entity,
        body: RigidBody,
        collider: Collider,
        transform: &Transform,
    ) -> Self {
        let terrain = match collider.shape {
            ColliderShape::Terrain {} => {
                world
                    .get::<&engine_core::Terrain>(entity)
                    .ok()
                    .map(|t| TerrainSource {
                        heightmap: t.heightmap.clone(),
                        size: t.size,
                        height_range: t.height_range,
                        scale: transform.scale,
                    })
            }
            _ => None,
        };
        let is_mesh = matches!(collider.shape, ColliderShape::Mesh { .. });
        Self {
            body,
            collider,
            terrain,
            mesh_scale: is_mesh.then_some(transform.scale),
        }
    }

    fn same_shape(&self, other: &Built) -> bool {
        self.collider.shape == other.collider.shape
            && self.terrain == other.terrain
            && self.mesh_scale == other.mesh_scale
    }
}

impl PhysicsState {
    /// `entity`'s rapier body and collider, or `PHYSICS_UNKNOWN_BODY`
    /// (ADR-0080): bodies are registered at the start of every tick and
    /// by `physics_step`, so this fails for an entity that isn't a body or
    /// one spawned since. The error names the raw id; a caller with the
    /// world can relabel it by the entity's scene name.
    pub(crate) fn body(
        &self,
        entity: hecs::Entity,
    ) -> Result<(rp::RigidBodyHandle, rp::ColliderHandle), PhysicsError> {
        match (self.bodies.get(&entity), self.colliders.get(&entity)) {
            (Some(&body), Some(&collider)) if self.world.bodies.contains(body) => {
                Ok((body, collider))
            }
            _ => Err(PhysicsError::UnknownBody {
                entity: format!("{entity:?}"),
            }),
        }
    }

    /// Whether `entity` is `other`, or a child of it, or of a child of it.
    pub(crate) fn is_on(&self, mut entity: hecs::Entity, other: hecs::Entity) -> bool {
        // No longer than the chains `place_children` has followed.
        for _ in 0..=self.parents.len() {
            if entity == other {
                return true;
            }
            match self.parents.get(&entity) {
                Some(&parent) => entity = parent,
                None => return false,
            }
        }
        false
    }

    /// Whether `entity` has a registered body (see [`Self::body`]).
    pub fn has_body(&self, entity: hecs::Entity) -> bool {
        self.body(entity).is_ok()
    }

    /// `entity`'s body, failing with `PHYSICS_BODY_NOT_KINEMATIC` unless
    /// it's `kinematic_position_based`: rapier ignores a kinematic target
    /// on any other body.
    pub(crate) fn kinematic_body(
        &self,
        entity: hecs::Entity,
    ) -> Result<(rp::RigidBodyHandle, rp::ColliderHandle), PhysicsError> {
        let handles = self.body(entity)?;
        let body = &self.world.bodies[handles.0];
        if !body.is_kinematic() {
            return Err(PhysicsError::BodyNotKinematic {
                entity: format!("{entity:?}"),
                body_type: body_type_name(body).to_string(),
                action: "it was given a kinematic target".to_string(),
            });
        }
        Ok(handles)
    }

    /// Records that `entity`'s next translation and/or rotation was set
    /// this tick, failing with `PHYSICS_POSE_CONFLICT` if either part
    /// already was (ADR-0080): the second target would silently replace
    /// the first.
    pub(crate) fn stage(
        &mut self,
        entity: hecs::Entity,
        translation: bool,
        rotation: bool,
    ) -> Result<(), PhysicsError> {
        let staged = self.staged.entry(entity).or_default();
        let twice = match (
            translation && staged.translation,
            rotation && staged.rotation,
        ) {
            (true, _) => Some("translation"),
            (_, true) => Some("rotation"),
            _ => None,
        };
        if let Some(part) = twice {
            return Err(PhysicsError::PoseConflict {
                entity: format!("{entity:?}"),
                reason: format!(
                    "it was given a second {part} target through PhysicsState in one tick"
                ),
            });
        }
        staged.translation |= translation;
        staged.rotation |= rotation;
        Ok(())
    }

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
    /// Fails with `PHYSICS_UNKNOWN_BODY` if `entity` has no registered
    /// body, and `PHYSICS_BODY_NOT_DYNAMIC` if it isn't dynamic (rapier
    /// would ignore the force) (ADR-0080).
    pub fn apply_force(
        &mut self,
        entity: hecs::Entity,
        force: glam::Vec3,
        wake_up: bool,
    ) -> Result<(), PhysicsError> {
        self.dynamic_body(entity, "a force")?
            .add_force(force, wake_up);
        Ok(())
    }

    /// `entity`'s body, failing with `PHYSICS_BODY_NOT_DYNAMIC` unless
    /// it's dynamic: rapier ignores a push on any other. `given` is what
    /// it was given, for the error.
    fn dynamic_body(
        &mut self,
        entity: hecs::Entity,
        given: &'static str,
    ) -> Result<&mut rp::RigidBody, PhysicsError> {
        let (handle, _) = self.body(entity)?;
        let body = &mut self.world.bodies[handle];
        if !body.is_dynamic() {
            return Err(PhysicsError::BodyNotDynamic {
                entity: format!("{entity:?}"),
                body_type: body_type_name(body).to_string(),
                given,
            });
        }
        Ok(body)
    }

    /// Kicks `entity`'s dynamic body once (ADR-0119): its velocity changes
    /// at once by `impulse` (newton-seconds) over its [`Self::mass`],
    /// whichever side of `physics` the caller runs on, and it wakes. Use
    /// it for a hit or a blast, and [`Self::apply_force`] for a push that
    /// lasts.
    ///
    /// Fails with `PHYSICS_UNKNOWN_BODY` if `entity` has no registered
    /// body (one spawned this tick has none yet: give it an
    /// [`InitialVelocity`]), `PHYSICS_BODY_NOT_DYNAMIC` if it isn't
    /// dynamic, and `PHYSICS_INVALID_IMPULSE` if `impulse` isn't finite.
    pub fn apply_impulse(
        &mut self,
        entity: hecs::Entity,
        impulse: glam::Vec3,
    ) -> Result<(), PhysicsError> {
        let body = self.dynamic_body(entity, "an impulse")?;
        check_impulse(entity, "the impulse", impulse)?;
        body.apply_impulse(impulse, true);
        Ok(())
    }

    /// [`Self::apply_impulse`] at the world point `point`, so one off the
    /// body's centre of mass turns it too.
    pub fn apply_impulse_at_point(
        &mut self,
        entity: hecs::Entity,
        impulse: glam::Vec3,
        point: glam::Vec3,
    ) -> Result<(), PhysicsError> {
        let body = self.dynamic_body(entity, "an impulse")?;
        check_impulse(entity, "the impulse", impulse)?;
        check_impulse(entity, "the point", point)?;
        body.apply_impulse_at_point(impulse, point, true);
        Ok(())
    }

    /// Spins `entity`'s dynamic body once, by `impulse` about each world
    /// axis (newton-metre-seconds). It fails as [`Self::apply_impulse`]
    /// does.
    pub fn apply_torque_impulse(
        &mut self,
        entity: hecs::Entity,
        impulse: glam::Vec3,
    ) -> Result<(), PhysicsError> {
        let body = self.dynamic_body(entity, "an impulse")?;
        check_impulse(entity, "the impulse", impulse)?;
        body.apply_torque_impulse(impulse, true);
        Ok(())
    }

    /// Sets a `KinematicPositionBased` body's target translation for the
    /// next physics step. Rapier computes the velocity needed to reach it
    /// and applies it exactly — nothing else in the solver ever touches a
    /// kinematic body's pose, so whatever was set here is exactly what
    /// `physics_step`'s pose write-back copies into `Transform` next tick.
    ///
    /// Fails with `PHYSICS_UNKNOWN_BODY` for an entity without a body,
    /// `PHYSICS_BODY_NOT_KINEMATIC` for a body that isn't kinematic, and
    /// `PHYSICS_POSE_CONFLICT` for a second translation target in a tick
    /// (ADR-0080).
    pub fn set_kinematic_translation(
        &mut self,
        entity: hecs::Entity,
        translation: glam::Vec3,
    ) -> Result<(), PhysicsError> {
        let (handle, _) = self.kinematic_body(entity)?;
        self.stage(entity, true, false)?;
        self.world.bodies[handle].set_next_kinematic_translation(translation);
        Ok(())
    }

    /// Puts `entity`'s body at `position`, and turned by `rotation` if
    /// there's one, at once and at rest: nothing between there and here is
    /// pushed or hit (ADR-0128). Its `Transform` is written too, and what's
    /// `ChildOf` it comes along, bodies and all. At any point in a tick,
    /// before or after "physics": a move already given to it this tick is
    /// dropped, one given after starts from here, and every query finds it
    /// here.
    ///
    /// Fails, with nothing moved, with `PHYSICS_UNKNOWN_BODY` for an entity
    /// without a body, `PHYSICS_BODY_NOT_KINEMATIC` for a fixed one, and
    /// `PHYSICS_INVALID_POSE`.
    pub fn teleport(
        &mut self,
        world: &mut hecs::World,
        entity: hecs::Entity,
        position: glam::Vec3,
        rotation: Option<glam::Quat>,
    ) -> Result<(), SystemError> {
        let (handle, _) = self.body(entity).map_err(|e| e.named(world, entity))?;
        let body = &self.world.bodies[handle];
        if body.is_fixed() {
            return Err(PhysicsError::BodyNotKinematic {
                entity: entity_label(world, entity),
                body_type: body_type_name(body).to_string(),
                action: "it was teleported".to_string(),
            }
            .into());
        }
        let mut to = Transform {
            position,
            rotation: rotation.unwrap_or(*body.rotation()),
            ..Transform::default()
        };
        let length = check_pose(world, entity, &to)?;
        if rotation.is_some() {
            to.rotation /= length;
        }
        self.put(world, entity, to);
        if world.query::<&ChildOf>().iter().next().is_none() {
            return Ok(());
        }
        engine_core::place_children(world)?;
        let mut children: Vec<(hecs::Entity, Transform)> = world
            .query::<(&ChildOf, &Transform)>()
            .iter()
            .filter(|&(e, _)| e != entity && self.bodies.contains_key(&e) && self.is_on(e, entity))
            .map(|(e, (_, t))| (e, *t))
            .collect();
        children.sort_by_key(|(e, _)| e.to_bits());
        for (child, at) in children {
            self.put(world, child, at);
        }
        Ok(())
    }

    /// Immediately places a kinematic, query-only (`filter == 0`) collider
    /// entity at `(position, rotation)` and refreshes its query pipeline index
    /// so raycasts and shape casts see the exact posed joint on the same tick
    /// (ADR-0098 revisit for `AttachedTo` hitboxes).
    pub fn sync_attached_hitbox(
        &mut self,
        entity: hecs::Entity,
        position: glam::Vec3,
        rotation: glam::Quat,
    ) -> Result<(), PhysicsError> {
        let (handle, collider_handle) = self.body(entity)?;
        if !position.is_finite() || !rotation.is_finite() || rotation.length_squared() < 1e-12 {
            return Err(PhysicsError::InvalidQuery {
                reason: format!(
                    "attached hitbox pose must be finite (pos={position}, rot={rotation})"
                ),
            });
        }
        let body = &self.world.bodies[handle];
        if !body.is_kinematic() {
            return Err(PhysicsError::BodyNotKinematic {
                entity: format!("{entity:?}"),
                body_type: body_type_name(body).to_string(),
                action: "an AttachedTo hitbox must be kinematic_position_based".to_string(),
            });
        }
        let filter_bits = self.world.colliders[collider_handle]
            .collision_groups()
            .filter
            .bits();
        if filter_bits != 0 {
            return Err(PhysicsError::InvalidCollider {
                entity: format!("{entity:?}"),
                reason: format!(
                    "an AttachedTo hitbox collider must have filter = 0 (query-only), got {filter_bits}"
                ),
            });
        }
        let pose = rp::Pose::from_parts(position, rotation.normalize());
        let body = &mut self.world.bodies[handle];
        body.set_position(pose, true);
        self.staged.remove(&entity);
        self.world
            .bodies
            .propagate_modified_body_positions_to_colliders(&mut self.world.colliders);
        self.index_for_queries(collider_handle);
        Ok(())
    }

    /// `entity`'s body and `Transform` at `to`'s place, at rest.
    fn put(&mut self, world: &hecs::World, entity: hecs::Entity, to: Transform) {
        let (handle, collider) = (self.bodies[&entity], self.colliders[&entity]);
        let body = &mut self.world.bodies[handle];
        // Where it goes next too, for a kinematic one.
        body.set_position(rp::Pose::from_parts(to.position, to.rotation), true);
        if body.is_dynamic() {
            body.set_linvel(glam::Vec3::ZERO, true);
            body.set_angvel(glam::Vec3::ZERO, true);
        }
        let (position, rotation) = (body.translation(), *body.rotation());
        self.staged.remove(&entity);
        self.world
            .bodies
            .propagate_modified_body_positions_to_colliders(&mut self.world.colliders);
        self.index_for_queries(collider);
        if let Ok(mut transform) = world.get::<&mut Transform>(entity) {
            transform.position = position;
            transform.rotation = rotation;
        }
    }

    /// Registers, rebuilds and evicts bodies to match the world (ADR-0080):
    /// evicts the bodies of entities that were despawned or lost their
    /// `RigidBody` or `Collider` (ADR-0124), fails on an incomplete body,
    /// rebuilds in place every registered body whose `RigidBody`,
    /// `Collider` or terrain changed, and registers every new complete
    /// body. Every change is checked before any is made, so a failing sync
    /// leaves rapier as it was. Runs at the start of every tick
    /// ([`physics_sync`]) and again at the start of [`physics_step`]. Each
    /// [`InitialVelocity`] is given to its body and removed (ADR-0119).
    fn sync(
        &mut self,
        world: &mut hecs::World,
        assets_dir: Option<&std::path::Path>,
    ) -> Result<(), PhysicsError> {
        for entity in self.sync_bodies(world, assets_dir)? {
            let _ = world.remove_one::<InitialVelocity>(entity);
        }
        Ok(())
    }

    /// [`Self::sync`], giving the entities whose `InitialVelocity` was
    /// taken up.
    fn sync_bodies(
        &mut self,
        world: &hecs::World,
        assets_dir: Option<&std::path::Path>,
    ) -> Result<Vec<hecs::Entity>, PhysicsError> {
        // What's as the last sync left it needn't be looked at (ADR-0132):
        // archetypes nothing wrote, and in the others the rows nothing
        // wrote.
        let began = hecs::fresh_change_stamp();
        let stamps: Vec<ArchetypeStamps> = world.archetypes().map(ArchetypeStamps::of).collect();
        let same_entities = stamps.len() == self.synced.archetypes.len()
            && stamps
                .iter()
                .zip(&self.synced.archetypes)
                .all(|(now, then)| now.structure == then.structure);
        if !same_entities {
            evict_despawned(self, world);
        }
        self.parents.clear();
        let mut children = world.query::<&ChildOf>();
        self.parents.extend(
            children
                .iter()
                .filter_map(|(e, link)| Some((e, link.parent_entity()?))),
        );

        // One pass over every complete body: the registered ones whose
        // components changed, and the new ones, in the world's order (as
        // they always were, so the handles rapier hands out are what they
        // were). The changed ones are then put in id order.
        let mut changed: Vec<(hecs::Entity, Built)> = Vec::new();
        let mut new_entities = Vec::new();
        let mut registered = 0;
        // Each complete body's, in the order the query below goes through
        // them.
        let mut rows: Vec<Row> = Vec::new();
        for (index, archetype) in world.archetypes().enumerate() {
            if !archetype.satisfies::<(&RigidBody, &Collider, &Transform)>() {
                continue;
            }
            let start = rows.len();
            let end = start + archetype.len() as usize;
            let now = &stamps[index];
            match self.synced.archetypes.get(index) {
                Some(then) if then.structure == now.structure => {
                    registered += archetype.len() as usize;
                    rows.resize(end, Row::Untouched);
                    if then != now {
                        let (rows, since) = (&mut rows[start..], self.synced.at);
                        mark_written::<RigidBody>(archetype, since, rows);
                        mark_written::<Collider>(archetype, since, rows);
                        mark_written::<Transform>(archetype, since, rows);
                        mark_written::<engine_core::Terrain>(archetype, since, rows);
                    }
                }
                _ => rows.resize(end, Row::Unknown),
            }
        }
        let complete = rows.len();
        if rows.iter().any(|row| *row != Row::Untouched) {
            let mut bodies = world.query::<(&RigidBody, &Collider, &Transform)>();
            for (row, (entity, (rb, col, transform))) in rows.iter().zip(bodies.iter()) {
                if *row == Row::Untouched {
                    continue;
                }
                match self.built.get(&entity) {
                    Some(built) => {
                        registered += usize::from(*row == Row::Unknown);
                        if built.body != *rb
                            || built.collider != *col
                            || built.terrain.is_some()
                            || built.mesh_scale.is_some_and(|s| s != transform.scale)
                            || matches!(col.shape, ColliderShape::Terrain {})
                        {
                            let now = Built::of(world, entity, *rb, col.clone(), transform);
                            if *built != now {
                                changed.push((entity, now));
                            }
                        }
                    }
                    None => new_entities.push((
                        entity,
                        Built::of(world, entity, *rb, col.clone(), transform),
                        *transform,
                    )),
                }
            }
        }
        // A registered body that isn't complete any more: one whose
        // RigidBody or Collider was taken off leaves physics.
        if registered != self.built.len() {
            evict_released(self, world);
        }
        // Every entity with a RigidBody or a Collider has all three:
        // nothing to report. Otherwise find the first, in id order.
        let partial: usize = world
            .archetypes()
            .filter(|a| a.has::<RigidBody>() || a.has::<Collider>())
            .map(|a| a.len() as usize)
            .sum();
        if partial != complete {
            check_complete_bodies(self, world)?;
        }
        changed.sort_by_key(|(e, _)| e.to_bits());

        // Scene loading already rejects most of these
        // (SCENE_COMPONENT_ERROR); this catches components built in Rust or
        // written later, before rapier silently accepts a negative radius
        // or a NaN offset. Everything is checked before anything changes.
        let mut shapes = StoredShapes::new(assets_dir);
        for (entity, now, transform) in new_entities.iter() {
            check_built(world, *entity, now)?;
            // Checked, not normalized: a fixed body's Transform must keep
            // its exact bits, or the next tick would see it as moved.
            check_pose(world, *entity, transform)?;
            shapes.read(world, *entity, now, transform)?;
        }
        for (entity, now) in &changed {
            check_built(world, *entity, now)?;
            let old = &self.built[entity];
            if !old.same_shape(now) {
                let transform = world
                    .get::<&Transform>(*entity)
                    .expect("checked complete above");
                shapes.read(world, *entity, now, &transform)?;
            }
        }

        // Validate every `CharacterSettings` before mutating anything (ADR-0080, ADR-0094).
        let mut characters: Vec<(hecs::Entity, CharacterSettings)> = world
            .query::<&CharacterSettings>()
            .iter()
            .map(|(entity, settings)| (entity, *settings))
            .collect();
        characters.sort_by_key(|(e, _)| e.to_bits());
        for &(entity, settings) in &characters {
            let has_rb = world.satisfies::<&RigidBody>(entity).unwrap_or(false);
            let has_col = world.satisfies::<&Collider>(entity).unwrap_or(false);
            let has_tr = world.satisfies::<&Transform>(entity).unwrap_or(false);
            if !(has_rb && has_col) && self.released.contains(&entity) {
                continue;
            }
            if !(has_rb && has_col && has_tr) {
                let missing: Vec<String> = [
                    ("RigidBody", has_rb),
                    ("Collider", has_col),
                    ("Transform", has_tr),
                ]
                .into_iter()
                .filter(|(_, has)| !has)
                .map(|(name, _)| name.to_string())
                .collect();
                return Err(PhysicsError::IncompleteBody {
                    entity: entity_label(world, entity),
                    has: "CharacterSettings".to_string(),
                    missing,
                });
            }
            let rb = *world.get::<&RigidBody>(entity).expect("checked complete");
            if rb.body_type != BodyType::KinematicPositionBased {
                return Err(PhysicsError::BodyNotKinematic {
                    entity: entity_label(world, entity),
                    body_type: match rb.body_type {
                        BodyType::Dynamic => "dynamic",
                        BodyType::Fixed => "fixed",
                        BodyType::KinematicPositionBased => unreachable!(),
                    }
                    .to_string(),
                    action: "it has CharacterSettings".to_string(),
                });
            }
            if let Err(reason) = settings.validate() {
                return Err(PhysicsError::InvalidCharacter {
                    entity: entity_label(world, entity),
                    reason,
                });
            }
        }

        check_children(world)?;
        let launched = launches(world)?;

        for (entity, now) in changed {
            self.rebuild(entity, now, shapes.of.get(&entity));
        }
        for (entity, now, transform) in new_entities {
            let pose = rp::Pose::from_parts(transform.position, transform.rotation);
            let body_builder = match now.body.body_type {
                BodyType::Dynamic => rp::RigidBodyBuilder::dynamic(),
                BodyType::Fixed => rp::RigidBodyBuilder::fixed(),
                BodyType::KinematicPositionBased => {
                    rp::RigidBodyBuilder::kinematic_position_based()
                }
            }
            .pose(pose)
            .linear_damping(now.body.linear_damping)
            .angular_damping(now.body.angular_damping);
            let collider = build_collider(&now.collider, shapes.of.get(&entity));
            let (body_handle, collider_handle) = self.world.insert(body_builder, collider);
            self.index_for_queries(collider_handle);
            self.bodies.insert(entity, body_handle);
            self.colliders.insert(entity, collider_handle);
            self.entity_by_collider.insert(collider_handle, entity);
            self.sort_out(entity, &now);
            self.fixed_revision += u64::from(now.body.body_type == BodyType::Fixed);
            self.built.insert(entity, now);
            self.unstepped.insert(entity);
            self.released.remove(&entity);
        }
        self.character_settings.clear();
        characters.retain(|(entity, _)| self.bodies.contains_key(entity));
        for (entity, settings) in characters {
            self.character_settings.insert(entity, settings);
        }
        for (entity, velocity) in &launched {
            let body = &mut self.world.bodies[self.bodies[entity]];
            body.set_linvel(velocity.linear, true);
            body.set_angvel(velocity.angular, true);
        }
        self.synced = Synced {
            archetypes: stamps,
            at: began,
        };
        Ok(launched.into_iter().map(|(entity, _)| entity).collect())
    }

    /// Keeps `moving` and `terrains` in step with what `entity`'s registered
    /// body is built from.
    fn sort_out(&mut self, entity: hecs::Entity, built: &Built) {
        let id = entity.to_bits().get();
        if built.body.body_type == BodyType::Fixed {
            self.moving.remove(&id);
        } else {
            self.moving.insert(id, self.bodies[&entity]);
        }
        if matches!(built.collider.shape, ColliderShape::Terrain {}) {
            self.terrains.insert(id, self.colliders[&entity]);
        } else {
            self.terrains.remove(&id);
        }
    }

    /// Puts a collider's current bounds into the broad phase's tree now,
    /// rather than at the next step, so a query made before then (a
    /// controller's look at the ground under a body on its first tick, a
    /// script's raycast in tick 0) finds it (ADR-0090). Rapier folds it
    /// into its next update as an ordinary change.
    fn index_for_queries(&mut self, collider: rp::ColliderHandle) {
        let aabb = self.world.colliders[collider].compute_aabb();
        self.world
            .broad_phase
            .set_aabb(&self.world.integration_parameters, collider, aabb);
    }

    /// Applies a registered body's changed components to its rapier body
    /// and collider in place (ADR-0080), keeping their handles, contacts
    /// and velocity. `stored` is its shape when that's a changed terrain or
    /// mesh.
    fn rebuild(&mut self, entity: hecs::Entity, now: Built, stored: Option<&rp::SharedShape>) {
        let old = self
            .built
            .insert(entity, now.clone())
            .expect("only registered bodies are rebuilt");
        let (body_handle, collider_handle) = (self.bodies[&entity], self.colliders[&entity]);
        self.sort_out(entity, &now);
        let fixed = |b: &Built| b.body.body_type == BodyType::Fixed;
        self.fixed_revision += u64::from(fixed(&old) || fixed(&now));

        if old.body != now.body {
            let body = &mut self.world.bodies[body_handle];
            if old.body.body_type != now.body.body_type {
                body.set_body_type(rapier_body_type(now.body.body_type), true);
                if body.is_kinematic() {
                    // Held where it is until something moves it.
                    let pose = *body.position();
                    body.set_next_kinematic_position(pose);
                } else {
                    // It starts where its `Transform` is (ADR-0124): a part
                    // let go of was placed there since the last step.
                    self.unstepped.insert(entity);
                }
            }
            body.set_linear_damping(now.body.linear_damping);
            body.set_angular_damping(now.body.angular_damping);
        }

        if old.collider != now.collider || !old.same_shape(&now) {
            let collider = &mut self.world.colliders[collider_handle];
            // One whose shape is as it was wasn't read again.
            let as_it_was = collider.shared_shape().clone();
            let built = build_collider(&now.collider, stored.or(Some(&as_it_was))).build();
            let reshaped = !old.same_shape(&now) || old.collider.offset != now.collider.offset;
            if !old.same_shape(&now) {
                collider.set_shape(built.shared_shape().clone());
            }
            collider.set_translation_wrt_parent(now.collider.offset);
            collider.set_restitution(now.collider.restitution);
            collider.set_friction(now.collider.friction);
            collider.set_sensor(now.collider.sensor);
            collider.set_collision_groups(built.collision_groups());
            if reshaped {
                self.index_for_queries(collider_handle);
            }
            // What rests on it, or in it, reacts: a floor made a sensor
            // drops what sleeps on it.
            let touching: Vec<rp::RigidBodyHandle> = self
                .world
                .contact_pairs_with(collider_handle)
                .map(|pair| {
                    if pair.collider1 == collider_handle {
                        pair.collider2
                    } else {
                        pair.collider1
                    }
                })
                .chain(
                    self.world
                        .intersection_pairs_with(collider_handle)
                        .map(|(h1, _, h2, _, _)| if h1 == collider_handle { h2 } else { h1 }),
                )
                .filter_map(|other| self.world.colliders.get(other)?.parent())
                .chain([body_handle])
                .collect();
            for handle in touching {
                if let Some(body) = self.world.bodies.get_mut(handle) {
                    if !body.is_fixed() {
                        body.wake_up(true);
                    }
                }
            }
        }
    }
}

/// Every `InitialVelocity` waiting to be taken up, in id order, checked:
/// finite, and on a complete dynamic body.
fn launches(world: &hecs::World) -> Result<Vec<(hecs::Entity, InitialVelocity)>, PhysicsError> {
    let mut launches: Vec<(hecs::Entity, InitialVelocity)> = world
        .query::<&InitialVelocity>()
        .iter()
        .map(|(entity, velocity)| (entity, *velocity))
        .collect();
    launches.sort_by_key(|(e, _)| e.to_bits());
    for (entity, velocity) in &launches {
        let label = || entity_label(world, *entity);
        let incomplete = |missing: &str| PhysicsError::IncompleteBody {
            entity: label(),
            has: "InitialVelocity".to_string(),
            missing: vec![missing.to_string()],
        };
        let Ok(body) = world.get::<&RigidBody>(*entity) else {
            return Err(incomplete("RigidBody"));
        };
        if !world.satisfies::<&Collider>(*entity).unwrap_or(false) {
            return Err(incomplete("Collider"));
        }
        if body.body_type != BodyType::Dynamic {
            return Err(PhysicsError::BodyNotDynamic {
                entity: label(),
                body_type: match body.body_type {
                    BodyType::Fixed => "fixed",
                    _ => "kinematic_position_based",
                }
                .to_string(),
                given: "an InitialVelocity",
            });
        }
        velocity
            .validate()
            .map_err(|reason| PhysicsError::InvalidBody {
                entity: label(),
                reason,
            })?;
    }
    Ok(launches)
}

/// A dynamic body goes where physics takes it, so it can't be a `ChildOf`
/// anything too (ADR-0125).
fn check_children(world: &hecs::World) -> Result<(), PhysicsError> {
    let held = world
        .query::<(&ChildOf, &RigidBody)>()
        .iter()
        .filter(|(_, (_, rb))| rb.body_type == BodyType::Dynamic)
        .map(|(e, _)| e)
        .min_by_key(|e| e.to_bits());
    match held {
        None => Ok(()),
        Some(entity) => Err(PhysicsError::BodyNotKinematic {
            entity: entity_label(world, entity),
            body_type: "dynamic".to_string(),
            action: "its ChildOf places it on its parent".to_string(),
        }),
    }
}

fn check_impulse(entity: hecs::Entity, what: &str, value: glam::Vec3) -> Result<(), PhysicsError> {
    if value.is_finite() {
        return Ok(());
    }
    Err(PhysicsError::InvalidImpulse {
        entity: format!("{entity:?}"),
        reason: format!("{what} must be three finite numbers (got {value})"),
    })
}

fn rapier_body_type(body_type: BodyType) -> rp::RigidBodyType {
    match body_type {
        BodyType::Dynamic => rp::RigidBodyType::Dynamic,
        BodyType::Fixed => rp::RigidBodyType::Fixed,
        BodyType::KinematicPositionBased => rp::RigidBodyType::KinematicPositionBased,
    }
}

/// A body's type as a scene file spells it.
pub(crate) fn body_type_name(body: &rp::RigidBody) -> &'static str {
    if body.is_fixed() {
        "fixed"
    } else if body.is_dynamic() {
        "dynamic"
    } else {
        "kinematic_position_based"
    }
}

/// Checks a body's components as rapier would take them: a valid
/// `Collider` (`PHYSICS_INVALID_COLLIDER`), an infinite, terrain or mesh shape
/// only on a fixed body, and a valid `RigidBody` (`PHYSICS_INVALID_BODY`).
fn check_built(
    world: &hecs::World,
    entity: hecs::Entity,
    built: &Built,
) -> Result<(), PhysicsError> {
    let (rb, col) = (&built.body, &built.collider);
    let infinite_on_a_moving_body = || -> Result<(), String> {
        if col.shape.needs_fixed_body() && rb.body_type != BodyType::Fixed {
            let kind = match col.shape {
                ColliderShape::Terrain {} => "a terrain collider is ground",
                ColliderShape::Mesh { .. } => {
                    "a mesh collider is a surface, with no inside to weigh"
                }
                _ => "a half_space collider is infinite",
            };
            return Err(format!(
                "{kind}, so it needs a fixed body (got {:?})",
                rb.body_type
            ));
        }
        Ok(())
    };
    col.validate()
        .and_then(|()| infinite_on_a_moving_body())
        .map_err(|reason| PhysicsError::InvalidCollider {
            entity: entity_label(world, entity),
            reason,
        })?;
    rb.validate().map_err(|reason| PhysicsError::InvalidBody {
        entity: entity_label(world, entity),
        reason,
    })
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

/// The shapes one sync reads from the store: terrains' and meshes'.
struct StoredShapes<'a> {
    assets_dir: Option<&'a std::path::Path>,
    of: HashMap<hecs::Entity, rp::SharedShape>,
    /// A mesh at a scale, which a kit's placements share.
    meshes: HashMap<(engine_assets::AssetHash, [u32; 3]), rp::SharedShape>,
}

impl<'a> StoredShapes<'a> {
    fn new(assets_dir: Option<&'a std::path::Path>) -> Self {
        Self {
            assets_dir,
            of: HashMap::new(),
            meshes: HashMap::new(),
        }
    }

    /// Reads `entity`'s shape, if it's one the store holds.
    fn read(
        &mut self,
        world: &hecs::World,
        entity: hecs::Entity,
        built: &Built,
        transform: &Transform,
    ) -> Result<(), PhysicsError> {
        let shape = match built.collider.shape {
            ColliderShape::Terrain {} => {
                terrain_shape(&terrain_grid(world, entity, transform, self.assets_dir)?)
            }
            ColliderShape::Mesh { mesh } => {
                let key = (mesh, transform.scale.to_array().map(f32::to_bits));
                match self.meshes.get(&key) {
                    Some(shape) => shape.clone(),
                    None => {
                        let label = || entity_label(world, entity);
                        let shape = mesh_shape(label, mesh, transform.scale, self.assets_dir)?;
                        self.meshes.insert(key, shape.clone());
                        shape
                    }
                }
            }
            _ => return Ok(()),
        };
        self.of.insert(entity, shape);
        Ok(())
    }
}

/// A mesh collider's triangles (ADR-0121), scaled. `label` names the
/// entity, for errors.
fn mesh_shape(
    label: impl Fn() -> String,
    hash: engine_assets::AssetHash,
    scale: glam::Vec3,
    assets_dir: Option<&std::path::Path>,
) -> Result<rp::SharedShape, PhysicsError> {
    let what = "mesh collider";
    let invalid = |reason: String| PhysicsError::InvalidCollider {
        entity: label(),
        reason,
    };
    if !scale.is_finite() {
        return Err(invalid(format!(
            "a mesh collider's Transform must have a finite scale (got {scale})"
        )));
    }
    let Some(assets_dir) = assets_dir else {
        return Err(PhysicsError::NoAssetStore {
            entity: label(),
            what,
        });
    };
    let mesh = engine_assets::AssetStore::new(assets_dir)
        .get(&hash.to_string())
        .and_then(|bytes| engine_assets::mesh::decode(&bytes))
        .map_err(|source| PhysicsError::Asset {
            entity: label(),
            what,
            source: Box::new(source),
        })?;
    let (positions, indices) = (&mesh.positions, &mesh.indices);
    // `decode` checks neither in a mesh stored before ADR-0084.
    if let Some(i) = indices.iter().find(|&&i| i as usize >= positions.len()) {
        return Err(invalid(format!(
            "mesh {hash} names vertex {i} of {}",
            positions.len()
        )));
    }
    if indices.len() % 3 != 0 {
        return Err(invalid(format!(
            "mesh {hash} isn't made of triangles: it has {} indices",
            indices.len()
        )));
    }
    let vertices: Vec<glam::Vec3> = positions
        .iter()
        .map(|&p| glam::Vec3::from(p) * scale)
        .collect();
    if let Some(v) = vertices.iter().find(|v| !v.is_finite()) {
        return Err(invalid(format!("mesh {hash} has a vertex at {v}")));
    }
    // A mirroring scale turns every triangle inside out: turned back.
    let mirrored = scale.x * scale.y * scale.z < 0.0;
    let triangles: Vec<[u32; 3]> = indices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|t| match mirrored {
            false => [t[0], t[1], t[2]],
            true => [t[0], t[2], t[1]],
        })
        // One with no area has no normal to stand on or bounce off.
        .filter(|t| {
            let [a, b, c] = t.map(|i| vertices[i as usize]);
            let (u, v) = (b - a, c - a);
            let longest = u.length_squared().max(v.length_squared());
            u.cross(v).length() > 1e-6 * longest
        })
        .collect();
    if triangles.is_empty() {
        return Err(invalid(format!(
            "mesh {hash} at scale {scale} has no triangle with any area ({} without)",
            indices.len() / 3
        )));
    }
    use rapier3d::parry::shape::TriMeshFlags;
    // As a terrain's (ADR-0070): a body slides over the edges between
    // triangles without catching. A card modelled from both sides is one.
    let flags = TriMeshFlags::FIX_INTERNAL_EDGES | TriMeshFlags::DELETE_DUPLICATE_TRIANGLES;
    rp::SharedShape::trimesh_with_flags(vertices, triangles, flags)
        .map_err(|e| invalid(format!("mesh {hash}: {e}")))
}

fn build_collider(collider: &Collider, stored: Option<&rp::SharedShape>) -> rp::ColliderBuilder {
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
        ColliderShape::Terrain {} | ColliderShape::Mesh { .. } => rp::ColliderBuilder::new(
            stored
                .expect("a terrain's or a mesh's shape is read before it's built")
                .clone(),
        ),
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
pub(crate) fn terrain_grid(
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
    terrain.validate().map_err(invalid)?;
    if transform.scale != glam::Vec3::ONE {
        return Err(invalid(format!(
            "a terrain's Transform must have a scale of 1 (its size and height_range are its extent), got {:?}",
            transform.scale.to_array()
        )));
    }
    let Some(assets_dir) = assets_dir else {
        return Err(PhysicsError::NoAssetStore {
            entity: name,
            what: "terrain",
        });
    };
    let store = engine_assets::AssetStore::new(assets_dir);
    let map =
        engine_assets::heightmap::load_heightmap(&store, &terrain.heightmap).map_err(|source| {
            PhysicsError::Asset {
                entity: name.clone(),
                what: "terrain",
                source: Box::new(source),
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
        evict(state, entity);
    }
    state.released.retain(|e| world.contains(*e));
}

/// Takes every living entity that lost its `RigidBody` or its `Collider`
/// out of physics (ADR-0124), in id order. What touched it wakes, as
/// rapier does for any collider removed.
fn evict_released(state: &mut PhysicsState, world: &hecs::World) {
    let mut lost: Vec<hecs::Entity> = state
        .bodies
        .keys()
        .copied()
        .filter(|e| {
            !world
                .satisfies::<(&RigidBody, &Collider)>(*e)
                .unwrap_or(false)
        })
        .collect();
    lost.sort_by_key(|e| e.to_bits());
    for entity in lost {
        evict(state, entity);
        state.released.insert(entity);
    }
}

fn evict(state: &mut PhysicsState, entity: hecs::Entity) {
    if let Some(handle) = state.bodies.remove(&entity) {
        state.world.remove_body(handle); // also drops its rapier-side collider
    }
    if let Some(collider_handle) = state.colliders.remove(&entity) {
        state.entity_by_collider.remove(&collider_handle);
    }
    state.moving.remove(&entity.to_bits().get());
    state.terrains.remove(&entity.to_bits().get());
    if let Some(built) = state.built.remove(&entity) {
        state.fixed_revision += u64::from(built.body.body_type == BodyType::Fixed);
    }
    state.unstepped.remove(&entity);
    state.staged.remove(&entity);
    state.character_settings.remove(&entity);
    state.character_ground.remove(&entity);
    state.character_ground.retain(|_, ground| *ground != entity);
}

/// Fails on the first entity, in id order, that physics would otherwise
/// skip without a word (ADR-0064): one with a `RigidBody` or a `Collider`
/// that lacks any of `RigidBody`, `Collider` and `Transform`. One left with
/// only the `RigidBody` or the `Collider` of a body it was isn't (ADR-0124).
/// Scene files are checked at load (`SCENE_MISSING_COMPONENT`); this catches
/// entities built or changed in Rust.
fn check_complete_bodies(state: &PhysicsState, world: &hecs::World) -> Result<(), PhysicsError> {
    let mut entities: Vec<hecs::Entity> = world
        .query::<hecs::Or<&RigidBody, &Collider>>()
        .iter()
        .map(|(entity, _)| entity)
        .collect();
    entities.sort_by_key(|e| e.to_bits());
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
        let pair = present[0].1 && present[1].1;
        if missing.is_empty() || (!pair && state.released.contains(&entity)) {
            continue;
        }
        // What makes it a body: its RigidBody and/or Collider.
        let has: Vec<&str> = present[..2]
            .iter()
            .filter(|(_, has)| *has)
            .map(|(name, _)| *name)
            .collect();
        return Err(PhysicsError::IncompleteBody {
            entity: entity_label(world, entity),
            has: has.join(" and "),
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
/// body's pose was written by someone else. Scale is never compared here:
/// it's no part of a pose, and only a mesh's shape has it.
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
/// target through `PhysicsState` this tick (`PHYSICS_POSE_CONFLICT`). A
/// body not yet stepped starts at its written pose instead, whatever its
/// type (ADR-0080).
fn follow_written_transforms(
    state: &mut PhysicsState,
    world: &hecs::World,
) -> Result<(), PhysicsError> {
    // Every body that moves, and of the fixed ones those whose `Transform`
    // may have been written since this last looked (ADR-0132).
    let now = hecs::fresh_change_stamp();
    let mut bodies: Vec<(u64, rp::RigidBodyHandle)> =
        state.moving.iter().map(|(&id, &h)| (id, h)).collect();
    let mut rows: Vec<Row> = Vec::new();
    for archetype in world.archetypes() {
        if archetype.satisfies::<(&RigidBody, &Transform)>() {
            let start = rows.len();
            rows.resize(start + archetype.len() as usize, Row::Untouched);
            if archetype.change_stamp::<Transform>() > Some(state.followed_at) {
                mark_written::<Transform>(archetype, state.followed_at, &mut rows[start..]);
            }
        }
    }
    if rows.contains(&Row::Written) {
        let mut all = world.query::<(&RigidBody, &Transform)>();
        for (row, (entity, _)) in rows.iter().zip(all.iter()) {
            if *row == Row::Written {
                if let Some(&handle) = state.bodies.get(&entity) {
                    bodies.push((entity.to_bits().get(), handle));
                }
            }
        }
    }
    bodies.sort_unstable_by_key(|(id, _)| *id);
    bodies.dedup_by_key(|(id, _)| *id);

    let mut targets = Vec::new();
    for (id, handle) in bodies {
        let entity = hecs::Entity::from_bits(id).expect("an entity's own id");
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
        let unstepped = state.unstepped.contains(&entity);
        if !unstepped && !body.is_kinematic() {
            return Err(PhysicsError::BodyNotKinematic {
                entity: label,
                body_type: body_type_name(body).to_string(),
                action: "its Transform was moved".to_string(),
            });
        }
        if state.staged.contains_key(&entity) {
            return Err(PhysicsError::PoseConflict {
                entity: label,
                reason: "its Transform was written and it was also moved through \
                         PhysicsState in the same tick: use one or the other"
                    .to_string(),
            });
        }
        let length = check_pose(world, entity, &transform)?;
        let target = if unstepped {
            // Exactly as registration takes it: a fixed body's rotation
            // keeps its bits.
            Target::Start(rp::Pose::from_parts(transform.position, transform.rotation))
        } else {
            Target::Next(rp::Pose::from_parts(
                transform.position,
                transform.rotation / length,
            ))
        };
        targets.push((handle, target));
    }
    for (handle, target) in targets {
        if let Some(body) = state.world.bodies.get_mut(handle) {
            match target {
                Target::Start(pose) => body.set_position(pose, true),
                Target::Next(pose) => body.set_next_kinematic_position(pose),
            }
        }
    }
    state.followed_at = now;
    Ok(())
}

/// Sends every kinematic `ChildOf` body to where it will be on its parent
/// after this step (ADR-0125), so a hitbox on a walking robot arrives with
/// it rather than a tick behind: a kinematic parent's next pose is known
/// before the step. A dynamic parent's isn't, and its children follow on
/// the next one.
fn lead_children(state: &mut PhysicsState, world: &mut hecs::World) -> Result<(), SystemError> {
    if world.query::<&ChildOf>().iter().next().is_none() {
        return Ok(());
    }
    let mut staged: Vec<hecs::Entity> = state.staged.keys().copied().collect();
    staged.sort_by_key(|e| e.to_bits());
    for entity in staged {
        let Some(body) = state.bodies.get(&entity).map(|&h| &state.world.bodies[h]) else {
            continue;
        };
        if let Ok(mut transform) = world.get::<&mut Transform>(entity) {
            // As the step will write it back.
            let next = body.next_position();
            transform.position = next.translation;
            transform.rotation = next.rotation;
        }
    }
    engine_core::place_children(world)?;
    let mut children: Vec<(hecs::Entity, Transform)> = world
        .query::<(&ChildOf, &RigidBody, &Transform)>()
        .iter()
        .filter(|(_, (_, rb, _))| rb.body_type == BodyType::KinematicPositionBased)
        .map(|(e, (_, _, t))| (e, *t))
        .collect();
    children.sort_by_key(|(e, _)| e.to_bits());
    for (entity, transform) in children {
        let Some(&handle) = state.bodies.get(&entity) else {
            continue;
        };
        let pose = rp::Pose::from_parts(transform.position, transform.rotation);
        state.world.bodies[handle].set_next_kinematic_position(pose);
    }
    Ok(())
}

/// Where a written `Transform` puts a body: a new body starts there, a
/// kinematic one moves there over the step.
enum Target {
    Start(rp::Pose),
    Next(rp::Pose),
}

fn assets_dir(args: &SystemArgs) -> Option<std::path::PathBuf> {
    args.resources
        .get::<engine_core::AssetsDir>()
        .map(|a| a.0.clone())
}

/// Brings the rapier world up to date with the entities (ADR-0080): evicts
/// despawned bodies, rebuilds in place every body whose `RigidBody`,
/// `Collider` or terrain changed, and registers every new
/// `(RigidBody, Collider, Transform)` entity. An invalid component fails
/// the tick (`PHYSICS_INVALID_COLLIDER`, `PHYSICS_INVALID_BODY`,
/// `PHYSICS_INVALID_POSE`), as does an entity with only some of the three
/// (`PHYSICS_BODY_INCOMPLETE`, ADR-0064).
///
/// Runs at the start of every tick, before any system: a scene that
/// schedules `"physics"` gets it as a tick-start hook
/// (`SystemRegistry::tick_start`), and a `Sim` built in Rust adds it with
/// `Scheduler::add_tick_start("physics", physics_sync)`. So every body that
/// existed when the tick began is registered before any system asks
/// `PhysicsState` about it.
pub fn physics_sync(args: &mut SystemArgs) -> Result<(), SystemError> {
    let assets_dir = assets_dir(args);
    let state = args.resources.get_or_insert_with(PhysicsState::default);
    state.sync(args.world, assets_dir.as_deref())?;
    Ok(())
}

/// Steps physics by one tick: syncs bodies first (as [`physics_sync`]
/// does, for anything spawned or changed since the tick began), makes
/// written `Transform`s kinematic targets (ADR-0059), advances the
/// simulation by `args.dt`, then writes each non-fixed body's updated pose
/// back to its `Transform`. Registered into `SystemRegistry` as
/// `"physics"`.
pub fn physics_step(args: &mut SystemArgs) -> Result<(), SystemError> {
    let assets_dir = assets_dir(args);
    let state = args.resources.get_or_insert_with(PhysicsState::default);
    state.sync(args.world, assets_dir.as_deref())?;

    follow_written_transforms(state, args.world)?;
    lead_children(state, args.world)?;
    state.staged.clear();
    state.unstepped.clear();

    state.world.integration_parameters.dt = args.dt;
    state.world.step();

    for (&id, &handle) in &state.moving {
        let entity = hecs::Entity::from_bits(id).expect("an entity's own id");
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
        // A force off the middle turned it, and that stays on too.
        body.reset_torques(false);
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
                surface: None,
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
                surface: None,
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
                surface: None,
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
                .unwrap()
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
            surface: None,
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

    /// A registered body whose entity loses its `Transform` can no longer
    /// be written back or followed, so it fails too, rather than freezing
    /// where it was. (One that loses the others leaves: ADR-0124.)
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
            surface: None,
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
                surface: None,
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
                surface: None,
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
                surface: None,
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
                surface: None,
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
        sim.resources
            .get_mut::<PhysicsState>()
            .unwrap()
            .set_kinematic_translation(platform, target)
            .expect("expected set_kinematic_translation to find the registered body");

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
                surface: None,
            },
            Transform::from_position(Vec3::new(0.0, 100.0, 0.0)),
        ));

        // physics_step lazily registers a spawned entity into PhysicsState
        // on its first tick — apply_force needs that registration to have
        // happened before it can find a handle for `ball`.
        sim.step().unwrap();

        sim.resources
            .get_mut::<PhysicsState>()
            .expect("physics_step should have inserted PhysicsState by now")
            .apply_force(ball, Vec3::new(50.0, 0.0, 0.0), true)
            .expect("expected apply_force to find the now-registered body");

        sim.step().unwrap();
        let x = sim.world.get::<&Transform>(ball).unwrap().position.x;
        assert!(
            x > 0.0,
            "expected a positive-X force to move the ball in +X, got x={x}"
        );
    }

    #[test]
    fn apply_force_on_an_unregistered_entity_fails() {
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
                surface: None,
            },
            Transform::from_position(Vec3::ZERO),
        ));

        // No `physics_step` has run, so nothing is registered yet.
        let mut state = PhysicsState::default();
        let error = state
            .apply_force(ball, Vec3::new(1.0, 0.0, 0.0), true)
            .unwrap_err();
        assert_eq!(error.code(), "PHYSICS_UNKNOWN_BODY");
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
                surface: None,
            },
            Transform::from_position(Vec3::new(0.0, 100.0, 0.0)),
        ));

        sim.step().unwrap(); // registers the body
        sim.resources
            .get_mut::<PhysicsState>()
            .unwrap()
            .apply_force(ball, Vec3::new(200.0, 0.0, 0.0), true)
            .unwrap();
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
                surface: None,
            },
            Transform::from_position(Vec3::new(0.0, 50.0, 0.0)),
        ));

        // Register the body, then give it a one-tick horizontal impulse.
        sim.step().unwrap();
        sim.resources
            .get_mut::<PhysicsState>()
            .unwrap()
            .apply_force(ball, Vec3::new(200.0, 0.0, 0.0), true)
            .unwrap();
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
            .set_kinematic_translation(mover, Vec3::new(1.0, 2.0, 0.0))
            .unwrap();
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
            .set_kinematic_translation(mover, Vec3::new(4.0, 2.0, 0.0))
            .unwrap();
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

    /// A sim scheduling physics as a scene does (ADR-0080): its sync as a
    /// tick-start hook, then `before` ahead of the step.
    fn hooked_sim(before: Option<engine_core::scheduler::System>) -> Sim {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut().add_tick_start("physics", physics_sync);
        if let Some(system) = before {
            sim.scheduler_mut().add_system("before", system);
        }
        sim.scheduler_mut().add_system("physics", physics_step);
        sim
    }

    #[derive(Clone, Copy)]
    struct Pushed;

    fn push_every_pushed_body(args: &mut SystemArgs) -> Result<(), SystemError> {
        let pushed: Vec<hecs::Entity> = args
            .world
            .query::<&Pushed>()
            .iter()
            .map(|(e, _)| e)
            .collect();
        let state = args.resources.required_mut::<PhysicsState>();
        for entity in pushed {
            state
                .apply_force(entity, Vec3::new(600.0, 0.0, 0.0), true)
                .map_err(|e| e.named(args.world, entity))?;
        }
        Ok(())
    }

    /// The tick-start hook registers bodies before any system runs, so a
    /// system ahead of physics reaches a body in its very first tick.
    #[test]
    fn a_system_before_physics_reaches_a_body_in_its_first_tick() {
        let mut sim = hooked_sim(Some(push_every_pushed_body));
        let ball = spawn_ball(&mut sim, 10.0);
        sim.world.insert_one(ball, Pushed).unwrap();
        sim.step().unwrap();
        assert!(sim.world.get::<&Transform>(ball).unwrap().position.x > 0.0);

        // Without the hook the same system misses it, and says so.
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.resources.insert(PhysicsState::default());
        sim.scheduler_mut()
            .add_system("before", push_every_pushed_body)
            .add_system("physics", physics_step);
        let ball = spawn_ball(&mut sim, 10.0);
        sim.world.insert_one(ball, Pushed).unwrap();
        let (system, error) = sim.step().unwrap_err();
        assert_eq!(
            (system.as_str(), error.code),
            ("before", "PHYSICS_UNKNOWN_BODY")
        );
    }

    fn put_every_fixed_body_at_x_3(args: &mut SystemArgs) -> Result<(), SystemError> {
        if args.tick == 0 {
            for (_, (body, transform)) in args.world.query_mut::<(&RigidBody, &mut Transform)>() {
                if body.body_type == BodyType::Fixed {
                    transform.position.x = 3.0;
                }
            }
        }
        Ok(())
    }

    /// Registered at the tick's start, a body still takes a `Transform`
    /// written before its first step as where it starts, whatever its type.
    #[test]
    fn a_transform_written_before_a_bodys_first_step_is_where_it_starts() {
        let mut sim = hooked_sim(Some(put_every_fixed_body_at_x_3));
        let wall = spawn_fixed(
            &mut sim,
            Collider::new(ColliderShape::Box {
                half_extents: Vec3::ONE,
            }),
            Transform::default(),
        );
        sim.run(3).unwrap();
        let state = sim.resources.required::<PhysicsState>();
        assert_eq!(
            collider_world_translation(&sim, wall),
            Vec3::new(3.0, 0.0, 0.0)
        );
        let hit = state
            .cast_ray(Vec3::new(3.0, 5.0, 0.0), Vec3::NEG_Y, 10.0, None)
            .unwrap()
            .unwrap();
        assert_eq!(hit.entity, wall);
    }

    /// Making a floor a sensor drops the ball resting (asleep) on it;
    /// making it solid again stops the next one (ADR-0080).
    #[test]
    fn a_collider_made_a_sensor_stops_holding_what_rests_on_it() {
        let mut sim = hooked_sim(None);
        spawn_ground(&mut sim);
        let ball = spawn_ball(&mut sim, 0.7);
        sim.run(300).unwrap();
        let resting = sim.world.get::<&Transform>(ball).unwrap().position.y;
        assert!((resting - 0.6).abs() < 0.05, "{resting}");

        let ground = sim
            .world
            .query::<&RigidBody>()
            .iter()
            .find(|(_, b)| b.body_type == BodyType::Fixed)
            .unwrap()
            .0;
        sim.world.get::<&mut Collider>(ground).unwrap().sensor = true;
        sim.run(30).unwrap();
        assert!(sim.world.get::<&Transform>(ball).unwrap().position.y < 0.0);

        sim.world.get::<&mut Collider>(ground).unwrap().sensor = false;
        let second = spawn_ball(&mut sim, 2.0);
        sim.run(200).unwrap();
        let y = sim.world.get::<&Transform>(second).unwrap().position.y;
        assert!((y - 0.6).abs() < 0.05, "{y}");
    }

    /// A shape, an offset or a friction written later is the collider's
    /// from the next tick, on the same rapier collider.
    #[test]
    fn a_changed_shape_and_offset_are_rebuilt_in_place() {
        let mut sim = hooked_sim(None);
        let wall = spawn_fixed(
            &mut sim,
            Collider::new(ColliderShape::Sphere { radius: 0.5 }),
            Transform::default(),
        );
        sim.step().unwrap();
        let handle = sim.resources.required::<PhysicsState>().colliders[&wall];
        {
            let mut collider = sim.world.get::<&mut Collider>(wall).unwrap();
            collider.shape = ColliderShape::Box {
                half_extents: Vec3::new(2.0, 1.0, 1.0),
            };
            collider.offset = Vec3::new(0.0, 4.0, 0.0);
            collider.friction = 0.9;
        }
        sim.step().unwrap();
        let state = sim.resources.required::<PhysicsState>();
        assert_eq!(state.colliders[&wall], handle);
        let rapier = &state.world.colliders[handle];
        assert!(rapier.shape().as_cuboid().is_some());
        assert_eq!(rapier.friction(), 0.9);
        assert_eq!(
            collider_world_translation(&sim, wall),
            Vec3::new(0.0, 4.0, 0.0)
        );
        let hit = state
            .cast_ray(Vec3::new(1.5, 10.0, 0.0), Vec3::NEG_Y, 20.0, None)
            .unwrap()
            .unwrap();
        assert!((hit.point.y - 5.0).abs() < 1e-4, "{}", hit.point);
    }

    /// A door retyped from fixed to kinematic follows its written
    /// `Transform` from then on, and back to fixed it refuses to again.
    #[test]
    fn a_retyped_body_moves_as_its_new_type() {
        let mut sim = hooked_sim(None);
        let door = spawn_fixed(
            &mut sim,
            Collider::new(ColliderShape::Box {
                half_extents: Vec3::ONE,
            }),
            Transform::default(),
        );
        sim.step().unwrap();
        sim.world.get::<&mut RigidBody>(door).unwrap().body_type = BodyType::KinematicPositionBased;
        sim.step().unwrap();
        // Held where it was.
        assert_eq!(
            sim.world.get::<&Transform>(door).unwrap().position,
            Vec3::ZERO
        );
        sim.world.get::<&mut Transform>(door).unwrap().position.x = 1.0;
        sim.step().unwrap();
        assert_eq!(collider_world_translation(&sim, door), Vec3::X);

        sim.world.get::<&mut RigidBody>(door).unwrap().body_type = BodyType::Fixed;
        sim.step().unwrap();
        sim.world.get::<&mut Transform>(door).unwrap().position.x = 2.0;
        let (_, error) = sim.step().unwrap_err();
        assert_eq!(error.code, "PHYSICS_BODY_NOT_KINEMATIC");
        assert!(error.message.contains("is fixed"), "{}", error.message);
    }

    /// A damping written later slows the body from then on.
    #[test]
    fn a_changed_damping_takes_effect() {
        let mut sim = hooked_sim(None);
        let ball = spawn_ball(&mut sim, 100.0);
        sim.run(10).unwrap();
        sim.world
            .get::<&mut RigidBody>(ball)
            .unwrap()
            .linear_damping = 50.0;
        sim.run(30).unwrap();
        let state = sim.resources.required::<PhysicsState>();
        let speed = state.world.bodies[state.bodies[&ball]].linvel().length();
        assert!(speed < 1.0, "{speed}");
    }

    /// A change rapier can't take fails like a new body would, and changes
    /// nothing.
    #[test]
    fn an_invalid_change_fails_the_tick() {
        let mut sim = hooked_sim(None);
        let ball = spawn_ball(&mut sim, 10.0);
        sim.step().unwrap();
        sim.world.get::<&mut Collider>(ball).unwrap().shape = ColliderShape::HalfSpace {};
        let (system, error) = sim.step().unwrap_err();
        assert_eq!(
            (system.as_str(), error.code),
            ("physics", "PHYSICS_INVALID_COLLIDER")
        );
        sim.world.get::<&mut Collider>(ball).unwrap().shape =
            ColliderShape::Sphere { radius: -1.0 };
        assert_eq!(sim.step().unwrap_err().1.code, "PHYSICS_INVALID_COLLIDER");
        sim.world
            .get::<&mut RigidBody>(ball)
            .unwrap()
            .angular_damping = -1.0;
        sim.world.get::<&mut Collider>(ball).unwrap().shape = ColliderShape::Sphere { radius: 1.0 };
        assert_eq!(sim.step().unwrap_err().1.code, "PHYSICS_INVALID_BODY");
    }

    /// A terrain collider follows its `Terrain`: a new height range is a
    /// new heightfield, and losing the `Terrain` or scaling it fails.
    #[test]
    fn a_terrain_collider_follows_its_terrain() {
        let (dir, terrain) = terrain_store("edits");
        let mut sim = hooked_sim(None);
        sim.resources
            .insert(engine_core::AssetsDir(dir.to_path_buf()));
        let ground = spawn_terrain(&mut sim, terrain, BodyType::Fixed, Vec3::ZERO);
        sim.step().unwrap();
        let top = |sim: &Sim| {
            sim.resources
                .required::<PhysicsState>()
                .cast_ray(Vec3::new(0.0, 100.0, 0.0), Vec3::NEG_Y, 200.0, None)
                .unwrap()
                .unwrap()
                .point
                .y
        };
        let before = top(&sim);
        {
            let mut t = sim.world.get::<&mut engine_core::Terrain>(ground).unwrap();
            t.height_range = [10.0, 18.0];
            t.macro_variation = 0.9; // drawn only: physics ignores it
        }
        sim.step().unwrap();
        assert!((top(&sim) - (before + 10.0)).abs() < 1e-3);
        // Its other fields change with its heights kept (ADR-0121).
        sim.world.get::<&mut Collider>(ground).unwrap().friction = 0.9;
        sim.step().unwrap();
        assert!((top(&sim) - (before + 10.0)).abs() < 1e-3);

        sim.world.get::<&mut Transform>(ground).unwrap().scale = Vec3::splat(2.0);
        let error = sim.step().unwrap_err().1;
        assert_eq!(error.code, "PHYSICS_INVALID_COLLIDER");
        assert!(error.message.contains("scale"), "{}", error.message);
        sim.world.get::<&mut Transform>(ground).unwrap().scale = Vec3::ONE;
        sim.world
            .remove_one::<engine_core::Terrain>(ground)
            .unwrap();
        let error = sim.step().unwrap_err().1;
        assert!(
            error.message.contains("needs a Terrain"),
            "{}",
            error.message
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// One crate 1 m on a side (1 kg) floating at the origin, with
    /// `velocity` if any.
    fn crate_in_space(velocity: Option<InitialVelocity>) -> (Sim, hecs::Entity) {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut().add_tick_start("physics", physics_sync);
        sim.scheduler_mut().add_system("physics", physics_step);
        let mut state = PhysicsState::default();
        state.world.gravity = Vec3::ZERO;
        sim.resources.insert(state);
        let entity = sim.world.spawn((
            RigidBody {
                body_type: BodyType::Dynamic,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            Collider::new(ColliderShape::Box {
                half_extents: Vec3::splat(0.5),
            }),
            Transform::default(),
        ));
        if let Some(velocity) = velocity {
            sim.world.insert_one(entity, velocity).unwrap();
        }
        (sim, entity)
    }

    #[test]
    fn an_initial_velocity_moves_a_body_on_its_first_tick_and_is_used_up() {
        let (mut sim, e) = crate_in_space(Some(InitialVelocity {
            linear: Vec3::new(6.0, 0.0, 0.0),
            angular: Vec3::new(0.0, 3.0, 0.0),
        }));
        sim.step().unwrap();
        let at = *sim.world.get::<&Transform>(e).unwrap();
        assert!(at.position.abs_diff_eq(Vec3::X * 0.1, 1e-4), "{at:?}");
        assert!(
            at.rotation
                .abs_diff_eq(glam::Quat::from_rotation_y(0.05), 1e-4),
            "{at:?}"
        );
        assert!(sim.world.get::<&InitialVelocity>(e).is_err());
        sim.run(9).unwrap();
        let x = |sim: &Sim| sim.world.get::<&Transform>(e).unwrap().position.x;
        assert!((x(&sim) - 1.0).abs() < 1e-3, "{}", x(&sim));

        // Given to a body already moving, it replaces the velocity, once.
        sim.world
            .insert_one(e, InitialVelocity::linear(Vec3::NEG_X * 6.0))
            .unwrap();
        sim.run(10).unwrap();
        assert!(x(&sim).abs() < 1e-3, "{}", x(&sim));
    }

    #[test]
    fn an_impulse_kicks_once_and_off_centre_it_spins() {
        let (mut sim, e) = crate_in_space(None);
        sim.step().unwrap();
        let physics = sim.resources.get_mut::<PhysicsState>().unwrap();
        assert!((physics.mass(e).unwrap() - 1.0).abs() < 1e-4);
        physics.apply_impulse(e, Vec3::X * 3.0).unwrap();
        // At once, and for good.
        let middle = physics.velocity_at_point(e, Vec3::ZERO).unwrap();
        assert!(middle.abs_diff_eq(Vec3::X * 3.0, 1e-4), "{middle}");
        sim.run(60).unwrap();
        let at = *sim.world.get::<&Transform>(e).unwrap();
        assert!(at.position.abs_diff_eq(Vec3::X * 3.0, 1e-2), "{at:?}");
        assert!(at.rotation.abs_diff_eq(glam::Quat::IDENTITY, 1e-4));

        // Upward at its +X side: it rises, and turns about +Z.
        let physics = sim.resources.get_mut::<PhysicsState>().unwrap();
        physics
            .apply_impulse_at_point(e, Vec3::Y, at.position + Vec3::X * 0.5)
            .unwrap();
        let spin = |physics: &PhysicsState| {
            physics.velocity_at_point(e, at.position + Vec3::X).unwrap()
                - physics.velocity_at_point(e, at.position).unwrap()
        };
        // 0.5 over the crate's 1/6 kg m^2.
        assert!(spin(physics).abs_diff_eq(Vec3::Y * 3.0, 1e-2));
        physics.apply_torque_impulse(e, Vec3::Z * -0.5).unwrap();
        assert!(spin(physics).abs_diff_eq(Vec3::ZERO, 1e-2));
    }

    #[test]
    fn an_impulse_wakes_a_sleeping_body() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut().add_system("physics", physics_step);
        spawn_ground(&mut sim);
        let ball = spawn_ball(&mut sim, 0.6);
        sim.run(600).unwrap();
        let physics = sim.resources.get_mut::<PhysicsState>().unwrap();
        assert!(physics.world.bodies[physics.bodies[&ball]].is_sleeping());
        physics.apply_impulse(ball, Vec3::X * 2.0).unwrap();
        let before = sim.world.get::<&Transform>(ball).unwrap().position.x;
        sim.run(30).unwrap();
        let after = sim.world.get::<&Transform>(ball).unwrap().position.x;
        assert!(after - before > 0.5, "{before} -> {after}");
    }

    #[test]
    fn impulses_and_initial_velocities_refuse_what_they_cannot_move() {
        let (mut sim, e) = crate_in_space(None);
        let wall = sim.world.spawn((
            RigidBody {
                body_type: BodyType::Fixed,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            Collider::new(ColliderShape::Sphere { radius: 0.5 }),
            Transform::from_position(Vec3::Y * 9.0),
        ));
        sim.step().unwrap();
        let bare = sim.world.spawn((Transform::default(),));
        let physics = sim.resources.get_mut::<PhysicsState>().unwrap();
        let codes = [
            physics.apply_impulse(wall, Vec3::X),
            physics.apply_impulse_at_point(wall, Vec3::X, Vec3::ZERO),
            physics.apply_torque_impulse(wall, Vec3::X),
            physics.apply_impulse(bare, Vec3::X),
            physics.apply_impulse(e, Vec3::NAN),
            physics.apply_impulse_at_point(e, Vec3::X, Vec3::INFINITY),
            physics.apply_torque_impulse(e, Vec3::NAN),
        ]
        .map(|r| r.unwrap_err().code());
        assert_eq!(codes[..3], ["PHYSICS_BODY_NOT_DYNAMIC"; 3]);
        assert_eq!(codes[3], "PHYSICS_UNKNOWN_BODY");
        assert_eq!(codes[4..], ["PHYSICS_INVALID_IMPULSE"; 3]);

        let fails = |sim: &mut Sim, entity, velocity| {
            sim.world.insert_one(entity, velocity).unwrap();
            let error = sim.step().unwrap_err().1;
            sim.world.remove_one::<InitialVelocity>(entity).unwrap();
            error.code
        };
        let east = InitialVelocity::linear(Vec3::X);
        assert_eq!(fails(&mut sim, wall, east), "PHYSICS_BODY_NOT_DYNAMIC");
        assert_eq!(fails(&mut sim, bare, east), "PHYSICS_BODY_INCOMPLETE");
        let nowhere = InitialVelocity::linear(Vec3::NAN);
        assert_eq!(fails(&mut sim, e, nowhere), "PHYSICS_INVALID_BODY");
        sim.step().unwrap();
    }
}
