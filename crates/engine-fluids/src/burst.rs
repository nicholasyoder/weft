//! One burst's drops: how they leave, where each lands and the mark it
//! leaves there.

use engine_core::{DropEnd, DropMark, Droplet, DropletBurst, FluidProfile, Thrown, Transform};
use engine_physics::{BodyType, PhysicsError, PhysicsState, RigidBody, Waters};
use glam::{Mat3, Quat, Vec3};

/// Seconds of an arc taken as straight: its chord is at most 1.4 mm off
/// under gravity.
const TRACE_STEP: f32 = 1.0 / 30.0;

/// Past this angle a mark is no longer drawn out further: its length over
/// its width.
const MAX_STRETCH: f32 = 4.0;

/// The world a burst's drops fly through.
pub(crate) struct Scene<'a> {
    pub world: &'a hecs::World,
    pub physics: &'a PhysicsState,
    /// The body they leave without hitting it.
    pub from: Option<hecs::Entity>,
    /// What they're gone in, falling into it: as it is when they're thrown.
    pub waters: &'a Waters,
}

/// SplitMix64: a burst's own stream of numbers, integer-only.
struct Random(u64);

impl Random {
    fn bits(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `[0, 1)`.
    fn unit(&mut self) -> f32 {
        (self.bits() >> 40) as f32 / (1u64 << 24) as f32
    }

    /// A direction within `half_angle` radians of `axis`, every one as
    /// likely.
    fn in_cone(&mut self, axis: Vec3, half_angle: f32) -> Vec3 {
        let cos = 1.0 - self.unit() * (1.0 - half_angle.cos());
        let sin = (1.0 - cos * cos).max(0.0).sqrt();
        let (s, c) = (self.unit() * std::f32::consts::TAU).sin_cos();
        let (x, y) = axis.any_orthonormal_pair();
        x * (sin * c) + y * (sin * s) + axis * cos
    }
}

/// Every drop of `burst` thrown from `transform`, followed to its end in
/// `scene` as it is now. Ticks are `dt` seconds.
pub(crate) fn trace(
    burst: &DropletBurst,
    transform: &Transform,
    fluid: &FluidProfile,
    seed: u64,
    dt: f32,
    scene: &Scene,
) -> Result<Vec<Droplet>, PhysicsError> {
    let mut random = Random(seed);
    let axis = (transform.rotation * Vec3::from_array(burst.direction)).normalize();
    let spread = burst.spread_degrees.to_radians();
    (0..burst.count)
        .map(|_| {
            let way = random.in_cone(axis, spread);
            let speed = burst.speed * (1.0 + burst.speed_jitter * (2.0 * random.unit() - 1.0));
            let offset =
                random.in_cone(Vec3::Y, std::f32::consts::PI) * (burst.radius * random.unit());
            // Small drops outnumber large ones.
            let [small, large] = burst.size;
            let share = random.unit();
            let size = small + (large - small) * share * share * share;
            let mark_seed = random.bits() as u32;
            let mut drop = Droplet {
                origin: transform.position + offset,
                velocity: way * speed,
                size,
                end: DropEnd::Gone,
                end_tick: 0,
            };
            let (end, seconds) = fly(&drop, burst, fluid, mark_seed, scene)?;
            drop.end = end;
            // In the air on its first tick, whatever it starts against.
            drop.end_tick = ((seconds / dt).ceil() as u32).max(1);
            Ok(drop)
        })
        .collect()
}

/// Where `drop`'s flight ends, and after how many seconds.
fn fly(
    drop: &Droplet,
    burst: &DropletBurst,
    fluid: &FluidProfile,
    seed: u32,
    scene: &Scene,
) -> Result<(DropEnd, f32), PhysicsError> {
    let mut t = 0.0;
    let mut here = drop.origin;
    while t < burst.lifetime {
        let next = (t + TRACE_STEP).min(burst.lifetime);
        let there = drop.position(next, fluid.drag);
        let way = there - here;
        let length = way.length();
        if length > 1e-6 {
            let hit = scene
                .physics
                .cast_ray(here, way / length, length, scene.from)?;
            if let Some(hit) = hit {
                let at = t + (next - t) * (hit.distance / length).clamp(0.0, 1.0);
                let stays = scene
                    .world
                    .get::<&RigidBody>(hit.entity)
                    .is_ok_and(|b| b.body_type == BodyType::Fixed);
                // A drop that starts inside something has no surface to
                // land on.
                let normal = hit.normal.try_normalize().filter(|_| stays);
                let end = normal.map_or(DropEnd::Gone, |normal| {
                    let velocity = drop.velocity_at(at, fluid.drag);
                    DropEnd::Mark(mark(
                        drop.size, velocity, hit.point, normal, burst, fluid, seed,
                    ))
                });
                return Ok((end, at));
            }
        }
        if way.y < 0.0 && scene.waters.over(there).is_some() {
            return Ok((DropEnd::Gone, next));
        }
        (t, here) = (next, there);
    }
    Ok((DropEnd::Gone, burst.lifetime))
}

/// The mark a drop `size` metres across leaves where it lands at
/// `velocity`. Its spread is Scheller and Bousfield's fit for drops on a
/// dry surface: `0.61 (Re² Oh)^0.166` widths, so a fast, thin or heavy
/// fluid spreads further. Landing at a slant draws it out along its way.
fn mark(
    size: f32,
    velocity: Vec3,
    position: Vec3,
    normal: Vec3,
    burst: &DropletBurst,
    fluid: &FluidProfile,
    seed: u32,
) -> DropMark {
    let speed = velocity.length();
    let reynolds = fluid.density * speed * size / fluid.viscosity;
    let ohnesorge = fluid.viscosity / (fluid.density * fluid.surface_tension * size).sqrt();
    let spread = (0.61 * (reynolds * reynolds * ohnesorge).powf(0.166)).clamp(1.2, 6.0);
    let width = size * spread * fluid.decal_scale * burst.decal_scale;
    let facing = (-velocity.dot(normal) / speed.max(1e-6)).clamp(1.0 / MAX_STRETCH, 1.0);
    // Mundo's splashing number: past about 57 a drop breaks up at its rim.
    let splash = ohnesorge * reynolds.powf(1.25);
    let (along, _) = normal.any_orthonormal_pair();
    let along = (velocity - normal * velocity.dot(normal))
        .try_normalize()
        .unwrap_or(along);
    DropMark {
        position,
        rotation: Quat::from_mat3(&Mat3::from_cols(along, normal, along.cross(normal))).normalize(),
        size: [width / facing, width],
        depth: (width * 0.5).max(0.03),
        irregularity: (0.1 + 0.4 * (splash / 150.0)).min(0.75),
        // The drop's own volume over the mark, deepest in the middle.
        film: 4.0 / 3.0 * size / (spread * spread),
        seed,
    }
}

/// How many of a burst's drops or marks there are to see.
pub(crate) fn shown(thrown: &Thrown, fluid: &FluidProfile, dry_rate: f32) -> usize {
    let dt = match thrown.ticks {
        0 => 0.0,
        n => thrown.age / n as f32,
    };
    thrown
        .drops
        .iter()
        .filter(|drop| match drop.end {
            _ if thrown.ticks < drop.end_tick => true,
            DropEnd::Gone => false,
            DropEnd::Mark(_) => {
                let age = (thrown.ticks - drop.end_tick) as f32 * dt;
                !fluid.gone(fluid.dryness(age, dry_rate))
            }
        })
        .count()
}
