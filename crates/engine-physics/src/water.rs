//! Water bodies meet (ADR-0112): what its surface is at a point, and the
//! lift and drag it gives what floats, sinks or drifts in it.

use engine_core::{
    entity_label, falling, mouths_in, FluidVolume, Fluids, Mouth, Stream, StreamCourse, Transform,
    WaterSurface,
};
use glam::{Vec2, Vec3};
use serde::{Deserialize, Serialize};

use crate::components::{BodyType, Collider, ColliderShape, RigidBody};
use crate::error::PhysicsError;
use crate::system::PhysicsState;

/// The most of a part's own speed through the water that drag may take in
/// one tick, so it never pushes it back the other way.
const MOST_DRAG: f32 = 0.5;

/// Lifted by the `FluidVolume`s it's in (ADR-0112), on a `dynamic` body.
/// Its collider's box is cut into parts, each lifted by how much of it is
/// under the surface where it is and dragged by how fast it moves through
/// the water there, so it bobs, tilts with the waves and comes to rest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "BuoyancyFields")]
pub struct Buoyancy {
    /// Kilograms a cubic metre, whatever its `RigidBody` weighs: less than
    /// the fluid's floats, that share of it under.
    pub density: f32,
    /// How much the water slows it: 1 is a crate's, less a hull's.
    pub drag: f32,
    /// Where its parts are, in its own space, over those its collider
    /// gives: for a hull its collider is only roughly the shape of.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<[f32; 3]>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BuoyancyFields {
    #[serde(default = "default_density")]
    density: f32,
    #[serde(default = "default_drag")]
    drag: f32,
    #[serde(default)]
    points: Vec<[f32; 3]>,
}

fn default_density() -> f32 {
    500.0
}
fn default_drag() -> f32 {
    1.0
}

/// At most this many `points`.
const MAX_POINTS: usize = 64;

impl Default for Buoyancy {
    fn default() -> Self {
        Self {
            density: default_density(),
            drag: default_drag(),
            points: Vec::new(),
        }
    }
}

impl TryFrom<BuoyancyFields> for Buoyancy {
    type Error = String;

    fn try_from(f: BuoyancyFields) -> Result<Self, String> {
        let buoyancy = Buoyancy {
            density: f.density,
            drag: f.drag,
            points: f.points,
        };
        buoyancy.validate()?;
        Ok(buoyancy)
    }
}

impl Buoyancy {
    /// The error is a sentence naming the field.
    pub fn validate(&self) -> Result<(), String> {
        if !(self.density.is_finite() && self.density > 0.0) {
            return Err(format!(
                "Buoyancy density must be a finite, positive number (got {})",
                self.density
            ));
        }
        if !(self.drag.is_finite() && (0.0..=100.0).contains(&self.drag)) {
            return Err(format!(
                "Buoyancy drag must be a number from 0 to 100 (got {})",
                self.drag
            ));
        }
        let finite = self.points.iter().flatten().all(|v| v.is_finite());
        match finite && self.points.len() <= MAX_POINTS {
            true => Ok(()),
            false => Err(format!(
                "Buoyancy points must be at most {MAX_POINTS} finite [x, y, z] (got {:?})",
                self.points
            )),
        }
    }
}

/// A part of a floating body: its middle, and half its size along the
/// body's axes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HullPart {
    pub center: Vec3,
    pub half: Vec3,
}

impl HullPart {
    /// How far it reaches over and under its middle, taken to be the same
    /// whichever way up it is: exact for a body lying on its broadest side,
    /// as one floating does. Were it to change as the body turned, the lift
    /// would do work over a turn, and a plank would tumble for good.
    fn reach(&self) -> f32 {
        self.half.min_element().max(1e-4)
    }
}

