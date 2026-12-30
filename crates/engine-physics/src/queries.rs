//! Read-only queries against `PhysicsState`'s already-computed rapier
//! narrow-phase/query-pipeline state (sensor overlap, raycasts — see
//! `character.rs` for the character-controller mechanism, which drives a
//! body rather than just querying state). Split out from `system.rs`
//! (which owns `PhysicsState`'s definition and the per-tick `physics_step`
//! mutation path) — a second `impl PhysicsState` block here is ordinary
//! Rust; only cross-crate `impl`s are restricted by the orphan rule.

use rapier3d::parry::query::ShapeCastOptions;
use rapier3d::parry::shape::{Ball, Capsule};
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

/// A shape swept through the world by [`PhysicsState::cast_shape`]
/// (ADR-0090): a sphere, or a capsule upright along its rotation's +Y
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

impl PhysicsState {
    /// Sweeps `shape`, centred at `origin` and turned by `rotation`, along
    /// `direction` (normalized here; `distance` on a hit is metres) up to
    /// `max_distance`, and returns the first collider it touches
    /// (ADR-0090). Like [`Self::cast_ray`], `exclude` skips one entity's
    /// body (the caller's own), failing with `PHYSICS_UNKNOWN_BODY` if it
    /// has none. Unlike it, sensors are never hit: a sweep asks what a
    /// moving thing would bump into, and a trigger zone isn't that.
    ///
    /// Fails with `PHYSICS_INVALID_QUERY` for a radius that isn't
    /// positive, a negative `half_height`, a non-finite `origin` or
    /// `rotation`, a zero `rotation` or `direction`, or a `max_distance`
    /// that's negative or NaN. A shape that starts touching or inside a
    /// collider hits it at distance 0, with the normal pushing it out.
    pub fn cast_shape(
        &self,
        shape: CastShape,
        origin: glam::Vec3,
        rotation: glam::Quat,
        direction: glam::Vec3,
        max_distance: f32,
        exclude: Option<hecs::Entity>,
    ) -> Result<Option<ShapeHit>, PhysicsError> {
        let invalid = |reason: String| PhysicsError::InvalidQuery { reason };
        shape.check().map_err(invalid)?;
        if !origin.is_finite() {
            return Err(invalid(format!(
                "a shape cast's origin must be finite (got {origin})"
            )));
        }
        if !rotation.is_finite() || rotation.length_squared() < 1e-12 {
            return Err(invalid(format!(
                "a shape cast's rotation must be finite and non-zero (got {rotation})"
            )));
        }
        let Some(unit) = direction.try_normalize() else {
            return Err(invalid(format!(
                "a shape cast's direction must be finite and non-zero (got {direction})"
            )));
        };
        if max_distance.is_nan() || max_distance < 0.0 {
            return Err(invalid(format!(
                "a shape cast's max_distance must be non-negative (got {max_distance})"
            )));
        }
        let mut filter = rp::QueryFilter::default().exclude_sensors();
        if let Some(entity) = exclude {
            let (handle, _) = self.body(entity)?;
            filter = filter.exclude_rigid_body(handle);
        }
        let pose = rp::Pose::from_parts(origin, rotation.normalize());
        let options = ShapeCastOptions {
            max_time_of_impact: max_distance,
            target_distance: 0.0,
            stop_at_penetration: true,
            compute_impact_geometry_on_penetration: true,
        };
        let hit = match shape {
            CastShape::Sphere { radius } => {
                self.world
                    .cast_shape(&pose, unit, &Ball::new(radius), options, filter)
            }
            CastShape::Capsule {
                half_height,
                radius,
            } => self.world.cast_shape(
                &pose,
                unit,
                &Capsule::new_y(half_height, radius),
                options,
                filter,
            ),
        };
        let Some((collider, hit)) = hit else {
            return Ok(None);
        };
        Ok(Some(ShapeHit {
            entity: self.entity_by_collider[&collider],
            distance: hit.time_of_impact,
            point: hit.witness1,
            normal: hit.normal1,
        }))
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
    /// (typically the caller's own, so a raycast doesn't hit its origin).
    ///
    /// `solid: true` is passed to rapier unconditionally — an origin that
    /// starts inside a shape reports an immediate `toi=0` hit rather than
    /// passing through to what's behind it. No concrete need yet for the
    /// hollow-shape variant, so it isn't exposed as a parameter.
    ///
    /// Returns `Ok(None)` on a miss. Fails with `PHYSICS_UNKNOWN_BODY` if
    /// `exclude` names an entity with no registered body (ADR-0080), rather
    /// than casting a ray that could hit the body it was meant to skip.
    pub fn cast_ray(
        &self,
        origin: glam::Vec3,
        direction: glam::Vec3,
        max_toi: f32,
        exclude: Option<hecs::Entity>,
    ) -> Result<Option<RaycastHit>, PhysicsError> {
        let ray = rp::Ray::new(origin, direction);
        let mut filter = rp::QueryFilter::default();
        if let Some(entity) = exclude {
            let (handle, _) = self.body(entity)?;
            filter = filter.exclude_rigid_body(handle);
        }
        let Some((collider_handle, hit)) = self
            .world
            .cast_ray_and_get_normal(&ray, max_toi, true, filter)
        else {
            return Ok(None);
        };
        let entity = self.entity_by_collider[&collider_handle];
        Ok(Some(RaycastHit {
            entity,
            distance: hit.time_of_impact,
            point: ray.point_at(hit.time_of_impact),
            normal: hit.normal,
        }))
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
}
