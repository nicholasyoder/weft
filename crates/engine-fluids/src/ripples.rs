//! The ripples things make in a `FluidVolume` (ADR-0112): a square grid of
//! heights over its waves, stepped once a tick by the wave equation and
//! pushed by what moves through the surface, and the drops what falls or
//! wades in throws up.

use crate::sounds::{WaterSound, WaterSounds};
use engine_core::scheduler::SystemError;
use engine_core::{
    entity_label, Camera, Disturber, DropletBurst, Fluids, StreamBodies, Transform, WaterRipples,
};
use engine_physics::{hull_parts, BodyType, Collider, ColliderShape, PhysicsState, RigidBody};
use engine_physics::{RunningWater, Water, Waters};
use glam::{IVec2, Vec2, Vec3};

/// How much of the water a thing takes the place of shows at the surface.
const PUSH: f32 = 0.05;
/// The farthest a ripple goes from the waves, metres.
const HIGHEST: f32 = 0.25;
/// Under this, metres and metres a second, water is still.
const STILL: f32 = 1e-5;
/// Cells along the edge over which ripples die, so none come back.
const SPONGE: u32 = 10;
/// How fast a dent left by what went in fills, 1/s.
const LEVELLING: f32 = 0.3;
/// How fast the shortest ripples smooth out, as a share of a cell a tick.
const SMOOTHING: f32 = 0.003;
/// Falling in faster than this splashes, m/s.
const ENTRY_SPEED: f32 = 1.0;
/// Metres waded from one splash to the next.
const STRIDE: f32 = 0.7;

/// Standing or running water, as what's in it meets it.
#[derive(Clone, Copy)]
enum In<'a> {
    Volume(&'a Water),
    Stream(&'a RunningWater),
}

impl In<'_> {
    fn entity(&self) -> hecs::Entity {
        match self {
            In::Volume(w) => w.entity,
            In::Stream(s) => s.entity,
        }
    }

    /// Its surface's height and its floor's at `(x, z)`, if it's there.
    fn surface(&self, x: f32, z: f32) -> Option<(f32, f32)> {
        match self {
            In::Volume(w) => w
                .surface
                .covers(x, z)
                .then(|| (w.surface.at(x, z).height, w.surface.bottom)),
            In::Stream(s) => s.course.at(x, z).map(|p| (p.height, p.bottom)),
        }
    }

    /// Its fluid, and whether it throws drops.
    fn fluid(&self) -> (&str, bool) {
        match self {
            In::Volume(w) => (&w.volume.fluid, w.volume.splashes),
            In::Stream(s) => (&s.stream.fluid, s.stream.splashes),
        }
    }
}

/// A sound something made meeting the water.
pub(crate) struct Heard {
    pub water: hecs::Entity,
    pub what: WaterSound,
    pub position: Vec3,
    /// How loud, 0 to 1.
    pub loud: f32,
    /// Metres across what made it, about.
    pub size: f32,
    /// A number of its own.
    pub seed: u64,
}

/// What [`step`] found out.
#[derive(Default)]
pub(crate) struct Met {
    pub splashes: Vec<Splash>,
    pub heard: Vec<Heard>,
}

/// A splash to throw, off what made it.
pub(crate) struct Splash {
    pub position: Vec3,
    pub burst: DropletBurst,
    pub from: hecs::Entity,
}

/// A body in the water on this tick.
struct InWater {
    disturber: Disturber,
    velocity: Vec3,
    /// Its own half height and how far across it is.
    half_height: f32,
    radius: f32,
    /// How deep its lowest point is.
    depth: f32,
    wades: bool,
    height: f32,
}