/// The parts `collider` is cut into, in its body's space, or round
/// `points` if there are any. None for one without bounds.
pub fn hull_parts(collider: &Collider, points: &[[f32; 3]]) -> Vec<HullPart> {
    // Half the box that holds as much as the shape does, more or less.
    let half = match collider.shape {
        ColliderShape::Box { half_extents } => half_extents,
        ColliderShape::Sphere { radius } => Vec3::splat(radius * 0.806),
        ColliderShape::Capsule {
            half_height,
            radius,
        } => Vec3::new(radius * 0.886, half_height + radius * 0.667, radius * 0.886),
        ColliderShape::Cylinder {
            half_height,
            radius,
        } => Vec3::new(radius * 0.886, half_height, radius * 0.886),
        ColliderShape::HalfSpace {} | ColliderShape::Terrain {} | ColliderShape::Mesh { .. } => {
            return Vec::new()
        }
    };
    if !points.is_empty() {
        let volume = half.x * half.y * half.z / points.len() as f32;
        return points
            .iter()
            .map(|&p| HullPart {
                center: p.into(),
                half: Vec3::splat(volume.cbrt()),
            })
            .collect();
    }
    // Two along each axis, and up to six along one that's longer.
    let least = half.min_element();
    let cuts = half
        .to_array()
        .map(|h| ((h / least).round() as u32).clamp(2, 6));
    let part = half / Vec3::from(cuts.map(|c| c as f32));
    let mut parts = Vec::new();
    for x in 0..cuts[0] {
        for y in 0..cuts[1] {
            for z in 0..cuts[2] {
                let at = Vec3::new(x as f32, y as f32, z as f32) * 2.0 + 1.0;
                parts.push(HullPart {
                    center: collider.offset - half + part * at,
                    half: part,
                });
            }
        }
    }
    parts
}

/// The world's `FluidVolume`s and `Stream`s at one moment.
#[derive(Debug, Clone, Default)]
pub struct Waters {
    volumes: Vec<Water>,
    streams: Vec<RunningWater>,
}

/// A body of water.
#[derive(Debug, Clone)]
pub struct Water {
    pub entity: hecs::Entity,
    pub volume: FluidVolume,
    pub surface: WaterSurface,
    /// Where streams run into it.
    pub mouths: Vec<Mouth>,
}

impl Water {
    /// How fast it goes at `(x, z)`, m/s along the two.
    pub fn flow(&self, x: f32, z: f32) -> Vec2 {
        let own = Vec2::from(self.volume.current);
        let p = Vec2::new(x, z);
        self.mouths.iter().fold(own, |sum, m| sum + m.flow(p))
    }
}

/// A stream (ADR-0113).
#[derive(Debug, Clone)]
pub struct RunningWater {
    pub entity: hecs::Entity,
    pub stream: Stream,
    pub course: StreamCourse,
}

/// The water over or under a point, from [`Waters::at`].
#[derive(Debug, Clone, Copy)]
pub struct WaterAt<'a> {
    pub entity: hecs::Entity,
    /// The profile it's of.
    pub fluid: &'a str,
    /// How much slower someone walks in it up to the chest, 0 to 1.
    pub wading: f32,
    /// The surface's height there, in the world.
    pub height: f32,
    /// Upward, of the waves there.
    pub normal: Vec3,
    /// How fast the surface rises, m/s.
    pub rise: f32,
    /// How fast the water goes, m/s: a current's way along the ground, a
    /// stream's down its slope.
    pub flow: Vec3,
    /// The height of its floor.
    pub bottom: f32,
}

impl Waters {
    /// Every one that's valid, as it is `time` seconds into the sim: a
    /// system's [`water_time`]. By entity.
    pub fn of(world: &hecs::World, time: f64) -> Self {
        let mut streams: Vec<RunningWater> = world
            .query::<(&Stream, &Transform)>()
            .iter()
            .filter(|(_, (s, t))| {
                s.validate().is_ok() && FluidVolume::validate_transform(t).is_ok()
            })
            .map(|(entity, (stream, transform))| RunningWater {
                entity,
                course: stream.course(transform.position),
                stream: stream.clone(),
            })
            .collect();
        streams.sort_by_key(|s| s.entity.to_bits());
        let mut volumes: Vec<Water> = world
            .query::<(&FluidVolume, &Transform)>()
            .iter()
            .filter(|(_, (v, t))| {
                v.validate().is_ok() && FluidVolume::validate_transform(t).is_ok()
            })
            .map(|(entity, (volume, transform))| {
                let surface = volume.surface(transform.position, time);
                let courses = streams.iter().map(|s| &s.course);
                Water {
                    entity,
                    mouths: mouths_in(courses, surface.center, surface.half),
                    surface,
                    volume: volume.clone(),
                }
            })
            .collect();
        volumes.sort_by_key(|w| w.entity.to_bits());
        Self { volumes, streams }
    }

    pub fn is_empty(&self) -> bool {
        self.volumes.is_empty() && self.streams.is_empty()
    }

