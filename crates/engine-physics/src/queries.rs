//! Read-only queries against `PhysicsState`'s already-computed rapier
//! narrow-phase/query-pipeline state (sensor overlap, raycasts — see
//! `character.rs` for the character-controller mechanism, which drives a
//! body rather than just querying state). Split out from `system.rs`
//! (which owns `PhysicsState`'s definition and the per-tick `physics_step`
//! mutation path) — a second `impl PhysicsState` block here is ordinary
//! Rust; only cross-crate `impl`s are restricted by the orphan rule.

use rapier3d::parry::query::ShapeCastOptions;
use rapier3d::parry::shape::{Ball, Capsule, Shape};
use rapier3d::prelude as rp;
use serde::{Deserialize, Serialize};

use crate::error::PhysicsError;
use crate::system::PhysicsState;

/// One narrow, engine-native raycast result — never leaks rapier's own
/// `RayIntersection`/`ColliderHandle` types across the crate boundary, same
/// posture as `overlapping`'s plain `Vec<Entity>`. `distance` is rapier's
/// `time_of_impact`: the parameter along `direction` (not necessarily
/// normalized-distance if `direction` wasn't a unit vector) at which the hit
/// occurred.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RaycastHit {
    pub entity: hecs::Entity,
    pub distance: f32,
    pub point: glam::Vec3,
    pub normal: glam::Vec3,
}

/// A shape swept through the world by [`PhysicsState::cast_shape`], or
/// held still in it by [`PhysicsState::overlap_shape`] (ADR-0090): a sphere, or a capsule upright along its rotation's +Y
/// (`half_height` from its centre to each cap's centre, 0 a sphere), as
/// `ColliderShape` spells them (`{kind = "sphere", radius}`, `{kind =
/// "capsule", half_height, radius}`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CastShape {
    Sphere { radius: f32 },
    Capsule { half_height: f32, radius: f32 },
}

impl CastShape {
    fn check(&self) -> Result<(), String> {
        let (radius, half_height) = match *self {
            CastShape::Sphere { radius } => (radius, 0.0),
            CastShape::Capsule {
                half_height,
                radius,
            } => (radius, half_height),
        };
        if !(radius.is_finite() && radius > 0.0) {
            return Err(format!(
                "a cast shape's radius must be a finite, positive number (got {radius})"
            ));
        }
        if !(half_height.is_finite() && half_height >= 0.0) {
            return Err(format!(
                "a cast capsule's half_height must be a finite, non-negative number (got {half_height})"
            ));
        }
        Ok(())
    }

    fn parry(&self) -> Box<dyn Shape> {
        match *self {
            CastShape::Sphere { radius } => Box::new(Ball::new(radius)),
            CastShape::Capsule {
                half_height,
                radius,
            } => Box::new(Capsule::new_y(half_height, radius)),
        }
    }
}

/// What a shape cast hit first: the entity, how far the shape travelled
/// (metres along the unit direction) before touching it, the point where
/// they touch (on the hit collider) and the hit surface's outward normal
/// there. A shape that starts inside something hits it at distance 0.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShapeHit {
    pub entity: hecs::Entity,
    pub distance: f32,
    pub point: glam::Vec3,
    pub normal: glam::Vec3,
}

/// Which colliders a query sees (ADR-0119), for
/// [`PhysicsState::cast_ray_filtered`],
/// [`PhysicsState::cast_shape_filtered`] and
/// [`PhysicsState::overlap_shape`]. [`QueryFilter::new`] sees every solid
/// collider; each method narrows or widens that:
///
/// ```
/// # use engine_physics::QueryFilter;
/// # let (me, my_shield) = (hecs::Entity::DANGLING, hecs::Entity::DANGLING);
/// const WORLD: u32 = 1;
/// const HITBOXES: u32 = 1 << 3;
/// // A shot: the world and weak points, not whoever fired it.
/// let own = [me, my_shield];
/// let shot = QueryFilter::new().mask(WORLD | HITBOXES).exclude(&own);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueryFilter<'a> {
    /// The collision groups it sees: a collider whose `membership` shares
    /// no bit with it is passed through. Every group by default. The
    /// collider's own `filter` isn't asked, so a hitbox with `filter = 0`
    /// touches nothing and can still be shot.
    pub mask: u32,
    /// The groups the query itself is in, when it should also respect each
    /// collider's `filter`, as a body with this `membership` would: a
    /// collider whose `filter` shares no bit with it is passed through.
    /// `None` by default.
    pub membership: Option<u32>,
    /// Whether it sees sensors. Not by default: a trigger zone stops
    /// nothing.
    pub sensors: bool,
    /// Entities whose bodies, and whose children's (ADR-0125), it passes
    /// through. One without a body is
    /// fine, as there's nothing of it to hit.
    pub exclude: &'a [hecs::Entity],
}

impl Default for QueryFilter<'_> {
    fn default() -> Self {
        Self {
            mask: u32::MAX,
            membership: None,
            sensors: false,
            exclude: &[],
        }
    }
}

impl<'a> QueryFilter<'a> {
    /// Every solid collider, no sensors.
    pub fn new() -> Self {
        Self::default()
    }