/// Steps every volume's ripples, and returns the splashes made in them and
/// in the streams, and what's to be heard of them.
pub(crate) fn step(
    world: &mut hecs::World,
    physics: Option<&PhysicsState>,
    waters: &Waters,
    fluids: &Fluids,
    tick: u64,
    dt: f32,
) -> Result<Met, SystemError> {
    let mut met = Met::default();
    let sounds = |world: &hecs::World, e| world.get::<&WaterSounds>(e).is_ok();
    for water in waters.iter() {
        let ripples = &water.volume.ripples;
        if ripples.strength <= 0.0 && !water.volume.splashes && !sounds(world, water.entity) {
            continue;
        }
        let cell = ripples.size / ripples.cells as f32;
        let origin = origin(world, water, cell)?;
        let before = world
            .get::<&WaterRipples>(water.entity)
            .ok()
            .map(|r| (*r).clone())
            .filter(|r| r.cells == ripples.cells && r.cell == cell);
        let bodies = match physics {
            Some(physics) => in_water(world, physics, waters, In::Volume(water)),
            None => Vec::new(),
        };
        let first = before.is_none();
        let before = before.unwrap_or_else(|| WaterRipples::still(origin, ripples.cells, cell));
        let mut bodies: Vec<InWater> = bodies;
        for body in bodies.iter_mut().filter(|b| b.wades) {
            legs(body, &before.disturbers);
        }
        if !first {
            let water = In::Volume(water);
            splash(
                &mut bodies,
                &before.disturbers,
                water,
                fluids,
                tick,
                dt,
                &mut met,
            );
        }
        let disturbers: Vec<Disturber> = bodies.into_iter().map(|b| b.disturber).collect();
        let after = flow(&before, origin, water, disturbers, first, dt);
        // Nothing moves and it isn't new: what's drawn of it can stay.
        world
            .insert_one(water.entity, after)
            .expect("the volume is in the world");
    }
    for stream in waters.streams() {
        if !stream.stream.splashes && !sounds(world, stream.entity) {
            continue;
        }
        let before = world
            .get::<&StreamBodies>(stream.entity)
            .ok()
            .map(|b| b.0.clone());
        let mut bodies = match physics {
            Some(physics) => in_water(world, physics, waters, In::Stream(stream)),
            None => Vec::new(),
        };
        let first = before.is_none();
        let before = before.unwrap_or_default();
        for body in bodies.iter_mut().filter(|b| b.wades) {
            legs(body, &before);
        }
        if !first {
            let water = In::Stream(stream);
            splash(&mut bodies, &before, water, fluids, tick, dt, &mut met);
        }
        let after: Vec<Disturber> = bodies.into_iter().map(|b| b.disturber).collect();
        world
            .insert_one(stream.entity, StreamBodies(after.into()))
            .expect("the stream is in the world");
    }
    Ok(met)
}

/// Where the square goes: round what it follows, and inside the volume as
/// far as it fits.
fn origin(world: &hecs::World, water: &Water, cell: f32) -> Result<[i32; 2], SystemError> {
    let ripples = &water.volume.ripples;
    let middle = match &ripples.follow {
        Some(name) => {
            let mut named = world
                .query::<(&engine_core::SceneName, &Transform)>()
                .iter()
                .filter(|(_, (n, _))| n.0 == *name)
                .map(|(_, (_, t))| t.position)
                .collect::<Vec<_>>();
            if named.len() != 1 {
                let label = entity_label(world, water.entity);
                return Err(SystemError::new(
                    "FLUID_UNKNOWN_FOLLOW",
                    format!(
                        "entity '{label}': ripples.follow names '{name}', and {} with a \
                         Transform have that name",
                        match named.len() {
                            0 => "no entity".to_string(),
                            n => format!("{n} entities"),
                        }
                    ),
                )
                .with_entity(label));
            }
            let p = named.remove(0);
            Vec2::new(p.x, p.z)
        }
        None => world
            .query::<(&Camera, &Transform)>()
            .iter()
            .min_by_key(|(e, _)| e.to_bits())
            .map(|(_, (camera, t))| {
                let look = camera.target - t.position;
                let look = Vec2::new(look.x, look.z).normalize_or_zero();
                Vec2::new(t.position.x, t.position.z) + look * (ripples.size * 0.3)
            })
            .filter(|p| p.is_finite())
            .unwrap_or(Vec2::new(water.surface.center.x, water.surface.center.z)),
    };
    let center = Vec2::new(water.surface.center.x, water.surface.center.z);
    let room = (water.surface.half - ripples.size * 0.5).max(Vec2::ZERO);
    let middle = middle.clamp(center - room, center + room);
    let first = (middle / cell).round().as_ivec2() - IVec2::splat(ripples.cells as i32 / 2);
    Ok(first.to_array())
}

