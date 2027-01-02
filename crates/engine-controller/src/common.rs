//! What the first- and third-person controllers share: the player's
//! controls read from the tick's `Input`, a velocity steered toward what
//! they ask for, and a look at the ground under a body before it moves.

use engine_core::{Input, KeyCode, Transform};
use engine_physics::{CastShape, Collider, ColliderShape, PhysicsState, QueryFilter, Waters};
use glam::{Vec2, Vec3};

/// What the player is asking for this tick, read from the live loop's
/// `Input` (keys, mouse motion and scroll). All zero in batch commands.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(crate) struct Controls {
    /// Raw mouse counts, +X right, +Y down.
    pub mouse: Vec2,
    /// Arrow keys: +X turns left, +Y looks up, each −1..1.
    pub turn: Vec2,
    /// WASD in the view's frame: +X right, −Y forward. Unit length or zero.
    pub walk: Vec2,
    /// Shift.
    pub run: bool,
    pub jump: bool,
    /// Lines of scroll, positive away from the player (ADR-0089).
    pub scroll: f32,
}

impl Controls {
    pub fn read(input: Option<&Input>) -> Self {
        let Some(input) = input else {
            return Self::default();
        };
        let motion = input.mouse_delta();
        let axis = |neg: KeyCode, pos: KeyCode| {
            f32::from(u8::from(input.is_held(pos))) - f32::from(u8::from(input.is_held(neg)))
        };
        Self {
            mouse: Vec2::new(motion.dx, motion.dy),
            turn: Vec2::new(
                axis(KeyCode::Right, KeyCode::Left),
                axis(KeyCode::Down, KeyCode::Up),
            ),
            walk: Vec2::new(axis(KeyCode::A, KeyCode::D), axis(KeyCode::W, KeyCode::S))
                .normalize_or_zero(),
            run: input.is_held(KeyCode::LeftShift) || input.is_held(KeyCode::RightShift),
            jump: input.is_held(KeyCode::Space),
            scroll: input.scroll(),
        }
    }
}

/// How fast a body changes its horizontal velocity, m/s².
#[derive(Debug, Clone, Copy)]
pub(crate) struct Rates {
    pub acceleration: f32,
    pub deceleration: f32,
    pub air: f32,
}

/// `velocity` moved toward `target` by at most one tick's worth of the
/// rate that applies: in the air, a nudge; on the ground, braking when
/// stopping or reversing, else accelerating.
pub(crate) fn steer(velocity: Vec2, target: Vec2, grounded: bool, rates: Rates, dt: f32) -> Vec2 {
    let rate = if !grounded {
        rates.air
    } else if target == Vec2::ZERO || target.dot(velocity) < 0.0 {
        rates.deceleration
    } else {
        rates.acceleration
    };
    let change = target - velocity;
    let max_change = rate * dt;
    if change.length() <= max_change {
        target
    } else {
        velocity + change.normalize() * max_change
    }
}

/// How far below a body, past the skin rapier keeps, the ground still
/// counts as under it before its first move: rapier's own reach for
/// "grounded" (0.05 m), plus its skin (1% of a 1.8 m capsule's height).
const GROUND_REACH: f32 = 0.07;

/// The body's collider as a shape to sweep, where it is: its centre
/// (the `Transform` with the collider's offset) and rotation. `None` for
/// a shape a sweep can't take (a box or a cylinder), which the callers
/// treat as "can't tell".
pub(crate) fn body_shape(
    world: &hecs::World,
    body: hecs::Entity,
) -> Option<(CastShape, Vec3, glam::Quat)> {
    let collider = world.get::<&Collider>(body).ok()?;
    let transform = *world.get::<&Transform>(body).ok()?;
    let shape = match collider.shape {
        ColliderShape::Sphere { radius } => CastShape::Sphere { radius },
        ColliderShape::Capsule {
            half_height,
            radius,
        } => CastShape::Capsule {
            half_height,
            radius,
        },
        _ => return None,
    };
    let centre = transform.position + transform.rotation * collider.offset;
    Some((shape, centre, transform.rotation))
}

/// What `body`'s own sweeps see: what would stop it in `move_character`,
/// so nothing its collision groups pass through, and not itself.
pub(crate) fn body_filter<'a>(world: &hecs::World, body: &'a hecs::Entity) -> QueryFilter<'a> {
    let filter = QueryFilter::new().exclude(std::slice::from_ref(body));
    match world.get::<&Collider>(*body) {
        Ok(own) => filter.mask(own.filter).membership(own.membership),
        Err(_) => filter,
    }
}

/// Whether something walkable (no steeper than 45°, rapier's default
/// climb) is within [`GROUND_REACH`] under `body`'s collider: a body
/// placed a centimetre or two over the ground stands on it from its first
/// tick (hiker P19), rather than spending it in the air at air
/// acceleration. Asked only of a body that isn't grounded and isn't
/// rising.
pub(crate) fn ground_under(
    world: &hecs::World,
    physics: &PhysicsState,
    body: hecs::Entity,
) -> Result<bool, engine_physics::PhysicsError> {
    let Some((shape, centre, rotation)) = body_shape(world, body) else {
        return Ok(false);
    };
    let hit = physics.cast_shape_filtered(
        shape,
        centre,
        rotation,
        Vec3::NEG_Y,
        GROUND_REACH,
        &body_filter(world, &body),
    )?;
    Ok(hit.is_some_and(|h| h.normal.y >= std::f32::consts::FRAC_PI_4.cos()))
}

/// What the water a body stands in does to how it moves (ADR-0112).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Wading {
    /// What its speed over the ground is multiplied by.
    pub speed: f32,
    /// The fastest it falls, m/s: a body up to its neck sinks, and doesn't
    /// drop.
    pub fall: f32,
    /// How far the current carries it, m/s over the ground: a stream up
    /// to the knees only tugs, and one to the waist takes the feet.
    pub carried: Vec2,
}

/// How deep a body stands before water slows it all it can, as a share of
/// its height: about the chest.
const CHEST: f32 = 0.75;

pub(crate) fn wading(world: &hecs::World, waters: &Waters, body: hecs::Entity) -> Wading {
    let dry = Wading {
        speed: 1.0,
        fall: f32::INFINITY,
        carried: Vec2::ZERO,
    };
    if waters.is_empty() {
        return dry;
    }
    let Some((shape, centre, _)) = body_shape(world, body) else {
        return dry;
    };
    let half = match shape {
        CastShape::Sphere { radius } => radius,
        CastShape::Capsule {
            half_height,
            radius,
        } => half_height + radius,
    };
    let Some(water) = waters.beneath(centre.x, centre.z, centre.y + half) else {
        return dry;
    };
    let depth = water.height - (centre.y - half);
    if depth <= 0.0 {
        return dry;
    }
    let t = (depth / (2.0 * half * CHEST)).min(1.0);
    let smooth = t * t * (3.0 - 2.0 * t);
    Wading {
        speed: 1.0 - water.wading * smooth,
        fall: if t < 1.0 { f32::INFINITY } else { 1.5 },
        carried: Vec2::new(water.flow.x, water.flow.z) * (smooth * 0.6),
    }
}