    /// Only colliders in one of these groups ([`Self::mask`]).
    pub fn mask(mut self, groups: u32) -> Self {
        self.mask = groups;
        self
    }

    /// Only colliders that would collide with a body in these groups
    /// ([`Self::membership`]).
    pub fn membership(mut self, groups: u32) -> Self {
        self.membership = Some(groups);
        self
    }

    /// Sensors too ([`Self::sensors`]).
    pub fn with_sensors(mut self) -> Self {
        self.sensors = true;
        self
    }

    /// Nothing of these entities, or of their children ([`Self::exclude`]).
    pub fn exclude(mut self, entities: &'a [hecs::Entity]) -> Self {
        self.exclude = entities;
        self
    }

    fn sees(
        &self,
        state: &PhysicsState,
        handle: rp::ColliderHandle,
        collider: &rp::Collider,
    ) -> bool {
        let groups = collider.collision_groups();
        (self.sensors || !collider.is_sensor())
            && groups.memberships.bits() & self.mask != 0
            && self
                .membership
                .is_none_or(|m| groups.filter.bits() & m != 0)
            && (self.exclude.is_empty()
                || !state
                    .entity_by_collider
                    .get(&handle)
                    .is_some_and(|&e| self.exclude.iter().any(|&not| state.is_on(e, not))))
    }
}

/// One entity [`PhysicsState::overlap_shape`] found: where its collider
/// comes nearest the shape's centre, and how far that is, in metres (0
/// when the centre is inside it). A blast's damage falls off with
/// `distance`, and pushes from the centre towards `point`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Overlap {
    pub entity: hecs::Entity,
    pub distance: f32,
    pub point: glam::Vec3,
}

fn invalid(reason: String) -> PhysicsError {
    PhysicsError::InvalidQuery { reason }
}

/// A query shape's pose, its rotation normalized; `what` names the query.
fn check_query_pose(
    what: &str,
    origin: glam::Vec3,
    rotation: glam::Quat,
) -> Result<rp::Pose, PhysicsError> {
    if !origin.is_finite() {
        return Err(invalid(format!(
            "{what}'s origin must be finite (got {origin})"
        )));
    }
    if !rotation.is_finite() || rotation.length_squared() < 1e-12 {
        return Err(invalid(format!(
            "{what}'s rotation must be finite and non-zero (got {rotation})"
        )));
    }
    Ok(rp::Pose::from_parts(origin, rotation.normalize()))
}

/// A cast's unit direction; `what` names the query.
fn check_query_way(
    what: &str,
    direction: glam::Vec3,
    max_distance: f32,
) -> Result<glam::Vec3, PhysicsError> {
    let Some(unit) = direction.try_normalize() else {
        return Err(invalid(format!(
            "{what}'s direction must be finite and non-zero (got {direction})"
        )));
    };
    if max_distance.is_nan() || max_distance < 0.0 {
        return Err(invalid(format!(
            "{what}'s max_distance must be non-negative (got {max_distance})"
        )));
    }
    Ok(unit)
}

impl PhysicsState {
    /// [`Self::cast_shape_filtered`] with one entity to skip, if any, which
    /// must have a body (`PHYSICS_UNKNOWN_BODY`): the caller's own. Like
    /// every sweep unless its filter says otherwise, it passes through
    /// sensors: it asks what a moving thing would bump into, and a trigger
    /// zone isn't that.
    pub fn cast_shape(
        &self,
        shape: CastShape,
        origin: glam::Vec3,
        rotation: glam::Quat,
        direction: glam::Vec3,
        max_distance: f32,
        exclude: Option<hecs::Entity>,
    ) -> Result<Option<ShapeHit>, PhysicsError> {
        if let Some(entity) = exclude {
            self.body(entity)?;
        }
        let filter = QueryFilter::new().exclude(exclude.as_slice());
        self.cast_shape_filtered(shape, origin, rotation, direction, max_distance, &filter)
    }

    /// Sweeps `shape`, centred at `origin` and turned by `rotation`, along
    /// `direction` (normalized here; `distance` on a hit is metres) up to
    /// `max_distance`, and returns the first collider `filter` sees that it
    /// touches (ADR-0090, ADR-0119).
    ///
    /// Fails with `PHYSICS_INVALID_QUERY` for a radius that isn't
    /// positive, a negative `half_height`, a non-finite `origin` or
    /// `rotation`, a zero `rotation` or `direction`, or a `max_distance`
    /// that's negative or NaN. A shape that starts touching or inside a
    /// collider hits it at distance 0, with the normal pushing it out.
    pub fn cast_shape_filtered(
        &self,
        shape: CastShape,
        origin: glam::Vec3,
        rotation: glam::Quat,
        direction: glam::Vec3,
        max_distance: f32,
        filter: &QueryFilter,
    ) -> Result<Option<ShapeHit>, PhysicsError> {
        shape.check().map_err(invalid)?;
        let pose = check_query_pose("a shape cast", origin, rotation)?;
        let unit = check_query_way("a shape cast", direction, max_distance)?;
        let options = ShapeCastOptions {
            max_time_of_impact: max_distance,
            target_distance: 0.0,
            stop_at_penetration: true,
            compute_impact_geometry_on_penetration: true,
        };
        let sees = |handle, collider: &rp::Collider| filter.sees(self, handle, collider);
        let filter = rp::QueryFilter::default().predicate(&sees);
        let Some((collider, hit)) =
            self.world
                .cast_shape(&pose, unit, shape.parry().as_ref(), options, filter)
        else {
            return Ok(None);
        };
        Ok(Some(ShapeHit {
            entity: self.entity_by_collider[&collider],
            distance: hit.time_of_impact,
            point: hit.witness1,
            normal: hit.normal1,
        }))
    }