/// Everything that can move and is at the surface of `water`, by entity.
fn in_water(
    world: &hecs::World,
    physics: &PhysicsState,
    waters: &Waters,
    water: In,
) -> Vec<InWater> {
    let mut found: Vec<(hecs::Entity, InWater)> = Vec::new();
    for (entity, (body, collider, transform)) in
        world.query::<(&RigidBody, &Collider, &Transform)>().iter()
    {
        if body.body_type == BodyType::Fixed || collider.sensor || !physics.has_body(entity) {
            continue;
        }
        let center = transform.position + transform.rotation * collider.offset;
        // Cheap first: most bodies are nowhere near it.
        let Some((_, floor)) = water.surface(center.x, center.z) else {
            continue;
        };
        let Some(here) = waters.beneath(center.x, center.z, center.y) else {
            continue;
        };
        if here.entity != water.entity() {
            continue;
        }
        let wades = body.body_type == BodyType::KinematicPositionBased;
        // Each part as an upright cylinder: where, how wide, and half its
        // height.
        let upright = |radius: f32, half: f32| vec![(center, radius, half)];
        let parts = match collider.shape {
            ColliderShape::Capsule {
                half_height,
                radius,
            } if wades => upright(radius, half_height + radius),
            _ => hull_parts(collider, &[])
                .into_iter()
                .map(|p| {
                    let side = (p.half.x * p.half.y * p.half.z).cbrt();
                    let at = transform.position + transform.rotation * p.center;
                    (at, side * 1.13, side)
                })
                .collect(),
        };
        let velocity = physics
            .velocity_at_point(entity, center)
            .unwrap_or(Vec3::ZERO);
        // What falls in drives a hollow down before it, far more than its
        // own size, and that closing is the ring.
        let driven = if wades {
            1.0
        } else {
            1.0 + 1.5 * (velocity.y.abs() - 0.3).max(0.0)
        };
        let (mut discs, mut lowest, mut highest) = (Vec::new(), f32::MAX, f32::MIN);
        let mut radius = 0.0_f32;
        for (at, r, half) in parts {
            (lowest, highest) = (lowest.min(at.y - half), highest.max(at.y + half));
            radius = radius.max(Vec2::new(at.x - center.x, at.z - center.z).length() + r);
            let surface = water.surface(at.x, at.z).map_or(here.height, |(h, _)| h);
            let under = (surface - (at.y - half)).clamp(0.0, 2.0 * half);
            // Deep down it hardly moves the surface.
            let over = (surface - (at.y + half)).max(0.0);
            let moves = under * driven * (-over / 0.35).exp();
            if moves > 1e-3 {
                discs.push([at.x, at.z, r, moves]);
            }
        }
        if discs.is_empty() || lowest < floor - 1.0 {
            continue;
        }
        found.push((
            entity,
            InWater {
                disturber: Disturber {
                    entity: entity.to_bits().get(),
                    center,
                    discs,
                    waded: 0.0,
                    since: 0,
                },
                velocity,
                half_height: (highest - lowest) * 0.5,
                radius,
                depth: here.height - lowest,
                wades,
                height: here.height,
            },
        ));
    }
    found.sort_by_key(|(e, _)| e.to_bits());
    found.into_iter().map(|(_, b)| b).collect()
}

/// A walking body parts the water with each leg, and comes down on one and
/// then the other, which is what sends rings out: a third disc, as deep as
/// it then is. Standing, they're still.
fn legs(body: &mut InWater, before: &[Disturber]) {
    let d = &mut body.disturber;
    let was = before.iter().find(|o| o.entity == d.entity);
    let center = Vec2::new(d.center.x, d.center.z);
    let moved = was.map_or(Vec2::ZERO, |w| center - Vec2::new(w.center.x, w.center.z));
    d.waded = was.map_or(0.0, |w| w.waded) + moved.length();
    let aside = match was.map(|w| &w.discs[..]) {
        Some([a, b, _]) if moved.length() < 1e-4 => Vec2::new(b[0] - a[0], b[1] - a[1]),
        _ => moved.perp(),
    };
    let aside = aside.normalize_or(Vec2::X) * (body.radius * 0.45);
    let Some(&[_, _, radius, depth]) = d.discs.first() else {
        return;
    };
    let leg = |side: f32| {
        let at = center + aside * side;
        [at.x, at.y, radius * 0.7, depth.min(0.9) * 0.5]
    };
    let step = (d.waded / STRIDE * std::f32::consts::TAU).sin();
    let pulse = [
        center.x,
        center.y,
        radius * 1.1,
        depth.min(0.5) * 5.0 * step,
    ];
    d.discs = vec![leg(-1.0), leg(1.0), pulse];
}