    /// The `FluidVolume`s.
    pub fn iter(&self) -> impl Iterator<Item = &Water> {
        self.volumes.iter()
    }

    /// The `Stream`s.
    pub fn streams(&self) -> impl Iterator<Item = &RunningWater> {
        self.streams.iter()
    }

    /// The water over or under the world point `(x, z)`: the highest
    /// there, `None` off it all. Its waves, not its ripples.
    pub fn at(&self, x: f32, z: f32) -> Option<WaterAt<'_>> {
        self.beneath(x, z, f32::INFINITY)
    }

    /// The highest water over or under `(x, z)` whose floor is no higher
    /// than `y`: what something reaching up to `y` there may be in. What's
    /// under a fall or behind it isn't in the fall.
    pub fn beneath(&self, x: f32, z: f32, y: f32) -> Option<WaterAt<'_>> {
        let mut best: Option<WaterAt> = None;
        let mut see = |found| {
            let found: WaterAt = found;
            if found.bottom <= y && best.is_none_or(|b| found.height > b.height) {
                best = Some(found);
            }
        };
        for w in self.volumes.iter().filter(|w| w.surface.covers(x, z)) {
            let point = w.surface.at(x, z);
            let flow = w.flow(x, z);
            see(WaterAt {
                entity: w.entity,
                fluid: &w.volume.fluid,
                wading: w.volume.wading,
                height: point.height,
                normal: point.normal,
                rise: point.rise,
                flow: Vec3::new(flow.x, 0.0, flow.y),
                bottom: w.surface.bottom,
            });
        }
        for s in &self.streams {
            let Some(point) = s.course.at(x, z) else {
                continue;
            };
            see(WaterAt {
                entity: s.entity,
                fluid: &s.stream.fluid,
                wading: s.stream.wading,
                height: point.height,
                normal: point.normal,
                rise: 0.0,
                flow: point.flow,
                bottom: point.bottom,
            });
        }
        best
    }

    /// The water `p` is under: how deep, and what it's in.
    pub fn over(&self, p: Vec3) -> Option<(f32, WaterAt<'_>)> {
        let water = self.beneath(p.x, p.z, p.y)?;
        (p.y < water.height && p.y > water.bottom).then_some((water.height - p.y, water))
    }
}

/// The height of the water's surface over or under `(x, z)`, `time`
/// seconds into the sim; `None` where there's none.
pub fn water_height_at(world: &hecs::World, time: f64, x: f32, z: f32) -> Option<f32> {
    Waters::of(world, time).at(x, z).map(|w| w.height)
}

/// When the picture of the state a tick leaves is of: a system run on
/// `tick` moves things to where they're drawn with the water as it is
/// then.
pub fn water_time(tick: u64, dt: f32) -> f64 {
    (tick + 1) as f64 * f64::from(dt)
}

impl PhysicsState {
    /// Applies a force at the world point `point` of `entity`'s dynamic
    /// body, turning it too, for the next step only. Like
    /// [`Self::apply_force`], and it fails as it does.
    pub fn apply_force_at_point(
        &mut self,
        entity: hecs::Entity,
        force: Vec3,
        point: Vec3,
        wake_up: bool,
    ) -> Result<(), PhysicsError> {
        // Finds the same faults.
        self.apply_force(entity, Vec3::ZERO, wake_up)?;
        let (handle, _) = self.body(entity)?;
        self.world.bodies[handle].add_force_at_point(force, point, wake_up);
        Ok(())
    }

    /// `entity`'s body's mass, kilograms, as rapier has it: its collider's
    /// volume at a density of 1, and 0 for one that isn't dynamic.
    /// `PHYSICS_UNKNOWN_BODY` without one.
    pub fn mass(&self, entity: hecs::Entity) -> Result<f32, PhysicsError> {
        let (handle, _) = self.body(entity)?;
        Ok(self.world.bodies[handle].mass())
    }

    /// How fast the world point `point` of `entity`'s body moves, its
    /// turning included, m/s. `PHYSICS_UNKNOWN_BODY` without one.
    pub fn velocity_at_point(
        &self,
        entity: hecs::Entity,
        point: Vec3,
    ) -> Result<Vec3, PhysicsError> {
        let (handle, _) = self.body(entity)?;
        Ok(self.world.bodies[handle].velocity_at_point(point))
    }
}