    /// Everything `filter` sees that touches `shape`, centred at `center`
    /// and turned by `rotation` (ADR-0119): a blast's or a shockwave's
    /// reach. Solid colliders and, if asked, sensors, in order of
    /// `Entity::to_bits()` (ADR-0002). Walls don't shelter what's behind
    /// them: cast a ray to each [`Overlap::point`] for that.
    ///
    /// Unlike [`Self::overlapping`], it needs no body and answers for
    /// where bodies are now, not for the last step's collision pass. Fails
    /// with `PHYSICS_INVALID_QUERY` as [`Self::cast_shape_filtered`] does.
    pub fn overlap_shape(
        &self,
        shape: CastShape,
        center: glam::Vec3,
        rotation: glam::Quat,
        filter: &QueryFilter,
    ) -> Result<Vec<Overlap>, PhysicsError> {
        shape.check().map_err(invalid)?;
        let pose = check_query_pose("an overlap", center, rotation)?;
        let sees = |handle, collider: &rp::Collider| filter.sees(self, handle, collider);
        let filter = rp::QueryFilter::default().predicate(&sees);
        let mut found: Vec<Overlap> = self
            .world
            .intersect_shape(pose, shape.parry().as_ref(), filter)
            .map(|(handle, collider)| {
                let nearest = collider
                    .shape()
                    .project_point(collider.position(), center, true)
                    .point;
                Overlap {
                    entity: self.entity_by_collider[&handle],
                    distance: center.distance(nearest),
                    point: nearest,
                }
            })
            .collect();
        found.sort_by_key(|o| o.entity.to_bits());
        Ok(found)
    }

    /// Every entity whose collider currently overlaps `entity`'s, per
    /// rapier's narrow-phase intersection graph. Rapier itself only tracks
    /// an "intersection pair" (as opposed to an ordinary contact pair) when
    /// at least one of the two colliders involved is a sensor — so this is
    /// inherently a sensor-overlap query; two solid colliders never appear
    /// here regardless of how close they are.
    ///
    /// Filters on the pair iterator's trailing `bool`: rapier's broad phase
    /// creates a tracked pair on AABB overlap *before* narrow-phase confirms
    /// actual shape intersection (`IntersectionPair::new`'s
    /// `intersecting: false` initial value) — that `false` really does show
    /// up for tracked-but-not-touching pairs, so skipping this filter would
    /// report false positives.
    ///
    /// Fails with `PHYSICS_UNKNOWN_BODY` if `entity` has no registered body
    /// (ADR-0080). Result is sorted by `Entity::to_bits()` (ADR-0002) for
    /// deterministic order, matching every other multi-entity iteration in
    /// this crate (`evict_despawned`, `physics_step`'s pose write-back).
    ///
    /// Reflects positions as of this tick's collision-detection pass, which
    /// rapier runs *before* that tick's integration moves anything (see
    /// `PhysicsPipeline::step_inner`) — completely ordinary physics-engine
    /// step semantics, but worth knowing: a body moved this same tick (a
    /// fresh `set_kinematic_translation` call, or ordinary dynamic motion)
    /// won't show up in `overlapping()` results until the *following*
    /// tick's collision detection catches up to its new position.
    pub fn overlapping(&self, entity: hecs::Entity) -> Result<Vec<hecs::Entity>, PhysicsError> {
        let (_, handle) = self.body(entity)?;
        let mut hits: Vec<hecs::Entity> = self
            .world
            .intersection_pairs_with(handle)
            .filter_map(|(h1, _, h2, _, intersecting)| {
                if !intersecting {
                    return None;
                }
                let other = if h1 == handle { h2 } else { h1 };
                self.entity_by_collider.get(&other).copied()
            })
            .collect();
        hits.sort_by_key(|e| e.to_bits());
        Ok(hits)
    }