/// The drops what's in the water throws up.
fn splash(
    bodies: &mut [InWater],
    before: &[Disturber],
    water: In,
    fluids: &Fluids,
    tick: u64,
    dt: f32,
    met: &mut Met,
) {
    let (fluid, drops) = water.fluid();
    let thick = fluids.get(fluid).is_some_and(|f| f.viscosity > 0.5);
    let Met { splashes, heard } = met;
    for body in bodies {
        let d = &mut body.disturber;
        let entity = hecs::Entity::from_bits(d.entity).expect("it was one");
        let was = before.iter().find(|o| o.entity == d.entity);
        // Its own by when and what, so the sim's stream of numbers doesn't
        // change with who stands in the water.
        let seed = tick.wrapping_mul(0x9E37_79B9) ^ d.entity;
        let mut throw = |position: Vec3, direction: Vec3, speed: f32, spread, count: f32, drop| {
            if !drops || thick {
                return;
            }
            let burst = DropletBurst {
                count: (count as u32).clamp(4, 220),
                direction: direction.to_array(),
                speed,
                speed_jitter: 0.55,
                spread_degrees: spread,
                radius: body.radius * 0.8,
                size: [0.004, drop],
                lifetime: 2.5,
                seed: Some(seed),
                despawn: true,
                ..DropletBurst::new(fluid)
            };
            splashes.push(Splash {
                position,
                burst,
                from: entity,
            });
        };
        let at_surface = Vec3::new(d.center.x, body.height + 0.02, d.center.z);
        let sound = |what, loud: f32| Heard {
            water: water.entity(),
            what,
            position: at_surface,
            loud: loud.clamp(0.0, 1.0),
            size: body.radius * 2.0,
            seed,
        };
        let Some(was) = was else {
            let falling = -body.velocity.y;
            if falling > ENTRY_SPEED {
                let size = body.radius.min(1.5);
                let count = 50.0 * falling * size;
                let up = (0.9 + falling * 0.45).min(6.0);
                throw(at_surface, Vec3::Y, up, 42.0, count, 0.02 + 0.02 * size);
                let what = match body.radius > 0.2 {
                    true => WaterSound::Splash,
                    false => WaterSound::Plop,
                };
                heard.push(sound(what, falling * (0.1 + 0.3 * size)));
            }
            continue;
        };
        d.since = was.since.saturating_add(1);
        if !body.wades {
            continue;
        }
        let moved = d.center - was.center;
        let along = Vec2::new(moved.x, moved.z);
        // Not under it, nor only its soles.
        let wading = body.depth > 0.04 && body.depth < body.half_height * 2.0;
        if d.waded >= STRIDE {
            d.waded -= STRIDE;
            let speed = along.length() / dt;
            if wading && speed > 0.3 {
                heard.push(sound(WaterSound::Wade, 0.25 + 0.15 * speed));
                let ahead = along.normalize_or_zero();
                let ahead = Vec3::new(ahead.x, 0.0, ahead.y);
                // A shin kicks up more than a waist does.
                let shallow = 1.0 - 0.6 * (body.depth / 0.9).min(1.0);
                let reach = body.radius * 0.7;
                throw(
                    at_surface + ahead * reach,
                    ahead * 0.7 + Vec3::Y,
                    0.6 + 0.65 * speed,
                    38.0,
                    22.0 * speed * shallow,
                    0.014,
                );
            }
        }
    }
}