/// Lifts and drags every body with a `Buoyancy` by the water it's in, for
/// the next physics step. The `fluids` system's.
pub fn float_bodies(
    world: &hecs::World,
    physics: &mut PhysicsState,
    waters: &Waters,
    fluids: &Fluids,
    dt: f32,
) -> Result<(), PhysicsError> {
    let mut floating: Vec<_> = world
        .query::<(&Buoyancy, &Collider, &RigidBody)>()
        .iter()
        .map(|(e, (b, c, r))| (e, b.clone(), c.clone(), r.body_type))
        .collect();
    floating.sort_by_key(|(e, ..)| e.to_bits());
    for (entity, buoyancy, collider, body_type) in floating {
        buoyancy
            .validate()
            .map_err(|reason| PhysicsError::InvalidBuoyancy {
                entity: entity_label(world, entity),
                reason,
            })?;
        if body_type != BodyType::Dynamic {
            return Err(PhysicsError::InvalidBuoyancy {
                entity: entity_label(world, entity),
                reason: "only a dynamic body floats".to_string(),
            });
        }
        // Spawned this tick: it's a body from the next.
        if waters.is_empty() || !physics.has_body(entity) {
            continue;
        }
        let gravity = -physics.world.gravity.y;
        let (handle, _) = physics.body(entity)?;
        let body = &physics.world.bodies[handle];
        let (mass, position, rotation) = (body.mass(), body.translation(), *body.rotation());
        let parts = hull_parts(&collider, &buoyancy.points);
        let share = mass / parts.len().max(1) as f32;
        let mut pushes = Vec::new();
        for part in &parts {
            let at = position + rotation * part.center;
            let reach = part.reach();
            let Some(water) = waters.beneath(at.x, at.z, at.y + reach) else {
                continue;
            };
            let under = ((water.height - at.y + reach) / (2.0 * reach)).clamp(0.0, 1.0);
            if under <= 0.0 {
                continue;
            }
            // How much heavier the fluid is, of a profile the scene has
            // (the `fluids` system checks).
            let Some(fluid) = fluids.get(water.fluid) else {
                continue;
            };
            let heavier = fluid.density / buoyancy.density;
            // Up out of the slope it's on, so waves carry it along.
            // Falling water holds nothing up: it falls as fast itself.
            let holds = 1.0 - falling((1.0 - water.normal.y * water.normal.y).max(0.0).sqrt());
            let lift = water.normal / water.normal.y.max(0.5) * (gravity * heavier * under * holds);
            // The water there goes up and down with its surface, less the
            // deeper it is.
            let deep = (water.height - at.y).max(0.0);
            let moving = Vec3::Y * (water.rise * (-deep).exp());
            let through = body.velocity_at_point(at) - moving - water.flow;
            // Slow things are held by the fluid's thickness, and fast ones
            // by its weight.
            let thick = (fluid.viscosity / 0.001).sqrt().min(30.0);
            let rate = buoyancy.drag * heavier * under * (0.6 * thick + 1.2 * through.length());
            let drag = through * -(rate.min(MOST_DRAG / dt));
            pushes.push((at, (lift + drag) * share));
        }
        for (at, force) in pushes {
            physics.apply_force_at_point(entity, force, at, true)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{physics_step, physics_sync};
    use engine_core::scheduler::{SystemArgs, SystemError};
    use engine_core::sim::Sim;

    fn floats(args: &mut SystemArgs) -> Result<(), SystemError> {
        let waters = Waters::of(args.world, water_time(args.tick, args.dt));
        let fluids = args.resources.required::<Fluids>().clone();
        let physics = args.resources.get_mut::<PhysicsState>().unwrap();
        float_bodies(args.world, physics, &waters, &fluids, args.dt)?;
        Ok(())
    }

    /// A pool 10 m deep with its surface at 0, and waves `height` high.
    fn pool(height: f32) -> Sim {
        let mut sim = Sim::new(1, 1.0 / 60.0);
        sim.scheduler_mut().add_tick_start("physics", physics_sync);
        sim.scheduler_mut().add_system("fluids", floats);
        sim.scheduler_mut().add_system("physics", physics_step);
        let mut volume = FluidVolume::new("water", [60.0, 10.0, 60.0]);
        volume.waves.height = height;
        volume.waves.length = 4.0;
        sim.world.spawn((Transform::default(), volume));
        sim
    }

    fn drop_in(sim: &mut Sim, shape: ColliderShape, density: f32, from: Transform) -> hecs::Entity {
        sim.world.spawn((
            from,
            RigidBody {
                body_type: BodyType::Dynamic,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            Collider::new(shape),
            Buoyancy {
                density,
                ..Buoyancy::default()
            },
        ))
    }

    fn cube(half: f32) -> ColliderShape {
        ColliderShape::Box {
            half_extents: Vec3::splat(half),
        }
    }

    fn at(sim: &Sim, e: hecs::Entity) -> Transform {
        *sim.world.get::<&Transform>(e).unwrap()
    }

    #[test]
    fn a_crate_rests_with_its_densitys_share_under() {
        for density in [250.0, 500.0, 800.0] {
            let mut sim = pool(0.0);
            let from = Transform::from_position(Vec3::new(0.0, 1.0, 0.0));
            let e = drop_in(&mut sim, cube(0.5), density, from);
            for _ in 0..1200 {
                sim.step().unwrap();
            }
            let under = 0.5 - at(&sim, e).position.y;
            assert!(
                (under - density / 1000.0).abs() < 0.02,
                "{density}: {under}"
            );
        }
    }

    #[test]
    fn a_dense_one_sinks_slower_than_it_falls() {
        let mut sim = pool(0.0);
        let from = Transform::from_position(Vec3::new(0.0, -0.6, 0.0));
        let e = drop_in(&mut sim, cube(0.5), 2600.0, from);
        for _ in 0..60 {
            sim.step().unwrap();
        }
        let fell = -0.6 - at(&sim, e).position.y;
        assert!(fell > 0.8 && fell < 3.5, "{fell} m in a second");
    }

    #[test]
    fn one_on_its_side_rights_itself_and_comes_to_rest() {
        let mut sim = pool(0.0);
        let plank = ColliderShape::Box {
            half_extents: Vec3::new(1.0, 0.1, 0.5),
        };
        let from = Transform {
            rotation: glam::Quat::from_rotation_z(1.2),
            ..Transform::default()
        };
        let e = drop_in(&mut sim, plank, 500.0, from);
        for _ in 0..1800 {
            sim.step().unwrap();
        }
        let up = at(&sim, e).rotation * Vec3::Y;
        assert!(up.y.abs() > 0.999, "{up}");
        let physics = sim.resources.get::<PhysicsState>().unwrap();
        let speed = physics.velocity_at_point(e, Vec3::new(1.0, 0.0, 0.0));
        let speed = speed.unwrap().length();
        assert!(speed < 0.02, "{speed}");
    }

    #[test]
    fn waves_lift_and_tilt_it() {
        let mut sim = pool(0.35);
        let e = drop_in(&mut sim, cube(0.3), 400.0, Transform::default());
        let (mut low, mut high, mut tilt, mut off) = (f32::MAX, f32::MIN, 0.0_f32, 0.0_f32);
        for i in 0..1200 {
            sim.step().unwrap();
            if i < 300 {
                continue;
            }
            let t = at(&sim, e);
            (low, high) = (low.min(t.position.y), high.max(t.position.y));
            tilt = tilt.max((t.rotation * Vec3::Y).angle_between(Vec3::Y));
            let time = sim.tick as f64 * f64::from(sim.dt);
            let p = t.position;
            let height = water_height_at(&sim.world, time, p.x, p.z).unwrap();
            // It sits 0.06 under the surface.
            off = off.max((p.y - 0.06 - height).abs());
        }
        assert!(high - low > 0.2, "{low} to {high}");
        assert!(tilt > 0.08, "{tilt}");
        assert!(off < 0.2, "it's {off} m from where the surface is");
    }

    #[test]
    fn a_spin_dies_down_in_water_and_not_out_of_it() {
        let spun = |wet: bool| {
            let mut sim = pool(0.0);
            let y = if wet { -3.0 } else { 300.0 };
            let from = Transform::from_position(Vec3::new(0.0, y, 0.0));
            let e = drop_in(&mut sim, cube(0.5), 1000.0, from);
            sim.step().unwrap();
            let p = at(&sim, e).position;
            let edge = Vec3::new(0.5, 0.0, 0.0);
            for side in [1.0, -1.0] {
                let physics = sim.resources.get_mut::<PhysicsState>().unwrap();
                let force = Vec3::new(0.0, 0.0, 40.0 * side);
                physics
                    .apply_force_at_point(e, force, p + edge * side, true)
                    .unwrap();
            }
            for _ in 0..60 {
                sim.step().unwrap();
            }
            let physics = sim.resources.get::<PhysicsState>().unwrap();
            let p = at(&sim, e).position;
            let speed = |side: Vec3| physics.velocity_at_point(e, p + side).unwrap();
            (speed(edge) - speed(-edge)).length()
        };
        let (dry, wet) = (spun(false), spun(true));
        assert!(dry > 0.5, "{dry}");
        assert!(wet < dry * 0.6, "{wet} of {dry}");
    }

    #[test]
    fn what_a_point_is_under_and_the_faults_are_named() {
        let mut sim = pool(0.0);
        let waters = Waters::of(&sim.world, 0.0);
        assert_eq!(waters.at(0.0, 0.0).unwrap().height, 0.0);
        assert!(waters.at(31.0, 0.0).is_none());
        assert_eq!(waters.over(Vec3::new(0.0, -2.0, 0.0)).unwrap().0, 2.0);
        assert!(waters.over(Vec3::new(0.0, 0.1, 0.0)).is_none());
        assert!(waters.over(Vec3::new(0.0, -11.0, 0.0)).is_none());

        let e = drop_in(&mut sim, cube(0.5), 500.0, Transform::default());
        sim.world.get::<&mut Buoyancy>(e).unwrap().density = 0.0;
        assert_eq!(sim.step().unwrap_err().1.code, "PHYSICS_INVALID_BUOYANCY");
    }

    #[test]
    fn parts_fill_the_collider() {
        let log = Collider::new(ColliderShape::Cylinder {
            half_height: 1.5,
            radius: 0.2,
        });
        let parts = hull_parts(&log, &[]);
        assert_eq!(parts.len(), 2 * 6 * 2);
        let volume: f32 = parts
            .iter()
            .map(|p| 8.0 * p.half.x * p.half.y * p.half.z)
            .sum();
        let real = std::f32::consts::PI * 0.04 * 3.0;
        assert!((volume / real - 1.0).abs() < 0.02, "{volume} {real}");
        assert_eq!(hull_parts(&log, &[[0.0; 3], [1.0, 0.0, 0.0]]).len(), 2);
    }

    #[test]
    fn a_stream_carries_a_crate_down_over_its_ledge_and_into_the_pool() {
        let mut sim = pool(0.0);
        let path = [
            [0.0, 4.0, -24.0, 4.0],
            [0.0, 3.9, -16.0, 4.0],
            [0.0, 3.8, -8.0, 4.0],
            [0.0, 2.6, -7.0, 4.0],
            [0.0, 0.0, -6.0, 4.0],
        ];
        sim.world
            .spawn((Transform::default(), Stream::new("water", path.to_vec())));
        let from = Transform::from_position(Vec3::new(0.4, 4.1, -22.0));
        let e = drop_in(&mut sim, cube(0.2), 400.0, from);
        for _ in 0..240 {
            sim.step().unwrap();
        }
        // Four seconds on it rides the stream, at about its speed.
        let p = at(&sim, e).position;
        assert!(p.z > -19.5 && p.z < -14.0 && p.y > 3.7, "{p}");
        for _ in 0..900 {
            sim.step().unwrap();
        }
        // It went over, came up, and the jet took it on.
        let p = at(&sim, e).position;
        assert!(p.y.abs() < 0.3 && p.z > -4.5, "{p}");
        let waters = Waters::of(&sim.world, 0.0);
        let pool = waters.iter().next().unwrap();
        assert_eq!(pool.mouths.len(), 1);
        assert!(pool.flow(0.0, -3.0).y > 0.5);
        // Behind the fall and under it one is in the pool, not the fall.
        let under = waters.beneath(0.0, -7.5, -0.5).unwrap();
        assert_eq!(under.entity, pool.entity);
    }

    #[test]
    fn a_current_takes_what_floats_along_at_its_speed() {
        let mut sim = pool(0.0);
        for (_, volume) in sim.world.query_mut::<&mut FluidVolume>() {
            volume.current = [0.8, 0.0];
        }
        let e = drop_in(&mut sim, cube(0.25), 500.0, Transform::default());
        for _ in 0..600 {
            sim.step().unwrap();
        }
        let physics = sim.resources.get::<PhysicsState>().unwrap();
        let v = physics.velocity_at_point(e, at(&sim, e).position).unwrap();
        assert!((v.x - 0.8).abs() < 0.05 && v.z.abs() < 0.02, "{v}");
    }
}