    /// Casts a ray from `origin` along `direction` (need not be normalized;
    /// `distance` on a hit is rapier's raw `time_of_impact` along it, so a
    /// non-unit `direction` makes `distance` a parameter, not a physical
    /// distance) up to `max_toi`, optionally excluding one entity's body
    /// and its children's (typically the caller's own, so a raycast doesn't
    /// hit its origin).
    ///
    /// `solid: true` is passed to rapier unconditionally — an origin that
    /// starts inside a shape reports an immediate `toi=0` hit rather than
    /// passing through to what's behind it. No concrete need yet for the
    /// hollow-shape variant, so it isn't exposed as a parameter.
    ///
    /// Returns `Ok(None)` on a miss. Fails with `PHYSICS_UNKNOWN_BODY` if
    /// `exclude` names an entity with no registered body (ADR-0080), rather
    /// than casting a ray that could hit the body it was meant to skip.
    ///
    /// It sees sensors, and every group: [`Self::cast_ray_filtered`]
    /// chooses.
    pub fn cast_ray(
        &self,
        origin: glam::Vec3,
        direction: glam::Vec3,
        max_toi: f32,
        exclude: Option<hecs::Entity>,
    ) -> Result<Option<RaycastHit>, PhysicsError> {
        let ray = rp::Ray::new(origin, direction);
        if let Some(entity) = exclude {
            self.body(entity)?;
        }
        let sees = |handle, _: &rp::Collider| match exclude {
            Some(not) => !self.is_on(self.entity_by_collider[&handle], not),
            None => true,
        };
        Ok(self.first_hit(&ray, max_toi, &sees))
    }

    /// The first collider `sees` lets through along `ray`, at most `max`
    /// of its `dir`s away. Terrains are asked apart from the rest: between
    /// two triangles of one, rapier's own ray could miss it (ADR-0131).
    fn first_hit(
        &self,
        ray: &rp::Ray,
        max: f32,
        sees: &dyn Fn(rp::ColliderHandle, &rp::Collider) -> bool,
    ) -> Option<RaycastHit> {
        let solid = |handle, collider: &rp::Collider| {
            collider.shape().as_heightfield().is_none() && sees(handle, collider)
        };
        let filter = rp::QueryFilter::default().predicate(&solid);
        let mut first = self
            .world
            .cast_ray_and_get_normal(ray, max, true, filter)
            .map(|(collider, hit)| (collider, hit.time_of_impact, hit.normal));
        for &handle in self.terrains.values() {
            let collider = &self.world.colliders[handle];
            let Some(field) = collider.shape().as_heightfield() else {
                continue;
            };
            if !collider.is_enabled() || !sees(handle, collider) {
                continue;
            }
            let max = first.map_or(max, |(_, distance, _)| distance);
            if let Some((distance, normal)) =
                crate::terrain_ray::cast(field, collider.position(), ray, max)
            {
                if first.is_none_or(|(_, nearest, _)| distance < nearest) {
                    first = Some((handle, distance, normal));
                }
            }
        }
        first.map(|(collider, distance, normal)| RaycastHit {
            entity: self.entity_by_collider[&collider],
            distance,
            point: ray.point_at(distance),
            normal,
        })
    }

    /// The first collider `filter` sees along `direction` (normalized here;
    /// `distance` on a hit is metres) from `origin`, up to `max_distance`
    /// (ADR-0119). An origin inside a solid shape hits it at distance 0; a
    /// triangle mesh is a surface, with no inside.
    ///
    /// Fails with `PHYSICS_INVALID_QUERY` for a non-finite `origin`, a zero
    /// or non-finite `direction`, or a `max_distance` that's negative or
    /// NaN.
    pub fn cast_ray_filtered(
        &self,
        origin: glam::Vec3,
        direction: glam::Vec3,
        max_distance: f32,
        filter: &QueryFilter,
    ) -> Result<Option<RaycastHit>, PhysicsError> {
        if !origin.is_finite() {
            return Err(invalid(format!(
                "a ray's origin must be finite (got {origin})"
            )));
        }
        let unit = check_query_way("a ray", direction, max_distance)?;
        let ray = rp::Ray::new(origin, unit);
        let sees = |handle, collider: &rp::Collider| filter.sees(self, handle, collider);
        Ok(self.first_hit(&ray, max_distance, &sees))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::{BodyType, Collider, ColliderShape, RigidBody};
    use engine_core::sim::Sim;
    use engine_core::Transform;
    use glam::Vec3;

    #[test]
    fn overlapping_reports_sensor_overlaps_and_updates_when_bodies_move_apart() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);