/// The ripples a tick on: `before` moved to `origin`, pushed by what moved,
/// and run on by the wave equation.
fn flow(
    before: &WaterRipples,
    origin: [i32; 2],
    water: &Water,
    disturbers: Vec<Disturber>,
    first: bool,
    dt: f32,
) -> WaterRipples {
    let (n, cell) = (before.cells as usize, before.cell);
    let still = before.heights.iter().all(|h| *h == 0.0) && before.speeds.iter().all(|v| *v == 0.0);
    let moved = disturbers.len() != before.disturbers.len()
        || disturbers
            .iter()
            .zip(before.disturbers.iter())
            .any(|(a, b)| a.entity != b.entity || a.discs != b.discs);
    if first || (still && !moved) {
        return WaterRipples {
            origin,
            disturbers: disturbers.into(),
            ..before.clone()
        };
    }

    let mut heights = shifted(&before.heights, n, before.origin, origin);
    let mut speeds = shifted(&before.speeds, n, before.origin, origin);
    let strength = water.volume.ripples.strength * PUSH;
    for d in before.disturbers.iter() {
        // One that left took its place with it, and the water comes back.
        for disc in &d.discs {
            stamp(&mut heights, n, origin, cell, disc, strength);
        }
    }
    for d in &disturbers {
        for disc in &d.discs {
            stamp(&mut heights, n, origin, cell, disc, -strength);
        }
    }

    let ripples = &water.volume.ripples;
    // A cell a tick is the fastest a grid can carry them.
    let c = (ripples.speed * dt / cell).min(0.6);
    let fade = (-ripples.damping * dt).exp();
    let level = (-LEVELLING * dt).exp();
    // Round ripples rather than square ones: nine cells, not five.
    let around = |a: &[f32], x: usize, y: usize| {
        let at = |dx: i32, dy: i32| {
            let clamp = |v: usize, d: i32| (v as i32 + d).clamp(0, n as i32 - 1) as usize;
            a[clamp(y, dy) * n + clamp(x, dx)]
        };
        let sides = at(-1, 0) + at(1, 0) + at(0, -1) + at(0, 1);
        let corners = at(-1, -1) + at(1, -1) + at(-1, 1) + at(1, 1);
        (sides * 4.0 + corners) / 6.0 - at(0, 0) * (20.0 / 6.0)
    };
    let pull = c * c / dt;
    let old_speeds = speeds.clone();
    for y in 0..n {
        for x in 0..n {
            let i = y * n + x;
            speeds[i] += pull * around(&heights, x, y) + SMOOTHING * around(&old_speeds, x, y);
        }
    }
    for y in 0..n {
        for x in 0..n {
            let i = y * n + x;
            let edge = x.min(y).min(n - 1 - x).min(n - 1 - y) as f32;
            let out = (1.0 - edge / SPONGE as f32).max(0.0);
            let keep = 1.0 - 0.25 * out * out;
            speeds[i] *= fade * keep;
            heights[i] = ((heights[i] + speeds[i] * dt) * level * keep).clamp(-HIGHEST, HIGHEST);
            if heights[i].abs() < STILL && speeds[i].abs() < STILL {
                (heights[i], speeds[i]) = (0.0, 0.0);
            }
        }
    }
    WaterRipples {
        origin,
        cells: before.cells,
        cell,
        heights: heights.into(),
        speeds: speeds.into(),
        disturbers: disturbers.into(),
    }
}

/// `values` of the square at `from` as those of the one at `to`, still
/// where they don't meet.
fn shifted(values: &[f32], n: usize, from: [i32; 2], to: [i32; 2]) -> Vec<f32> {
    if from == to {
        return values.to_vec();
    }
    let (dx, dy) = (
        i64::from(to[0]) - i64::from(from[0]),
        i64::from(to[1]) - i64::from(from[1]),
    );
    let inside = |v: i64| (0..n as i64).contains(&v);
    let mut out = vec![0.0; n * n];
    for y in 0..n {
        for x in 0..n {
            let (sx, sy) = (x as i64 + dx, y as i64 + dy);
            if inside(sx) && inside(sy) {
                out[y * n + x] = values[sy as usize * n + sx as usize];
            }
        }
    }
    out
}

/// Adds `disc`'s depth times `by`, smooth to its edge.
fn stamp(heights: &mut [f32], n: usize, origin: [i32; 2], cell: f32, disc: &[f32; 4], by: f32) {
    let [x, z, radius, depth] = *disc;
    // Never so narrow that it falls between cells.
    let reach = radius * 1.3 + cell;
    let (cx, cz) = (x / cell - origin[0] as f32, z / cell - origin[1] as f32);
    let r = reach / cell;
    let span = |c: f32| {
        let lo = (c - r).ceil().clamp(0.0, n as f32) as usize;
        let hi = (c + r).floor().clamp(-1.0, n as f32 - 1.0) as i64 + 1;
        lo..hi as usize
    };
    for y in span(cz) {
        for x in span(cx) {
            let d = Vec2::new(x as f32 - cx, y as f32 - cz).length_squared() / (r * r);
            let share = (1.0 - d).max(0.0);
            heights[y * n + x] += by * depth * share * share;
        }
    }
}