        let sensor = sim.world.spawn((
            RigidBody {
                body_type: BodyType::Fixed,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            Collider {
                shape: ColliderShape::Sphere { radius: 2.0 },
                restitution: 0.0,
                friction: 0.5,
                sensor: true,
                membership: 1,
                filter: u32::MAX,
                offset: Vec3::ZERO,
                surface: None,
            },
            Transform::from_position(Vec3::ZERO),
        ));
        let mover = sim.world.spawn((
            RigidBody {
                body_type: BodyType::KinematicPositionBased,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            Collider {
                shape: ColliderShape::Sphere { radius: 0.3 },
                restitution: 0.0,
                friction: 0.5,
                sensor: false,
                membership: 1,
                filter: u32::MAX,
                offset: Vec3::ZERO,
                surface: None,
            },
            Transform::from_position(Vec3::new(1.0, 0.0, 0.0)), // well inside the sensor
        ));

        sim.step().unwrap(); // registers both bodies + computes narrow phase at these positions

        let overlaps_of = |sim: &Sim, e: hecs::Entity| {
            sim.resources
                .get::<PhysicsState>()
                .unwrap()
                .overlapping(e)
                .unwrap()
        };

        assert_eq!(
            overlaps_of(&sim, sensor),
            vec![mover],
            "expected the sensor to report the overlapping mover"
        );
        assert_eq!(
            overlaps_of(&sim, mover),
            vec![sensor],
            "expected the mover to symmetrically report the overlapping sensor"
        );

        // Move the mover far away. Rapier's narrow phase runs at the START
        // of a step (before that step's integration moves anything — see
        // `PhysicsPipeline::step_inner`'s `detect_collisions` call, which
        // precedes its substep-integration loop), so it lags the kinematic
        // target by one tick: the first `step()` after `set_kinematic_translation`
        // integrates the body to its new position (proving `Transform`
        // already reflects it, same as `kinematic_body_pose_is_driven_by_...`),
        // but narrow phase for THAT step still ran against the pre-move
        // position. A second step is what lets narrow phase evaluate the
        // now-current position and drop the pair.
        sim.resources
            .get_mut::<PhysicsState>()
            .unwrap()
            .set_kinematic_translation(mover, Vec3::new(100.0, 0.0, 0.0))
            .unwrap();
        sim.step().unwrap();
        sim.step().unwrap();

        assert!(
            overlaps_of(&sim, sensor).is_empty(),
            "expected no overlap once the mover moved far outside the sensor"
        );
    }

    fn spawn_box(sim: &mut Sim, position: Vec3) -> hecs::Entity {
        sim.world.spawn((
            RigidBody {
                body_type: BodyType::Fixed,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            Collider {
                shape: ColliderShape::Box {
                    half_extents: Vec3::ONE,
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

    #[test]
    fn cast_ray_hits_a_fixed_collider_and_reports_entity_distance_point_normal() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);
        let target = spawn_box(&mut sim, Vec3::ZERO);
        sim.step().unwrap(); // registers the collider

        let hit = sim
            .resources
            .get::<PhysicsState>()
            .unwrap()
            .cast_ray(
                Vec3::new(0.0, 5.0, 0.0),
                Vec3::new(0.0, -1.0, 0.0),
                100.0,
                None,
            )
            .unwrap()
            .expect("expected the downward ray to hit the box");

        assert_eq!(hit.entity, target);
        assert!(
            (hit.distance - 4.0).abs() < 1e-4,
            "expected distance 4.0 (origin y=5 to box top y=1), got {}",
            hit.distance
        );
        assert!(
            (hit.point - Vec3::new(0.0, 1.0, 0.0)).length() < 1e-4,
            "expected the hit point at the box's top face, got {:?}",
            hit.point
        );
        assert!(
            (hit.normal - Vec3::new(0.0, 1.0, 0.0)).length() < 1e-4,
            "expected the surface normal to point straight up, got {:?}",
            hit.normal
        );
    }

    #[test]
    fn cast_ray_returns_none_on_a_miss() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);
        spawn_box(&mut sim, Vec3::ZERO);
        sim.step().unwrap();

        let hit = sim.resources.get::<PhysicsState>().unwrap().cast_ray(
            Vec3::new(100.0, 5.0, 0.0),
            Vec3::new(0.0, -1.0, 0.0),
            100.0,
            None,
        );
        assert!(
            hit.unwrap().is_none(),
            "expected a ray far from the box to miss"
        );
    }

    #[test]
    fn cast_ray_exclude_skips_the_named_entity() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);
        let target = spawn_box(&mut sim, Vec3::ZERO);
        sim.step().unwrap();

        let origin = Vec3::new(0.0, 5.0, 0.0);
        let direction = Vec3::new(0.0, -1.0, 0.0);
        let state = sim.resources.get::<PhysicsState>().unwrap();

        assert!(
            state
                .cast_ray(origin, direction, 100.0, None)
                .unwrap()
                .is_some(),
            "sanity check: the ray hits the box when nothing is excluded"
        );
        assert!(
            state
                .cast_ray(origin, direction, 100.0, Some(target))
                .unwrap()
                .is_none(),
            "expected excluding the only collider in the ray's path to produce a miss"
        );
    }

    #[test]
    fn calls_naming_an_entity_without_a_body_fail() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);
        let target = spawn_box(&mut sim, Vec3::ZERO);
        sim.step().unwrap(); // registers `target` only

        // Never given a RigidBody/Collider (ADR-0080): a ray told to skip
        // it would skip nothing, so it fails rather than hit what it was
        // meant to ignore.
        let unregistered = sim.world.spawn((Transform::from_position(Vec3::ZERO),));
        let state = sim.resources.get_mut::<PhysicsState>().unwrap();
        let codes = [
            state
                .cast_ray(Vec3::Y * 5.0, Vec3::NEG_Y, 100.0, Some(unregistered))
                .unwrap_err(),
            state.overlapping(unregistered).unwrap_err(),
            state.apply_force(unregistered, Vec3::X, true).unwrap_err(),
            state
                .set_kinematic_translation(unregistered, Vec3::X)
                .unwrap_err(),
            state
                .set_character_rotation(unregistered, glam::Quat::IDENTITY)
                .unwrap_err(),
            state.move_character(unregistered, Vec3::X).unwrap_err(),
        ]
        .map(|e| e.code());
        assert_eq!(codes, ["PHYSICS_UNKNOWN_BODY"; 6]);
        assert!(state.has_body(target) && !state.has_body(unregistered));
        // The calls that move a body by kind refuse the wrong kind.
        assert_eq!(
            state.apply_force(target, Vec3::X, true).unwrap_err().code(),
            "PHYSICS_BODY_NOT_DYNAMIC"
        );
        assert_eq!(
            state.move_character(target, Vec3::X).unwrap_err().code(),
            "PHYSICS_BODY_NOT_KINEMATIC"
        );
    }

    #[test]
    fn a_sphere_cast_stops_its_radius_short_and_a_capsule_its_extent() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);
        let target = spawn_box(&mut sim, Vec3::ZERO);
        sim.step().unwrap();
        let state = sim.resources.get::<PhysicsState>().unwrap();

        // A 0.5 m sphere 5 m above the box's top (y = 1), moving down at
        // any speed: it touches after 3.5 m, at the top's centre.
        let hit = state
            .cast_shape(
                CastShape::Sphere { radius: 0.5 },
                Vec3::new(0.0, 5.0, 0.0),
                glam::Quat::IDENTITY,
                Vec3::new(0.0, -7.0, 0.0),
                10.0,
                None,
            )
            .unwrap()
            .expect("the sphere hits the box");
        assert_eq!(hit.entity, target);
        assert!((hit.distance - 3.5).abs() < 1e-3, "{}", hit.distance);
        assert!(hit.point.abs_diff_eq(Vec3::Y, 1e-2), "{}", hit.point);
        assert!(hit.normal.abs_diff_eq(Vec3::Y, 1e-3), "{}", hit.normal);

        // An upright capsule (0.5 + 0.3 below its centre) from the side:
        // its round flank reaches the box's face (x = 1) after 5 - 1 - 0.3.
        let side = state
            .cast_shape(
                CastShape::Capsule {
                    half_height: 0.5,
                    radius: 0.3,
                },
                Vec3::new(5.0, 0.0, 0.0),
                glam::Quat::IDENTITY,
                Vec3::NEG_X,
                10.0,
                None,
            )
            .unwrap()
            .unwrap();
        assert!((side.distance - 3.7).abs() < 1e-3, "{}", side.distance);
        assert!(side.normal.abs_diff_eq(Vec3::X, 1e-3));

        // A ray down the same line passes beside a thin gap the sphere
        // can't: the cast is wide.
        assert!(state
            .cast_ray(Vec3::new(1.2, 5.0, 0.0), Vec3::NEG_Y, 10.0, None)
            .unwrap()
            .is_none());
        assert!(state
            .cast_shape(
                CastShape::Sphere { radius: 0.5 },
                Vec3::new(1.2, 5.0, 0.0),
                glam::Quat::IDENTITY,
                Vec3::NEG_Y,
                10.0,
                None,
            )
            .unwrap()
            .is_some());

        // Too short, excluded, or aimed away: nothing.
        let cast = |max: f32, exclude| {
            state
                .cast_shape(
                    CastShape::Sphere { radius: 0.5 },
                    Vec3::new(0.0, 5.0, 0.0),
                    glam::Quat::IDENTITY,
                    Vec3::NEG_Y,
                    max,
                    exclude,
                )
                .unwrap()
        };
        assert!(cast(3.0, None).is_none());
        assert!(cast(10.0, Some(target)).is_none());
        // Starting inside: a hit at once.
        let inside = state
            .cast_shape(
                CastShape::Sphere { radius: 0.2 },
                Vec3::new(0.0, 0.5, 0.0),
                glam::Quat::IDENTITY,
                Vec3::Y,
                10.0,
                None,
            )
            .unwrap()
            .unwrap();
        assert_eq!(inside.distance, 0.0);
    }

    #[test]
    fn a_shape_cast_passes_through_sensors_and_refuses_bad_questions() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);
        let mut sensor = Collider::new(ColliderShape::Sphere { radius: 1.0 });
        sensor.sensor = true;
        sim.world.spawn((
            RigidBody {
                body_type: BodyType::Fixed,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            sensor,
            Transform::from_position(Vec3::ZERO),
        ));
        sim.step().unwrap();
        let unregistered = sim.world.spawn((Transform::default(),));
        let state = sim.resources.get::<PhysicsState>().unwrap();
        let sphere = CastShape::Sphere { radius: 0.2 };
        let cast = |shape, rotation, direction, max: f32, exclude| {
            state.cast_shape(shape, Vec3::Y * 5.0, rotation, direction, max, exclude)
        };
        let q = glam::Quat::IDENTITY;
        assert!(cast(sphere, q, Vec3::NEG_Y, 10.0, None).unwrap().is_none());
        // The ray sees the sensor; the sweep doesn't.
        assert!(state
            .cast_ray(Vec3::Y * 5.0, Vec3::NEG_Y, 10.0, None)
            .unwrap()
            .is_some());
        let code = |r: Result<Option<ShapeHit>, PhysicsError>| r.unwrap_err().code();
        for bad in [
            cast(CastShape::Sphere { radius: 0.0 }, q, Vec3::Y, 1.0, None),
            cast(
                CastShape::Capsule {
                    half_height: -1.0,
                    radius: 0.2,
                },
                q,
                Vec3::Y,
                1.0,
                None,
            ),
            cast(sphere, q, Vec3::ZERO, 1.0, None),
            cast(sphere, q, Vec3::new(f32::NAN, 0.0, 0.0), 1.0, None),
            cast(
                sphere,
                glam::Quat::from_xyzw(0.0, 0.0, 0.0, 0.0),
                Vec3::Y,
                1.0,
                None,
            ),
            cast(sphere, q, Vec3::Y, -1.0, None),
            cast(sphere, q, Vec3::Y, f32::NAN, None),
        ] {
            assert_eq!(code(bad), "PHYSICS_INVALID_QUERY");
        }
        assert_eq!(
            code(cast(sphere, q, Vec3::Y, 1.0, Some(unregistered))),
            "PHYSICS_UNKNOWN_BODY"
        );
        // Spelled as a scene spells a collider's shape.
        let capsule: CastShape =
            serde_json::from_str(r#"{"kind": "capsule", "half_height": 0.5, "radius": 0.3}"#)
                .unwrap();
        assert_eq!(
            capsule,
            CastShape::Capsule {
                half_height: 0.5,
                radius: 0.3
            }
        );
        assert!(serde_json::from_str::<CastShape>(r#"{"kind": "box"}"#).is_err());
    }

    /// Bodies at rest: each its collider and where it is.
    fn bodies<const N: usize>(bodies: [(Collider, Vec3); N]) -> (Sim, [hecs::Entity; N]) {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);
        let entities = bodies.map(|(collider, at)| {
            sim.world.spawn((
                RigidBody {
                    body_type: BodyType::KinematicPositionBased,
                    linear_damping: 0.0,
                    angular_damping: 0.0,
                },
                collider,
                Transform::from_position(at),
            ))
        });
        sim.step().unwrap();
        (sim, entities)
    }

    fn ball(radius: f32, membership: u32, filter: u32, sensor: bool) -> Collider {
        Collider {
            membership,
            filter,
            sensor,
            ..Collider::new(ColliderShape::Sphere { radius })
        }
    }

    const ROBOT: u32 = 1 << 1;
    const HITBOX: u32 = 1 << 2;

    #[test]
    fn a_shot_passes_the_movement_capsule_and_hits_the_weak_point_inside_it() {
        // From the shooter at the origin, along +X: its own two bodies, a
        // trigger zone, a robot's movement shape, and inside that a weak
        // point that collides with nothing (`filter = 0`).
        let (sim, [me, gun, zone, robot, weak]) = bodies([
            (ball(0.4, 1, u32::MAX, false), Vec3::ZERO),
            (ball(0.1, 1, u32::MAX, false), Vec3::X),
            (ball(1.0, 1, u32::MAX, true), Vec3::X * 4.0),
            (ball(1.0, ROBOT, u32::MAX, false), Vec3::X * 10.0),
            (ball(0.25, HITBOX, 0, false), Vec3::X * 10.0),
        ]);
        let state = sim.resources.get::<PhysicsState>().unwrap();
        let sphere = CastShape::Sphere { radius: 0.05 };
        let first = |filter: QueryFilter| {
            let ray = state
                .cast_ray_filtered(Vec3::ZERO, Vec3::X * 3.0, 100.0, &filter)
                .unwrap();
            let sweep = state
                .cast_shape_filtered(
                    sphere,
                    Vec3::ZERO,
                    glam::Quat::IDENTITY,
                    Vec3::X,
                    100.0,
                    &filter,
                )
                .unwrap();
            // A thin sweep finds what the ray does, its radius sooner.
            assert_eq!(ray.map(|h| h.entity), sweep.map(|h| h.entity));
            ray.map(|h| (h.entity, (h.distance * 100.0).round() / 100.0))
        };
        let own = [me, gun];

        assert_eq!(first(QueryFilter::new()), Some((me, 0.0)));
        assert_eq!(first(QueryFilter::new().exclude(&own[..1])).unwrap().0, gun);
        let past_own = QueryFilter::new().exclude(&own);
        // Metres, though the direction was three long.
        assert_eq!(first(past_own), Some((robot, 9.0)));
        assert_eq!(first(past_own.with_sensors()), Some((zone, 3.0)));
        // By group, and by naming the robot.
        assert_eq!(first(past_own.mask(HITBOX)), Some((weak, 9.75)));
        assert_eq!(first(past_own.mask(1)), None);
        let all = [me, gun, robot];
        assert_eq!(first(QueryFilter::new().exclude(&all)), Some((weak, 9.75)));
        // As a body in group 1 would see it, the weak point isn't there.
        assert_eq!(first(QueryFilter::new().exclude(&all).membership(1)), None);
        assert_eq!(first(past_own.membership(1)), Some((robot, 9.0)));
    }

    #[test]
    fn excluding_an_entity_without_a_body_is_fine_in_a_filter() {
        let (mut sim, [target]) = bodies([(ball(1.0, 1, u32::MAX, false), Vec3::ZERO)]);
        let bare = sim.world.spawn((Transform::default(),));
        let state = sim.resources.get::<PhysicsState>().unwrap();
        let exclude = [bare];
        let hit = state
            .cast_ray_filtered(
                Vec3::Y * 5.0,
                Vec3::NEG_Y,
                10.0,
                &QueryFilter::new().exclude(&exclude),
            )
            .unwrap();
        assert_eq!(hit.unwrap().entity, target);
    }

    #[test]
    fn a_blast_finds_everything_in_reach_in_order_with_its_nearest_point() {
        let (sim, [near, far, zone, out, hitbox]) = bodies([
            (ball(0.5, 1, u32::MAX, false), Vec3::X * 2.0),
            (ball(0.5, 1, u32::MAX, false), Vec3::Z * -3.25),
            (ball(0.5, 1, u32::MAX, true), Vec3::Y * 2.0),
            (ball(0.5, 1, u32::MAX, false), Vec3::X * 3.6),
            (ball(0.5, HITBOX, 0, false), Vec3::ZERO),
        ]);
        let state = sim.resources.get::<PhysicsState>().unwrap();
        let blast = |filter: QueryFilter| {
            state
                .overlap_shape(
                    CastShape::Sphere { radius: 3.0 },
                    Vec3::ZERO,
                    glam::Quat::IDENTITY,
                    &filter,
                )
                .unwrap()
        };
        let entities = |found: &[Overlap]| found.iter().map(|o| o.entity).collect::<Vec<_>>();

        let found = blast(QueryFilter::new());
        assert_eq!(entities(&found), [near, far, hitbox]);
        assert!((found[0].distance - 1.5).abs() < 1e-4);
        assert!(found[0].point.abs_diff_eq(Vec3::X * 1.5, 1e-4));
        assert!((found[1].distance - 2.75).abs() < 1e-4);
        assert_eq!(found[2].distance, 0.0, "the blast is inside it");

        assert_eq!(
            entities(&blast(QueryFilter::new().with_sensors())),
            [near, far, zone, hitbox]
        );
        assert_eq!(entities(&blast(QueryFilter::new().mask(HITBOX))), [hitbox]);
        let skip = [near, hitbox];
        assert_eq!(entities(&blast(QueryFilter::new().exclude(&skip))), [far]);

        // A capsule lying along X reaches what the sphere didn't.
        let lying = state
            .overlap_shape(
                CastShape::Capsule {
                    half_height: 3.0,
                    radius: 0.2,
                },
                Vec3::ZERO,
                glam::Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
                &QueryFilter::new(),
            )
            .unwrap();
        assert_eq!(entities(&lying), [near, out, hitbox]);
    }

    #[test]
    fn filtered_queries_refuse_bad_questions() {
        let (sim, _) = bodies([]);
        let state = sim.resources.get::<PhysicsState>().unwrap();
        let all = QueryFilter::new();
        let ray = |origin, way, max| {
            state
                .cast_ray_filtered(origin, way, max, &all)
                .unwrap_err()
                .code()
        };
        let sphere = |radius, center, rotation| {
            state
                .overlap_shape(CastShape::Sphere { radius }, center, rotation, &all)
                .unwrap_err()
                .code()
        };
        let q = glam::Quat::IDENTITY;
        assert_eq!(
            [
                ray(Vec3::NAN, Vec3::X, 1.0),
                ray(Vec3::ZERO, Vec3::ZERO, 1.0),
                ray(Vec3::ZERO, Vec3::X, -1.0),
                ray(Vec3::ZERO, Vec3::X, f32::NAN),
                sphere(0.0, Vec3::ZERO, q),
                sphere(1.0, Vec3::INFINITY, q),
                sphere(1.0, Vec3::ZERO, glam::Quat::from_xyzw(0.0, 0.0, 0.0, 0.0)),
            ],
            ["PHYSICS_INVALID_QUERY"; 7]
        );
    }

    #[test]
    fn queries_find_a_body_where_its_last_step_took_it() {
        let (mut sim, [door]) = bodies([(ball(0.5, 1, u32::MAX, false), Vec3::ZERO)]);
        // 30 m in one tick, then 1 m in one tick: a leap and a run.
        for x in [30.0, 31.0, 32.0] {
            sim.world.get::<&mut Transform>(door).unwrap().position.x = x;
            sim.step().unwrap();
            let state = sim.resources.get::<PhysicsState>().unwrap();
            let all = QueryFilter::new();
            let sphere = CastShape::Sphere { radius: 0.1 };
            let q = glam::Quat::IDENTITY;
            let (here, above) = (Vec3::X * x, Vec3::new(x, 5.0, 0.0));
            let found = state.overlap_shape(sphere, here, q, &all).unwrap();
            assert_eq!(found.len(), 1, "at {x}");
            assert!(state
                .cast_ray_filtered(above, Vec3::NEG_Y, 9.0, &all)
                .unwrap()
                .is_some());
            assert!(state
                .cast_shape_filtered(sphere, above, q, Vec3::NEG_Y, 9.0, &all)
                .unwrap()
                .is_some());
        }
    }
}
