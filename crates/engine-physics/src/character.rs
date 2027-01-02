//! Kinematic character controller mechanism: `PhysicsState::move_character`
//! wraps rapier's `control::KinematicCharacterController`, which is what
//! resolves a character's desired movement against the world — sliding
//! along walls, stepping, ground snapping — via its own internal
//! shape-casting. Not re-exported through `rapier3d::prelude`, hence its
//! own `use` below.

use std::f32::consts::{FRAC_PI_2, FRAC_PI_4};

use rapier3d::control::{
    CharacterCollision, CharacterLength, EffectiveCharacterMovement, KinematicCharacterController,
};
use rapier3d::parry::bounding_volume::BoundingVolume;
use rapier3d::parry::query::ShapeCastOptions;
use rapier3d::prelude as rp;
use serde::{Deserialize, Serialize};

use crate::error::PhysicsError;
use crate::system::PhysicsState;

/// One narrow, engine-native character-move result — never leaks rapier's
/// own `EffectiveCharacterMovement`, same posture as `queries::RaycastHit`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CharacterMoveResult {
    pub translation: glam::Vec3,
    pub grounded: bool,
    /// The collider entity the character is standing on, if grounded.
    pub ground: Option<hecs::Entity>,
}

/// Physics tuning for a kinematic character body (`PhysicsState::move_character`,
/// ADR-0036, ADR-0094): step height and slope limits, stored as a component on
/// the body entity alongside `RigidBody` and `Collider`.
///
/// Optional on a character body: a body without `CharacterSettings` moves with
/// `CharacterSettings::default()` (no step-up, 45° slope limits). Any system
/// or script can edit it live and `physics_sync` / `physics_step` picks up the
/// new values before the next `move_character` (ADR-0080).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "CharacterSettingsFields")]
pub struct CharacterSettings {
    /// Tallest ledge, in metres, the character steps up onto on its own,
    /// measured from the bottom of its shape. `0.0` (the default) disables
    /// step-up: a capsule still rides up over bumps low enough for its
    /// rounded bottom to treat as a climbable slope.
    pub step_height: f32,
    /// Narrowest tread, in metres, it steps up onto: a step whose next
    /// riser (or wall) is nearer to its edge than this stops the character
    /// as a wall does (ADR-0131). `0.2` by default, narrower than any stair
    /// people build (0.25-0.35). A lone kerb or root has no next riser, so
    /// it's climbed however narrow it is.
    #[serde(skip_serializing_if = "is_default_step_width")]
    pub min_step_width: f32,
    /// Steepest slope the character can walk up, in radians from horizontal,
    /// in `[0, π/2)`. Default `π/4` (45°).
    pub max_slope_climb: f32,
    /// Slopes steeper than this slide the character down, in radians from
    /// horizontal, in `[0, π/2)`. Default `π/4` (45°).
    pub min_slope_slide: f32,
    /// How hard it pushes a dynamic body it walks into, in newtons, as
    /// `PhysicsState::apply_force` has them (a collider weighs 1 kg a cubic
    /// metre): at most that, and no more than gets the body to the speed
    /// it's walked at. `0.0` (the default) stops at one as at a wall.
    #[serde(skip_serializing_if = "is_zero")]
    pub push: f32,
}

fn is_zero(value: &f32) -> bool {
    *value == 0.0
}

const DEFAULT_MIN_STEP_WIDTH: f32 = 0.2;

fn default_step_width() -> f32 {
    DEFAULT_MIN_STEP_WIDTH
}

fn is_default_step_width(value: &f32) -> bool {
    *value == DEFAULT_MIN_STEP_WIDTH
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CharacterSettingsFields {
    #[serde(default)]
    step_height: f32,
    #[serde(default = "default_step_width")]
    min_step_width: f32,
    #[serde(default = "default_slope_angle")]
    max_slope_climb: f32,
    #[serde(default = "default_slope_angle")]
    min_slope_slide: f32,
    #[serde(default)]
    push: f32,
}

fn default_slope_angle() -> f32 {
    FRAC_PI_4
}

impl TryFrom<CharacterSettingsFields> for CharacterSettings {
    type Error = String;

    fn try_from(f: CharacterSettingsFields) -> Result<Self, String> {
        let settings = Self {
            step_height: f.step_height,
            min_step_width: f.min_step_width,
            max_slope_climb: f.max_slope_climb,
            min_slope_slide: f.min_slope_slide,
            push: f.push,
        };
        settings.validate()?;
        Ok(settings)
    }
}

impl Default for CharacterSettings {
    fn default() -> Self {
        let rapier = KinematicCharacterController::default();
        Self {
            step_height: 0.0,
            min_step_width: DEFAULT_MIN_STEP_WIDTH,
            max_slope_climb: rapier.max_slope_climb_angle,
            min_slope_slide: rapier.min_slope_slide_angle,
            push: 0.0,
        }
    }
}

impl CharacterSettings {
    /// Checks that `step_height`, `min_step_width` and `push` are finite and non-negative, and both slope
    /// angles are finite and in `[0, π/2)`.
    pub fn validate(&self) -> Result<(), String> {
        if !(self.step_height.is_finite() && self.step_height >= 0.0) {
            return Err(format!(
                "CharacterSettings step_height must be a finite, non-negative number of meters (got {})",
                self.step_height
            ));
        }
        if !(self.min_step_width.is_finite() && self.min_step_width >= 0.0) {
            return Err(format!(
                "CharacterSettings min_step_width must be a finite, non-negative number of meters (got {})",
                self.min_step_width
            ));
        }
        if !(self.push.is_finite() && self.push >= 0.0) {
            return Err(format!(
                "CharacterSettings push must be a finite, non-negative number of newtons (got {})",
                self.push
            ));
        }
        for (name, value) in [
            ("max_slope_climb", self.max_slope_climb),
            ("min_slope_slide", self.min_slope_slide),
        ] {
            if !(value.is_finite() && (0.0..FRAC_PI_2).contains(&value)) {
                return Err(format!(
                    "CharacterSettings {name} must be a finite angle in [0, pi/2) radians (got {value})"
                ));
            }
        }
        Ok(())
    }

    /// Builds rapier's controller with `autostep: None`: step-up is handled by
    /// [`try_step_up`] instead of rapier's `handle_stairs`, which lifts and
    /// pushes a capsule into a box when sliding past its corner (campsite P24).
    fn controller(&self) -> KinematicCharacterController {
        KinematicCharacterController {
            autostep: None,
            max_slope_climb_angle: self.max_slope_climb,
            min_slope_slide_angle: self.min_slope_slide,
            ..KinematicCharacterController::default()
        }
    }
}

/// The skin distance rapier's character controller maintains around `shape`.
fn controller_skin(controller: &KinematicCharacterController, shape: &dyn rp::Shape) -> f32 {
    let height = shape
        .compute_local_aabb()
        .extents()
        .dot(controller.up.abs());
    match controller.offset {
        CharacterLength::Relative(x) => x * height,
        CharacterLength::Absolute(x) => x,
    }
}

/// Half the shape's horizontal footprint across the plane perpendicular to
/// `up` (e.g. a capsule's radius): how far ahead a step probe looks to verify
/// a walkable landing surface when a rounded bottom touches a ledge edge.
fn shape_horizontal_radius(shape: &dyn rp::Shape, up: glam::Vec3) -> f32 {
    let extents = shape.compute_local_aabb().extents();
    let up_extent = extents.dot(up.abs());
    let horiz = extents - up.abs() * up_extent;
    0.5 * horiz.x.max(horiz.z).max(horiz.y)
}

/// Corner-safe step-up pass (campsite P24, ADR-0094).
///
/// Runs only when `settings.step_height` is enabled, the character asks for a
/// horizontal move (not rising in a jump), and `plain` (rapier's controller
/// with `autostep: None`) was obstructed horizontally. Every motion is a real
/// swept query (Lift -> Slide -> Settle -> Walkable-landing check), so it
/// never teleports into geometry and never lifts at tall walls or box corners.
#[allow(clippy::too_many_arguments)]
fn try_step_up(
    dt: f32,
    controller: &KinematicCharacterController,
    settings: &CharacterSettings,
    queries: &rp::QueryPipeline,
    shape: &dyn rp::Shape,
    shape_pos: &rp::Pose,
    desired_translation: glam::Vec3,
    plain: &EffectiveCharacterMovement,
) -> Option<(EffectiveCharacterMovement, rp::ColliderHandle)> {
    let max_step = settings.step_height;
    if max_step <= 0.0 {
        return None;
    }
    let up = controller.up;
    let desired_vert = desired_translation.dot(up);
    if desired_vert > 1e-4 {
        return None;
    }
    let desired_horiz = desired_translation - up * desired_vert;
    let horiz_dist = desired_horiz.length();
    if horiz_dist <= 1e-4 {
        return None;
    }
    let horiz_dir = desired_horiz / horiz_dist;

    let plain_horiz = plain.translation - up * plain.translation.dot(up);
    let plain_progress = plain_horiz.dot(horiz_dir);
    if plain_progress >= horiz_dist - 1e-4 {
        return None;
    }

    let skin = controller_skin(controller, shape);
    // Must be grounded, or within one step height of a support (e.g. midway
    // through smoothly arcing onto a ledge's front edge).
    let near_support = plain.grounded
        || queries
            .cast_shape(
                shape_pos,
                -up,
                shape,
                ShapeCastOptions {
                    target_distance: skin,
                    stop_at_penetration: false,
                    max_time_of_impact: max_step + GROUND_PREDICTION,
                    compute_impact_geometry_on_penetration: true,
                },
            )
            .is_some();
    if !near_support {
        return None;
    }

    // 1. Lift straight up by at most `max_step`.
    let lift = queries
        .cast_shape(
            shape_pos,
            up,
            shape,
            ShapeCastOptions {
                target_distance: skin,
                stop_at_penetration: false,
                max_time_of_impact: max_step,
                compute_impact_geometry_on_penetration: true,
            },
        )
        .map_or(max_step, |(_, hit)| hit.time_of_impact);
    if lift <= 1e-4 {
        return None;
    }
    let raised_pos = rp::Pose::from_parts(shape_pos.translation + up * lift, shape_pos.rotation);

    // 2. Slide horizontally from the lifted pose without snapping down or
    //    climbing extra slopes: any real step (`height <= max_step`) is
    //    already below the lifted shape, so climbing further here would let a
    //    rounded capsule bottom mount an obstacle taller than `step_height`.
    let mut slide_controller = *controller;
    slide_controller.snap_to_ground = None;
    slide_controller.max_slope_climb_angle = 0.0;
    let across =
        slide_controller.move_shape(dt, queries, shape, &raised_pos, desired_horiz, |_| {});
    let step_horiz = across.translation - up * across.translation.dot(up);
    let step_progress = step_horiz.dot(horiz_dir);
    // Tall walls and tall box corners block identically at `raised_pos`, so
    // the lifted move makes no more progress than `plain` and stops here.
    if step_progress <= plain_progress + 1e-4 {
        return None;
    }

    // 3. Settle straight down onto the surface beneath the shifted pose.
    let top_pos = rp::Pose::from_parts(
        raised_pos.translation + across.translation,
        shape_pos.rotation,
    );
    let drop_budget =
        lift + across.translation.dot(up).max(0.0) + (-desired_vert).max(0.0) + GROUND_PREDICTION;
    let (land_collider, land_hit) = queries.cast_shape(
        &top_pos,
        -up,
        shape,
        ShapeCastOptions {
            target_distance: skin,
            stop_at_penetration: false,
            max_time_of_impact: drop_budget,
            compute_impact_geometry_on_penetration: true,
        },
    )?;

    let total_translation = up * (lift - land_hit.time_of_impact) + across.translation;
    let net_rise = total_translation.dot(up);
    let half_up = 0.5 * shape.compute_local_aabb().extents().dot(up.abs());
    let start_bottom = shape_pos.translation.dot(up) - half_up - skin;
    let contact_height = land_hit.witness1.dot(up) - start_bottom;
    // Never step higher than `step_height`, measured both by body rise and by
    // the actual world contact height on the obstacle (so a rounded capsule
    // bottom touching the upper corner of a 28.9 cm stone under a 25 cm step
    // is rejected even when the capsule centre has only risen partway).
    if net_rise > max_step + 1e-3 || contact_height > max_step + 1e-3 {
        return None;
    }
    let landed_pos = rp::Pose::from_parts(
        shape_pos.translation + total_translation,
        shape_pos.rotation,
    );
    if queries.intersect_shape(landed_pos, shape).next().is_some() {
        return None;
    }

    // 4. Verify there's a tread to stand on past the edge it met. Only when
    //    it rises, or rests on a steep ledge edge.
    let land_angle = land_hit.normal1.angle_between(up);
    if (net_rise > 1e-3 || land_angle > settings.max_slope_climb)
        && !has_a_tread(
            settings,
            queries,
            shape,
            &raised_pos,
            lift,
            horiz_dir,
            up,
            skin,
            (land_hit.witness1, land_hit.normal1),
        )
    {
        return None;
    }

    Some((
        EffectiveCharacterMovement {
            translation: total_translation,
            grounded: true,
            is_sliding_down_slope: false,
        },
        land_collider,
    ))
}

/// How far past a step's edge its tread is looked for.
const PAST_THE_EDGE: f32 = 0.02;

/// The ball a tread is felt for with. A ray would slip between two triangles
/// of a mesh.
const FEELER: f32 = 0.01;

/// How far over a tread something has to stand to be its next riser. What's
/// lower is a bump in it.
const RISER: f32 = 0.05;

/// Whether the step whose edge a character met can be stood on (ADR-0131).
/// `raised` is its pose lifted by `lift`, `dir` its way, and `edge` where it
/// met it, with the normal there.
///
/// - Lifted, it fits with its middle past the edge. Something too tall to
///   step onto, or a wall right behind the edge, is in its way there.
/// - Straight under its middle there's ground no steeper than it can climb
///   and no higher than `step_height`.
/// - The next riser is at least `min_step_width` from the edge.
///
/// The ground is felt for with a small ball, not the shape itself: a
/// capsule put down on a 0.33 m tread rests on the edge of the next one,
/// which says nothing of this one.
#[allow(clippy::too_many_arguments)]
fn has_a_tread(
    settings: &CharacterSettings,
    queries: &rp::QueryPipeline,
    shape: &dyn rp::Shape,
    raised: &rp::Pose,
    lift: f32,
    dir: glam::Vec3,
    up: glam::Vec3,
    skin: f32,
    (edge, normal): (glam::Vec3, glam::Vec3),
) -> bool {
    // Square to the edge, however it's walked at: the way the tread runs.
    let onto = -(normal - up * normal.dot(up));
    let dir = if onto.length() > 1e-3 && onto.dot(dir) > 0.0 {
        onto.normalize()
    } else {
        dir
    };
    let cast = |from: &rp::Pose, way, shape: &dyn rp::Shape, skin, far| {
        queries
            .cast_shape(
                from,
                way,
                shape,
                ShapeCastOptions {
                    target_distance: skin,
                    stop_at_penetration: false,
                    max_time_of_impact: far,
                    compute_impact_geometry_on_penetration: true,
                },
            )
            .map(|(_, hit)| hit)
    };
    let half_up = 0.5 * shape.compute_local_aabb().extents().dot(up.abs());
    let to_edge = (edge - raised.translation)
        .dot(dir)
        .clamp(0.0, shape_horizontal_radius(shape, up) + skin);
    let reach = to_edge + PAST_THE_EDGE;
    let blocked = |from: &rp::Pose| cast(from, dir, shape, skin, reach).is_some();
    if blocked(raised) {
        // By the next riser of a stair, perhaps, whose edge is over its
        // lowest point already: it fits once it has stepped onto this one
        // and lifted again.
        let climbed = (edge - raised.translation).dot(up) + half_up + skin + lift;
        let again = rp::Pose::from_parts(raised.translation + up * climbed, raised.rotation);
        if climbed <= 1e-3 || cast(raised, up, shape, 0.0, climbed).is_some() || blocked(&again) {
            return false;
        }
    }

    let feeler = rp::Ball::new(FEELER);
    // Where the character's lowest point would be, lifted and past the edge.
    let over = raised.translation + dir * reach - up * (half_up - FEELER);
    let down = lift + skin + GROUND_PREDICTION;
    let Some(tread) = cast(&rp::Pose::from_translation(over), -up, &feeler, 0.0, down) else {
        return false;
    };
    let rise = lift + skin - tread.time_of_impact;
    if tread.normal1.angle_between(up) > settings.max_slope_climb
        || rise > settings.step_height + 1e-3
    {
        return false;
    }

    let along = over - up * (tread.time_of_impact - RISER);
    let next = cast(
        &rp::Pose::from_translation(along),
        dir,
        &feeler,
        0.0,
        settings.min_step_width - PAST_THE_EDGE - FEELER - 1e-3,
    );
    next.is_none_or(|riser| riser.normal1.angle_between(up) <= settings.max_slope_climb)
}

/// What's left of a move along flat ground that rapier's controller dropped
/// when it touched that ground (ADR-0121).
///
/// Pulled down onto a floor as it walks, a character slides along it for
/// the rest of the move. Rapier takes the slide for slipping downhill when
/// its vertical part is below zero by any amount, and then drops all of it
/// but what goes across the slope, of which a level floor has none. A
/// triangle's normal is often a rounding short of a unit's length, which is
/// enough: on a mesh, or a terrain, a walk stopped for a tick here and
/// there. A box's normal is exact.
fn dropped_on_the_flat(
    controller: &KinematicCharacterController,
    last: &CharacterCollision,
    moved: &EffectiveCharacterMovement,
) -> Option<glam::Vec3> {
    let up = controller.up;
    let level = |v: glam::Vec3| v - up * v.dot(up);
    let rest = level(last.translation_remaining);
    let after = level(moved.translation - last.translation_applied);
    let flat = last.hit.normal1.angle_between(up) < 1e-3;
    (flat && rest.length() > 1e-4 && after.length() < 1e-5).then_some(rest)
}

/// Undoes a snap to the ground that went through the ground (ADR-0131).
///
/// Rapier snaps a walking character down with a cast that stops a skin's
/// width short of what it meets. From within that width, as on the lip of a
/// stair it has just arced onto, the cast finds nothing there and carries on
/// to the step below, leaving the character inside the one it stood on.
fn keep_on_what_it_stands_on(
    controller: &KinematicCharacterController,
    queries: &rp::QueryPipeline,
    shape: &dyn rp::Shape,
    shape_pos: &rp::Pose,
    desired: glam::Vec3,
    moved: &mut EffectiveCharacterMovement,
) {
    let up = controller.up;
    let skin = controller_skin(controller, shape);
    let (asked, went) = (desired.dot(up).min(0.0), moved.translation.dot(up));
    let snapped = asked - went;
    if !moved.grounded || snapped <= skin {
        return;
    }
    let before = moved.translation + up * snapped;
    let hit = queries.cast_shape(
        &rp::Pose::from_parts(shape_pos.translation + before, shape_pos.rotation),
        -up,
        shape,
        ShapeCastOptions {
            target_distance: 0.0,
            stop_at_penetration: false,
            max_time_of_impact: snapped,
            compute_impact_geometry_on_penetration: true,
        },
    );
    if let Some((_, hit)) = hit.filter(|(_, hit)| hit.time_of_impact < snapped - REST_TOLERANCE) {
        // Onto it, a skin's width over, and no higher than it was.
        let height = (asked - (hit.time_of_impact - skin)).clamp(asked.min(went), 0.0);
        moved.translation = before + up * (height - asked);
    }
}

/// How far past rapier's skin a character still counts as resting on the
/// ground, measured along the ground's normal: well past the 0.1 mm its
/// moves leave between the two (`normal_nudge_factor`), well short of
/// anything visible.
const REST_TOLERANCE: f32 = 1.0e-3;

/// How far past its skin rapier's controller looks for the ground (and
/// for kinematic bodies to carry it), a constant in rapier 0.35.
const GROUND_PREDICTION: f32 = 0.05;

/// Whether `desired` only pulls the shape at `position` straight down
/// (gravity, with nothing pushing it sideways) while it already rests on
/// ground it can stand on: within [`REST_TOLERANCE`] of rapier's skin,
/// and no steeper than `controller.min_slope_slide_angle`, so it would
/// stay rather than slide down.
///
/// Such a pull must move nothing. Rapier's controller casts every
/// non-zero move, and when the cast hits it adds `normal_nudge_factor`
/// (0.1 mm) along the hit's normal so the next cast doesn't start
/// touching. A pull into the ground so leaves the shape 0.1 mm up (and on
/// a slope 0.1 mm × sin(slope) downhill); its snap to the ground only
/// runs on a move that doesn't end higher, so the next tick's pull brings
/// it back down. A character pulled by gravity every tick bobbed ±0.1 mm
/// forever and crept down any slope at a few mm/s.
fn rests_on_ground(
    controller: &KinematicCharacterController,
    queries: &rp::QueryPipeline,
    shape: &dyn rp::Shape,
    position: &rp::Pose,
    desired: glam::Vec3,
) -> Option<rp::ColliderHandle> {
    let up = controller.up;
    let along = desired.dot(up);
    if along >= 0.0 || !along.is_finite() || desired - up * along != glam::Vec3::ZERO {
        return None;
    }
    // The skin rapier keeps between the shape and what it touches, as it
    // computes it.
    let height = shape.compute_local_aabb().extents().dot(up.abs());
    let skin = match controller.offset {
        CharacterLength::Relative(x) => x * height,
        CharacterLength::Absolute(x) => x,
    };
    // Only among fixed things: rapier carries a moving character along with
    // a kinematic body it touches (a door sweeping into it, a platform
    // under it) inside the cast it skips for no move, and a dynamic body
    // may be about to push. Within its reach for "grounded", as rapier
    // looks for them.
    let near = shape
        .compute_aabb(position)
        .loosened(skin + GROUND_PREDICTION);
    let still = queries
        .intersect_aabb_conservative(near)
        .all(|(_, collider)| {
            collider
                .parent()
                .is_none_or(|body| queries.bodies.get(body).is_none_or(|b| b.is_fixed()))
        });
    // Nor overlapping anything, which rapier's move would push it out of.
    if !still || queries.intersect_shape(*position, shape).next().is_some() {
        return None;
    }
    // Cast to touching, not to the skin: a cast to the skin from inside it
    // (where rapier's own snap can leave the shape) finds nothing.
    let reach = skin + REST_TOLERANCE;
    let (handle, hit) = queries.cast_shape(
        position,
        -up,
        shape,
        ShapeCastOptions {
            target_distance: 0.0,
            stop_at_penetration: false,
            max_time_of_impact: reach / controller.min_slope_slide_angle.cos(),
            compute_impact_geometry_on_penetration: true,
        },
    )?;
    // A drop of `toi` straight down onto a plane is `toi · cos(slope)`
    // along its normal.
    let slope = hit.normal1.angle_between(up);
    (slope <= controller.min_slope_slide_angle && hit.time_of_impact * slope.cos() <= reach)
        .then_some(handle)
}

impl PhysicsState {
    /// The effective [`CharacterSettings`] synced for `entity`, or
    /// [`CharacterSettings::default`] if the body carries none (ADR-0094).
    pub fn character_settings(&self, entity: hecs::Entity) -> CharacterSettings {
        self.character_settings
            .get(&entity)
            .copied()
            .unwrap_or_default()
    }

    /// The collider entity `entity` was last standing on during
    /// [`Self::move_character`], or `None` when airborne or never moved.
    pub fn ground_entity(&self, entity: hecs::Entity) -> Option<hecs::Entity> {
        self.character_ground.get(&entity).copied()
    }

    /// Resolves `entity`'s desired movement against the world using rapier's
    /// kinematic character controller (wall sliding, slope handling, ground
    /// snapping) plus the corner-safe step-up pass (ADR-0094), tuned by the
    /// [`CharacterSettings`] component on `entity` (or
    /// `CharacterSettings::default()` if absent), then drives the entity's
    /// body to the resulting pose via `set_next_kinematic_translation` — the
    /// same mechanism `set_kinematic_translation` uses, so `physics_step`'s
    /// pose write-back needs no changes to pick it up next tick.
    ///
    /// It's stopped, carried and held up by what its collider would collide
    /// with: no sensor, and nothing whose `membership` and `filter` leave
    /// the two apart, so a hitbox with `filter = 0` isn't in its way.
    ///
    /// Fails (ADR-0080) with `PHYSICS_UNKNOWN_BODY` if `entity` has no
    /// registered body, `PHYSICS_BODY_NOT_KINEMATIC` if its body isn't
    /// `kinematic_position_based`, and `PHYSICS_POSE_CONFLICT` if it was
    /// already given a translation target this tick: a second move would
    /// start from the same pose and replace the first.
    ///
    /// **Resting is no move.** A `desired_translation` straight down (a
    /// gravity pull, nothing sideways) while the character already rests
    /// on fixed ground it can stand on (within 1 mm of rapier's skin, no
    /// steeper than `min_slope_slide`, no moving body within reach)
    /// leaves it exactly where it is, reported grounded, without asking
    /// rapier (overlapping anything, it's cast). Casting that pull would
    /// nudge it 0.1 mm off the ground and back every tick, so it never
    /// held still and crept down slopes (see `rests_on_ground`). On
    /// steeper ground it slides as before, and next to a kinematic or
    /// dynamic body the pull is cast, so a door or a platform still
    /// carries it.
    ///
    /// **Gotcha confirmed empirically (physics-substrate-plan.md Phase 7),
    /// not documented by rapier itself**: rapier's shape-cast TOI solver is
    /// degenerate at exactly zero distance. A move cast from inside the
    /// skin (e.g. a character spawned at a "resting height" computed
    /// analytically, then walked) does *not* reliably block at the true
    /// surface; it can leak through by part or all of the move. Spawning
    /// with even a small real gap (letting the character fall and settle on
    /// its own, the normal case for anything under gravity) sidesteps it.
    pub fn move_character(
        &mut self,
        entity: hecs::Entity,
        desired_translation: glam::Vec3,
    ) -> Result<CharacterMoveResult, PhysicsError> {
        let (body_handle, collider_handle) = self.kinematic_body(entity)?;
        self.stage(entity, true, false)?;
        let dt = self.world.integration_parameters.dt;
        let settings = self.character_settings(entity);

        // What it walks into, each once, and which way that is from it.
        let mut met: Vec<(rp::ColliderHandle, glam::Vec3)> = Vec::new();
        let (next_translation, move_result) = {
            let body = &self.world.bodies[body_handle];
            let collider = &self.world.colliders[collider_handle];
            let body_pos = body.position();
            // The shape is swept from where it actually is: the body's pose
            // composed with the collider's offset (ADR-0034). The result is
            // a translation, so it applies to the body unchanged.
            let shape_pos = match collider.position_wrt_parent() {
                Some(offset) => *body_pos * *offset,
                None => *body_pos,
            };
            let shape = collider.shape();

            // `exclude_sensors()` is required, not incidental:
            // `rp::QueryFilter::default()` does NOT exclude sensors (that's
            // an opt-in flag, `QueryFilterFlags::EXCLUDE_SENSORS`), so
            // without this a sensor collider (e.g. a pickup's trigger zone)
            // is treated as a solid obstacle by the shape-cast sweep below —
            // physically blocking the character from ever walking close
            // enough to actually overlap it. Sensors are a completely
            // separate, purely-informational query (`overlapping`, via
            // rapier's intersection-pair tracking in `queries.rs`), never
            // meant to obstruct movement.
            let not_carried = |handle, _: &rp::Collider| {
                let other = self.entity_by_collider.get(&handle);
                !other.is_some_and(|&e| self.is_on(e, entity))
            };
            let filter = rp::QueryFilter::default()
                .exclude_rigid_body(body_handle)
                .exclude_sensors()
                // Only what the solver would let it touch: each one's
                // `membership` in the other's `filter`, both ways. Every
                // sweep below asks through this one filter.
                .groups(collider.collision_groups())
                // What it carries goes with it (ADR-0125).
                .predicate(&not_carried);
            let query_pipeline = self.world.query_pipeline_with_filter(filter);

            let controller = settings.controller();
            // Resting on ground it can stand on, a pull straight down is
            // no move at all.
            let (effective, ground_handle) = if let Some(handle) = rests_on_ground(
                &controller,
                &query_pipeline,
                shape,
                &shape_pos,
                desired_translation,
            ) {
                (
                    EffectiveCharacterMovement {
                        translation: rp::Vector::ZERO,
                        grounded: true,
                        is_sliding_down_slope: false,
                    },
                    Some(handle),
                )
            } else {
                let desired_horiz =
                    desired_translation - controller.up * desired_translation.dot(controller.up);
                let mut hit_steep_obstacle = false;
                let mut ground_handle: Option<rp::ColliderHandle> = None;
                let mut touch = |collision: &CharacterCollision| {
                    let normal = collision.hit.normal1;
                    if normal.angle_between(controller.up) <= settings.max_slope_climb {
                        ground_handle = Some(collision.handle);
                    }
                    if normal.angle_between(controller.up) > settings.max_slope_climb
                        && normal.dot(desired_horiz) < 0.0
                    {
                        hit_steep_obstacle = true;
                    }
                    let into = -(normal - controller.up * normal.dot(controller.up));
                    if settings.push > 0.0
                        && into.dot(desired_horiz) > 0.0
                        && met.iter().all(|(other, _)| *other != collision.handle)
                    {
                        met.push((collision.handle, into.normalize_or_zero()));
                    }
                };
                let mut last = None;
                let mut plain = controller.move_shape(
                    dt,
                    &query_pipeline,
                    shape,
                    &shape_pos,
                    desired_translation,
                    |collision| {
                        touch(&collision);
                        last = Some(collision);
                    },
                );
                if let Some(rest) =
                    last.and_then(|hit| dropped_on_the_flat(&controller, &hit, &plain))
                {
                    let from = rp::Pose::from_translation(plain.translation) * shape_pos;
                    let more = controller.move_shape(
                        dt,
                        &query_pipeline,
                        shape,
                        &from,
                        rest,
                        |collision| touch(&collision),
                    );
                    plain.translation += more.translation;
                    plain.grounded = more.grounded;
                }
                keep_on_what_it_stands_on(
                    &controller,
                    &query_pipeline,
                    shape,
                    &shape_pos,
                    desired_translation,
                    &mut plain,
                );
                let (effective, mut ground_handle) = if hit_steep_obstacle {
                    try_step_up(
                        dt,
                        &controller,
                        &settings,
                        &query_pipeline,
                        shape,
                        &shape_pos,
                        desired_translation,
                        &plain,
                    )
                    .map_or((plain, ground_handle), |(stepped, handle)| {
                        (stepped, Some(handle))
                    })
                } else {
                    (plain, ground_handle)
                };
                // When grounded via rapier's `snap_to_ground`, no contact callback
                // fires for the snapped surface; probe down from the settled pose
                // to identify the exact collider underfoot.
                if effective.grounded && ground_handle.is_none() {
                    let skin = controller_skin(&controller, shape);
                    let settled = rp::Pose::from_parts(
                        shape_pos.translation + effective.translation,
                        shape_pos.rotation,
                    );
                    ground_handle = query_pipeline
                        .cast_shape(
                            &settled,
                            -controller.up,
                            shape,
                            ShapeCastOptions {
                                target_distance: 0.0,
                                stop_at_penetration: false,
                                max_time_of_impact: (skin + GROUND_PREDICTION + REST_TOLERANCE)
                                    / settings.max_slope_climb.cos().max(0.1),
                                compute_impact_geometry_on_penetration: true,
                            },
                        )
                        .map(|(handle, _)| handle);
                }
                (effective, ground_handle)
            };

            let ground = if effective.grounded {
                ground_handle.and_then(|h| self.entity_by_collider.get(&h).copied())
            } else {
                None
            };

            (
                body_pos.translation + effective.translation,
                CharacterMoveResult {
                    translation: effective.translation,
                    grounded: effective.grounded,
                    ground,
                },
            )
        };

        if let Some(ground) = move_result.ground {
            self.character_ground.insert(entity, ground);
        } else {
            self.character_ground.remove(&entity);
        }

        self.world.bodies[body_handle].set_next_kinematic_translation(next_translation);
        for (handle, into) in met {
            let collider = &self.world.colliders[handle];
            let from = self.world.bodies[body_handle].translation();
            let at = collider
                .shape()
                .project_point(collider.position(), from, true)
                .point;
            let Some(pushed) = collider.parent().map(|b| &mut self.world.bodies[b]) else {
                continue;
            };
            let short = desired_translation.dot(into) / dt - pushed.velocity_at_point(at).dot(into);
            if pushed.is_dynamic() && short > 0.0 {
                let force = settings.push.min(pushed.mass() * short / dt);
                pushed.add_force_at_point(into * force, at, true);
            }
        }
        Ok(move_result)
    }

    /// Drives `entity`'s kinematic body toward `rotation` via rapier's own
    /// `set_next_kinematic_rotation` — rapier interpolates smoothly toward
    /// it, the same as `set_next_kinematic_translation` already does for
    /// movement. Writing the body's `Transform.rotation` does the same
    /// (ADR-0059), but not both in one tick: that fails the step with
    /// `PHYSICS_POSE_CONFLICT`. Fails like `move_character` for an
    /// entity without a kinematic body or a second rotation in a tick
    /// (ADR-0080).
    pub fn set_character_rotation(
        &mut self,
        entity: hecs::Entity,
        rotation: glam::Quat,
    ) -> Result<(), PhysicsError> {
        let (body_handle, _) = self.kinematic_body(entity)?;
        self.stage(entity, false, true)?;
        self.world.bodies[body_handle].set_next_kinematic_rotation(rotation);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::{BodyType, Collider, ColliderShape, RigidBody};
    use engine_core::sim::Sim;
    use engine_core::Transform;
    use glam::Vec3;

    /// A character walks into a box for two seconds.
    fn walks_into_a_box(push: f32) -> (f32, f32) {
        let mut sim = Sim::new(1, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_tick_start("physics", crate::physics_sync);
        sim.scheduler_mut().add_system("walk", |args| {
            let who = args
                .world
                .query::<&CharacterSettings>()
                .iter()
                .map(|(e, _)| e)
                .next()
                .unwrap();
            let physics = args.resources.get_mut::<PhysicsState>().unwrap();
            physics.move_character(who, Vec3::new(0.0, -0.01, -1.5 / 60.0))?;
            Ok(())
        });
        sim.scheduler_mut()
            .add_system("physics", crate::physics_step);
        spawn_floor(&mut sim);
        let body = |body_type| RigidBody {
            body_type,
            linear_damping: 0.0,
            angular_damping: 0.0,
        };
        let half = Vec3::splat(0.4);
        let pushed = sim.world.spawn((
            Transform::from_position(Vec3::new(0.0, 0.4, -1.5)),
            body(BodyType::Dynamic),
            Collider::new(ColliderShape::Box { half_extents: half }),
        ));
        let who = sim.world.spawn((
            Transform::from_position(Vec3::new(0.0, 0.92, 0.0)),
            body(BodyType::KinematicPositionBased),
            Collider::new(ColliderShape::Capsule {
                half_height: 0.6,
                radius: 0.3,
            }),
            CharacterSettings {
                push,
                ..CharacterSettings::default()
            },
        ));
        for _ in 0..120 {
            sim.step().unwrap();
        }
        let z = |e| sim.world.get::<&Transform>(e).unwrap().position.z;
        (z(who), z(pushed))
    }

    #[test]
    fn push_moves_a_box_it_walks_into_and_without_it_the_box_stands() {
        let (stopped, stood) = walks_into_a_box(0.0);
        assert!((stood + 1.5).abs() < 0.02, "{stood}");
        assert!(stopped > -0.85, "{stopped}");
        let (walked, moved) = walks_into_a_box(8.0);
        assert!(moved < -2.5 && walked < -1.8, "{moved} {walked}");
        // No faster than it's walked at.
        assert!(moved > -3.8, "{moved}");
        assert!(CharacterSettings {
            push: -1.0,
            ..Default::default()
        }
        .validate()
        .is_err());
    }

    fn spawn_floor(sim: &mut Sim) {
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

    fn spawn_wall(sim: &mut Sim, x: f32) {
        sim.world.spawn((
            RigidBody {
                body_type: BodyType::Fixed,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            Collider {
                shape: ColliderShape::Box {
                    half_extents: Vec3::new(0.1, 5.0, 5.0),
                },
                restitution: 0.0,
                friction: 0.5,
                sensor: false,
                membership: 1,
                filter: u32::MAX,
                offset: Vec3::ZERO,
                surface: None,
            },
            Transform::from_position(Vec3::new(x, 0.0, 0.0)),
        ));
    }

    fn spawn_sensor_wall(sim: &mut Sim, x: f32) -> hecs::Entity {
        sim.world.spawn((
            RigidBody {
                body_type: BodyType::Fixed,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            Collider {
                shape: ColliderShape::Box {
                    half_extents: Vec3::new(0.1, 5.0, 5.0),
                },
                restitution: 0.0,
                friction: 0.5,
                sensor: true,
                membership: 1,
                filter: u32::MAX,
                offset: Vec3::ZERO,
                surface: None,
            },
            Transform::from_position(Vec3::new(x, 0.0, 0.0)),
        ))
    }

    fn spawn_character(sim: &mut Sim, position: Vec3) -> hecs::Entity {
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

    #[test]
    fn move_character_reports_grounded_and_blocks_a_move_into_a_wall() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);

        spawn_floor(&mut sim);
        // Capsule half-extent along up = half_height + radius = 0.8; floor
        // top is at y=0.1, so resting center is y=0.9.
        let character = spawn_character(&mut sim, Vec3::new(0.0, 0.9, 0.0));
        spawn_wall(&mut sim, 1.5);

        sim.step().unwrap(); // registers all three bodies/colliders

        let result = sim
            .resources
            .get_mut::<PhysicsState>()
            .unwrap()
            .move_character(character, Vec3::new(10.0, 0.0, 0.0))
            .expect("expected move_character to find the registered character");

        assert!(
            result.grounded,
            "expected the character resting on the floor to report grounded"
        );
        assert!(
            result.translation.x < 5.0,
            "expected the wall to block most of a desired 10.0-unit move, got translation.x={}",
            result.translation.x
        );
        assert!(
            result.translation.x > 0.0,
            "expected the character to still move some distance toward the wall, got translation.x={}",
            result.translation.x
        );
    }

    fn move_once(sim: &mut Sim, character: hecs::Entity, desired: Vec3) -> CharacterMoveResult {
        sim.resources
            .get_mut::<PhysicsState>()
            .unwrap()
            .move_character(character, desired)
            .expect("expected move_character to find the registered character")
    }

    /// A fixed box on the floor (top y=0.1) whose top is `height` above
    /// it, with its near face at x=0.6.
    fn spawn_ledge(sim: &mut Sim, height: f32) {
        let mut ledge = Collider::new(ColliderShape::Box {
            half_extents: Vec3::new(2.0, height / 2.0, 2.0),
        });
        ledge.offset = Vec3::new(0.0, height / 2.0, 0.0);
        sim.world.spawn((
            RigidBody {
                body_type: BodyType::Fixed,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            ledge,
            Transform::from_position(Vec3::new(2.6, 0.1, 0.0)),
        ));
    }

    /// Walks a settled character toward +X for two seconds at 1.5 m/s
    /// under `settings` (attached to the body) and returns where it ends up.
    fn walk_at_ledge(height: f32, settings: CharacterSettings) -> Vec3 {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);
        spawn_floor(&mut sim);
        spawn_ledge(&mut sim, height);
        let character = spawn_character(&mut sim, Vec3::new(0.0, 1.0, 0.0));
        sim.world.insert_one(character, settings).unwrap();
        sim.step().unwrap();
        for _ in 0..30 {
            move_once(&mut sim, character, Vec3::new(0.0, -0.05, 0.0));
            sim.step().unwrap();
        }
        // A grounded character asks for one tick of gravity, g·dt² down,
        // with its horizontal move.
        for _ in 0..120 {
            move_once(&mut sim, character, Vec3::new(0.025, -0.0027, 0.0));
            sim.step().unwrap();
        }
        let position = sim.world.get::<&Transform>(character).unwrap().position;
        position
    }

    /// Regression test for campsite P23: a character walking on a box
    /// hundreds of metres across bobs by centimetres and stutters, because
    /// shape casts against a box that large lose precision. On a
    /// half-space it holds its height to a fraction of a millimetre and
    /// never loses speed.
    #[test]
    fn a_character_walks_smoothly_on_a_half_space() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);
        sim.world.spawn((
            RigidBody {
                body_type: BodyType::Fixed,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            Collider::new(ColliderShape::HalfSpace {}),
            Transform::default(),
        ));
        let character = spawn_character(&mut sim, Vec3::new(0.0, 1.0, 5.0));
        sim.step().unwrap();

        let (mut low, mut high, mut slow_ticks) = (f32::MAX, f32::MIN, 0);
        let mut vertical = 0.0_f32;
        let mut last = Vec3::ZERO;
        for tick in 0..400 {
            vertical -= 9.81 / 60.0;
            let result = move_once(
                &mut sim,
                character,
                Vec3::new(0.0, vertical / 60.0, 3.5 / 60.0),
            );
            if result.grounded && vertical < 0.0 {
                vertical = 0.0;
            }
            sim.step().unwrap();
            let p = sim.world.get::<&Transform>(character).unwrap().position;
            if tick > 60 {
                low = low.min(p.y);
                high = high.max(p.y);
                if (p.z - last.z) * 60.0 < 3.49 {
                    slow_ticks += 1;
                }
            }
            last = p;
        }
        assert!(high - low < 1e-3, "height wandered over {low}..{high}");
        assert_eq!(slow_ticks, 0);
    }

    #[test]
    fn default_settings_are_rapiers_defaults() {
        let ours = CharacterSettings::default().controller();
        let rapier = KinematicCharacterController::default();
        assert!(ours.autostep.is_none());
        assert_eq!(ours.max_slope_climb_angle, rapier.max_slope_climb_angle);
        assert_eq!(ours.min_slope_slide_angle, rapier.min_slope_slide_angle);
        assert_eq!(ours.snap_to_ground, rapier.snap_to_ground);
        assert_eq!(ours.offset, rapier.offset);
    }

    /// A 20 cm ledge: too tall for the capsule (radius 0.3) to ride up as
    /// a slope, so it blocks by default and is stepped onto with a 25 cm
    /// step height. A 40 cm ledge blocks either way. The capsule rests
    /// with its center 0.8 above whatever it stands on.
    #[test]
    fn step_height_steps_onto_low_ledges_only() {
        let stepping = CharacterSettings {
            step_height: 0.25,
            ..CharacterSettings::default()
        };

        let blocked = walk_at_ledge(0.2, CharacterSettings::default());
        assert!(
            blocked.x < 0.35 && (blocked.y - 0.9).abs() < 0.05,
            "expected the 20 cm ledge to block without stepping, got {blocked}"
        );

        let stepped = walk_at_ledge(0.2, stepping);
        assert!(
            stepped.x > 1.5 && (stepped.y - 1.1).abs() < 0.05,
            "expected to step onto the 20 cm ledge, got {stepped}"
        );

        let too_tall = walk_at_ledge(0.4, stepping);
        assert!(
            too_tall.x < 0.35 && (too_tall.y - 0.9).abs() < 0.05,
            "expected the 40 cm ledge to block a 25 cm step, got {too_tall}"
        );
    }

    #[test]
    fn move_character_is_blocked_by_an_upright_base_origin_cylinder() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);
        spawn_floor(&mut sim);
        let character = spawn_character(&mut sim, Vec3::new(0.0, 0.9, 0.0));
        // A barrel: origin at its base on the floor, 2 m tall, 0.5 m radius,
        // its axis at x=2.
        let mut barrel = Collider::new(ColliderShape::Cylinder {
            half_height: 1.0,
            radius: 0.5,
        });
        barrel.offset = Vec3::new(0.0, 1.0, 0.0);
        sim.world.spawn((
            RigidBody {
                body_type: BodyType::Fixed,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            barrel,
            Transform::from_position(Vec3::new(2.0, 0.1, 0.0)),
        ));
        sim.step().unwrap();

        let result = move_once(&mut sim, character, Vec3::new(10.0, 0.0, 0.0));

        // Contact at x = 2 - 0.5 (barrel radius) - 0.3 (capsule radius) =
        // 1.2, less rapier's small skin offset.
        assert!(
            result.translation.x > 1.0 && result.translation.x <= 1.2,
            "expected the cylinder to stop the character around x=1.2, got {}",
            result.translation
        );
    }

    #[test]
    fn an_offset_wall_blocks_where_its_offset_puts_it_not_at_its_origin() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);
        spawn_floor(&mut sim);
        let character = spawn_character(&mut sim, Vec3::new(0.0, 0.9, 0.0));
        // Origin at x=10, shape pulled back to x=1.5: the same wall as
        // `spawn_wall(&mut sim, 1.5)`.
        let mut wall = Collider::new(ColliderShape::Box {
            half_extents: Vec3::new(0.1, 5.0, 5.0),
        });
        wall.offset = Vec3::new(-8.5, 0.0, 0.0);
        sim.world.spawn((
            RigidBody {
                body_type: BodyType::Fixed,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            wall,
            Transform::from_position(Vec3::new(10.0, 0.0, 0.0)),
        ));
        sim.step().unwrap();

        let result = move_once(&mut sim, character, Vec3::new(10.0, 0.0, 0.0));

        // Wall face at 1.4, capsule radius 0.3: contact at x=1.1.
        assert!(
            result.translation.x > 0.9 && result.translation.x <= 1.1,
            "expected the offset wall to stop the character around x=1.1, got {}",
            result.translation
        );
    }

    /// The character's own collider can be offset too: an origin at the
    /// feet is swept from where the capsule actually is. Sweeping from the
    /// body's origin instead (the shape centered on the feet) would start
    /// the capsule half inside the floor.
    #[test]
    fn a_feet_origin_character_lands_on_the_floor_and_walks_into_a_wall() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);
        spawn_floor(&mut sim);
        spawn_wall(&mut sim, 1.5);
        let mut capsule = Collider::new(ColliderShape::Capsule {
            half_height: 0.5,
            radius: 0.3,
        });
        capsule.offset = Vec3::new(0.0, 0.8, 0.0);
        // Feet 0.2 above the floor top (y=0.1): a real gap, per the
        // zero-gap gotcha on `move_character`.
        let character = sim.world.spawn((
            RigidBody {
                body_type: BodyType::KinematicPositionBased,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            capsule,
            Transform::from_position(Vec3::new(0.0, 0.3, 0.0)),
        ));
        sim.step().unwrap();

        let fall = move_once(&mut sim, character, Vec3::new(0.0, -1.0, 0.0));
        assert!(
            fall.translation.y < -0.15 && fall.translation.y > -0.2,
            "expected the feet to stop on the floor top, 0.2 below, got {}",
            fall.translation
        );
        sim.step().unwrap();
        let feet = sim.world.get::<&Transform>(character).unwrap().position;
        assert!((feet.y - 0.1).abs() < 0.05, "feet at {feet}");

        let walk = move_once(&mut sim, character, Vec3::new(10.0, 0.0, 0.0));
        assert!(
            walk.translation.x > 0.9 && walk.translation.x <= 1.1,
            "expected the wall to stop the offset capsule around x=1.1, got {}",
            walk.translation
        );
    }

    /// Regression test for a real bug: `move_character`'s shape-cast used
    /// `rp::QueryFilter::default()`, which does NOT exclude sensors —
    /// `games/sandbox`'s pickups (fixed, `sensor = true`) were being
    /// treated as solid obstacles, physically blocking the player from
    /// ever walking close enough to actually trigger `overlapping()`.
    /// Confirmed via a real walk-up simulation (not the existing
    /// `games/sandbox/tests/pickup.rs`, which sidesteps this entirely by
    /// teleporting onto an already-overlapping position pre-registration).
    #[test]
    fn move_character_passes_through_a_sensor_collider_without_blocking() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);

        spawn_floor(&mut sim);
        let character = spawn_character(&mut sim, Vec3::new(0.0, 0.9, 0.0));
        spawn_sensor_wall(&mut sim, 1.5);

        sim.step().unwrap(); // registers all bodies/colliders

        let result = sim
            .resources
            .get_mut::<PhysicsState>()
            .unwrap()
            .move_character(character, Vec3::new(10.0, 0.0, 0.0))
            .expect("expected move_character to find the registered character");

        assert!(
            result.translation.x > 5.0,
            "expected a sensor collider to NOT block movement, got translation.x={}",
            result.translation.x
        );
    }

    #[test]
    fn move_character_on_an_unregistered_entity_fails() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        let character = sim.world.spawn((Transform::from_position(Vec3::ZERO),));

        // No `physics_step` has run, so nothing is registered yet.
        let mut state = PhysicsState::default();
        let error = state
            .move_character(character, Vec3::new(1.0, 0.0, 0.0))
            .unwrap_err();
        assert_eq!(error.code(), "PHYSICS_UNKNOWN_BODY");
    }

    /// A second move would start from the same pose and silently replace
    /// the first (ADR-0080); a rotation alongside one move is fine.
    #[test]
    fn a_second_move_or_rotation_in_one_tick_conflicts() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);
        spawn_floor(&mut sim);
        let character = spawn_character(&mut sim, Vec3::new(0.0, 0.9, 0.0));
        sim.step().unwrap();

        let state = sim.resources.get_mut::<PhysicsState>().unwrap();
        state.move_character(character, Vec3::X * 0.1).unwrap();
        state
            .set_character_rotation(character, glam::Quat::IDENTITY)
            .unwrap();
        let again = state.move_character(character, Vec3::X * 0.1).unwrap_err();
        assert_eq!(again.code(), "PHYSICS_POSE_CONFLICT");
        assert!(again.to_string().contains("second translation"), "{again}");
        let turn = state
            .set_character_rotation(character, glam::Quat::IDENTITY)
            .unwrap_err();
        assert!(turn.to_string().contains("second rotation"), "{turn}");
        // The next tick starts clean.
        sim.step().unwrap();
        let state = sim.resources.get_mut::<PhysicsState>().unwrap();
        state.move_character(character, Vec3::X * 0.1).unwrap();
    }

    #[test]
    fn set_character_rotation_drives_the_body_toward_the_target_rotation() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);

        let character = spawn_character(&mut sim, Vec3::new(0.0, 5.0, 0.0));
        sim.step().unwrap(); // registers the body

        let target = glam::Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        sim.resources
            .get_mut::<PhysicsState>()
            .unwrap()
            .set_character_rotation(character, target)
            .unwrap();

        // A kinematic body's next-frame rotation target is only actually
        // applied to its pose once `physics_step` runs again.
        sim.step().unwrap();

        let transform = sim.world.get::<&Transform>(character).unwrap();
        let facing = transform.rotation * Vec3::NEG_Z;
        let expected_facing = target * Vec3::NEG_Z;
        assert!(
            facing.dot(expected_facing) > 0.99,
            "expected the body's rotation to have reached the commanded target, got facing={facing:?}, expected={expected_facing:?}"
        );
    }

    #[test]
    fn set_character_rotation_on_an_unregistered_entity_fails() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        let character = sim.world.spawn((Transform::from_position(Vec3::ZERO),));

        let mut state = PhysicsState::default();
        let error = state.set_character_rotation(character, glam::Quat::IDENTITY);
        assert_eq!(error.unwrap_err().code(), "PHYSICS_UNKNOWN_BODY");
    }

    /// A kinematic slab 0.1 m thick and 2 m tall, standing on the floor
    /// with its centre at `x` (ADR-0059: moved by writing its `Transform`).
    fn spawn_slab(sim: &mut Sim, x: f32) -> hecs::Entity {
        let mut slab = Collider::new(ColliderShape::Box {
            half_extents: Vec3::new(0.05, 1.0, 2.0),
        });
        slab.offset = Vec3::new(0.0, 1.0, 0.0);
        sim.world.spawn((
            RigidBody {
                body_type: BodyType::KinematicPositionBased,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            slab,
            Transform::from_position(Vec3::new(x, 0.1, 0.0)),
        ))
    }

    /// One tick as a first-person controller drives it: the character's
    /// move under a little gravity (it's never zero), the slab written
    /// `dx` along X, then physics.
    fn tick_with_slab(
        sim: &mut Sim,
        character: hecs::Entity,
        walk: Vec3,
        slab: hecs::Entity,
        dx: f32,
    ) {
        move_once(sim, character, walk + Vec3::new(0.0, -0.01, 0.0));
        sim.world.get::<&mut Transform>(slab).unwrap().position.x += dx;
        sim.step().unwrap();
    }

    fn settled_beside_a_slab(slab_x: f32) -> (Sim, hecs::Entity, hecs::Entity) {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);
        spawn_floor(&mut sim);
        let character = spawn_character(&mut sim, Vec3::new(0.0, 1.0, 0.0));
        let slab = spawn_slab(&mut sim, slab_x);
        sim.step().unwrap();
        for _ in 0..30 {
            tick_with_slab(&mut sim, character, Vec3::ZERO, slab, 0.0);
        }
        (sim, character, slab)
    }

    fn x_of(sim: &Sim, entity: hecs::Entity) -> f32 {
        sim.world.get::<&Transform>(entity).unwrap().position.x
    }

    #[test]
    fn a_mover_pushes_a_standing_character_ahead_of_it() {
        let (mut sim, character, slab) = settled_beside_a_slab(1.0);
        // 2 cm a tick (1.2 m/s) toward the character, then 1.5 m past it.
        for _ in 0..100 {
            tick_with_slab(&mut sim, character, Vec3::ZERO, slab, -0.02);
        }
        let (body, mover) = (x_of(&sim, character), x_of(&sim, slab));
        assert!((mover + 1.0).abs() < 1e-4, "{mover}");
        // Ahead of the slab's face by the radius, give or take a tick's
        // move: while it pushes, ~5 cm ahead of its face. (It ended nearer
        // only when a tick of the old resting bob let it fall behind.)
        let gap = (mover - 0.05) - (body + 0.3);
        assert!(
            (-0.025..0.055).contains(&gap),
            "body {body}, slab {mover}, gap {gap}"
        );
        let y = sim.world.get::<&Transform>(character).unwrap().position.y;
        assert!(
            (y - 0.9).abs() < 0.03,
            "still standing on the floor, at {y}"
        );
    }

    #[test]
    fn a_mover_cant_push_a_character_through_a_wall() {
        let (mut sim, character, slab) = settled_beside_a_slab(1.0);
        spawn_wall(&mut sim, -1.0);
        sim.step().unwrap();
        for _ in 0..150 {
            tick_with_slab(&mut sim, character, Vec3::ZERO, slab, -0.02);
        }
        // The wall's face is at -0.9; the slab has passed into the body.
        let body = x_of(&sim, character);
        assert!(body > -0.9 + 0.3 - 0.02, "pushed into the wall, at {body}");
    }

    #[test]
    fn walking_into_a_receding_mover_and_an_approaching_one_both_stop_at_its_face() {
        for dx in [0.005, -0.005] {
            let (mut sim, character, slab) = settled_beside_a_slab(1.5);
            for _ in 0..90 {
                tick_with_slab(&mut sim, character, Vec3::new(0.025, 0.0, 0.0), slab, dx);
            }
            let (body, mover) = (x_of(&sim, character), x_of(&sim, slab));
            let gap = (mover - 0.05) - (body + 0.3);
            assert!(
                (-0.03..0.045).contains(&gap),
                "dx {dx}: body {body}, slab {mover}, gap {gap}"
            );
        }
    }

    #[test]
    fn a_door_swung_into_a_standing_character_sweeps_it_aside() {
        let (mut sim, character, _) = settled_beside_a_slab(30.0);
        // A 2 m leaf hinged at x=-1, lying along +X, swung 90° about +Y in
        // a second: its face sweeps toward -Z through where the body is.
        let mut leaf = Collider::new(ColliderShape::Box {
            half_extents: Vec3::new(1.0, 1.0, 0.05),
        });
        leaf.offset = Vec3::new(1.0, 1.0, 0.0);
        let hinge = Vec3::new(-1.0, 0.1, 0.6);
        let door = sim.world.spawn((
            RigidBody {
                body_type: BodyType::KinematicPositionBased,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            leaf,
            Transform::from_position(hinge),
        ));
        sim.step().unwrap();
        for _ in 0..60 {
            move_once(&mut sim, character, Vec3::new(0.0, -0.01, 0.0));
            let mut transform = sim.world.get::<&mut Transform>(door).unwrap();
            transform.rotation = glam::Quat::from_rotation_y(std::f32::consts::FRAC_PI_2 / 60.0)
                * transform.rotation;
            drop(transform);
            sim.step().unwrap();
        }
        let rotation = sim.world.get::<&Transform>(door).unwrap().rotation;
        let body = sim.world.get::<&Transform>(character).unwrap().position;
        let local = rotation.inverse() * (body - hinge);
        assert!(
            !(0.0..2.0).contains(&local.x) || local.z.abs() > 0.05 + 0.3 - 0.02,
            "the body ended up inside the leaf: {body}, {local} in its frame"
        );
        assert!(body.z < -0.3, "swept toward -Z, at {body}");
    }

    /// A fixed slab 40 m square and 0.2 m thick, its top through the origin
    /// tilted `degrees` about +Z, so the ground falls toward +X.
    fn spawn_slope(sim: &mut Sim, degrees: f32) {
        let mut slab = Collider::new(ColliderShape::Box {
            half_extents: Vec3::new(20.0, 0.1, 20.0),
        });
        slab.offset = Vec3::new(0.0, -0.1, 0.0);
        sim.world.spawn((
            RigidBody {
                body_type: BodyType::Fixed,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            slab,
            Transform {
                rotation: glam::Quat::from_rotation_z(-degrees.to_radians()),
                ..Transform::from_position(Vec3::ZERO)
            },
        ));
    }

    /// Drives `character` as the first-person controller does: `walk` this
    /// tick plus gravity, whose speed builds while it falls and is spent
    /// when it lands.
    struct Faller {
        character: hecs::Entity,
        vertical: f32,
    }

    impl Faller {
        fn tick(&mut self, sim: &mut Sim, walk: Vec3) -> CharacterMoveResult {
            let dt = 1.0 / 60.0;
            self.vertical -= 9.81 * dt;
            let result = move_once(sim, self.character, walk + Vec3::Y * self.vertical * dt);
            if result.grounded && self.vertical < 0.0 {
                self.vertical = 0.0;
            }
            sim.step().unwrap();
            result
        }

        fn at(&self, sim: &Sim) -> Vec3 {
            sim.world
                .get::<&Transform>(self.character)
                .unwrap()
                .position
        }
    }

    fn faller(sim: &mut Sim, at: Vec3) -> Faller {
        let character = spawn_character(sim, at);
        sim.step().unwrap();
        Faller {
            character,
            vertical: 0.0,
        }
    }

    /// Once it has landed, a character pulled only by gravity stays exactly
    /// where it is, tick after tick: rapier's nudge off what a move hits
    /// used to bob it ±0.1 mm forever and, on a slope, creep it downhill.
    fn comes_to_rest_exactly(sim: &mut Sim, body: &mut Faller) -> Vec3 {
        for _ in 0..60 {
            body.tick(sim, Vec3::ZERO);
        }
        let rest = body.at(sim);
        for tick in 0..600 {
            let result = body.tick(sim, Vec3::ZERO);
            assert!(
                result.grounded,
                "tick {tick}: not grounded at {}",
                body.at(sim)
            );
            assert_eq!(result.translation, Vec3::ZERO, "tick {tick}");
            assert_eq!(body.at(sim), rest, "tick {tick}");
        }
        rest
    }

    #[test]
    fn a_character_comes_to_rest_exactly_on_flat_ground() {
        // A box's top at y=0.1, and a half-space at y=0 (the ground of the
        // campsite, the alley and the first_person fixture).
        for (half_space, top) in [(false, 0.1), (true, 0.0)] {
            let mut sim = Sim::new(0, 1.0 / 60.0);
            sim.scheduler_mut()
                .add_system("physics", crate::system::physics_step);
            if half_space {
                sim.world.spawn((
                    RigidBody {
                        body_type: BodyType::Fixed,
                        linear_damping: 0.0,
                        angular_damping: 0.0,
                    },
                    Collider::new(ColliderShape::HalfSpace {}),
                    Transform::default(),
                ));
            } else {
                spawn_floor(&mut sim);
            }
            let mut body = faller(&mut sim, Vec3::new(0.0, 1.5, 0.0));
            let rest = comes_to_rest_exactly(&mut sim, &mut body);
            // On the ground by its half-extent and rapier's skin.
            assert!((rest.y - (top + 0.8 + 0.016)).abs() < 1e-3, "{rest}");
            assert_eq!((rest.x, rest.z), (0.0, 0.0));
        }
    }

    #[test]
    fn a_character_comes_to_rest_exactly_on_a_walkable_slope() {
        for degrees in [10.0, 30.0, 44.0] {
            let mut sim = Sim::new(0, 1.0 / 60.0);
            sim.scheduler_mut()
                .add_system("physics", crate::system::physics_step);
            spawn_slope(&mut sim, degrees);
            let mut body = faller(&mut sim, Vec3::new(0.0, 1.5, 0.0));
            let rest = comes_to_rest_exactly(&mut sim, &mut body);
            // Where it landed, give or take the landing: it doesn't creep.
            assert!(rest.x.abs() < 0.02, "{degrees}°: at {rest}");
        }
    }

    #[test]
    fn a_character_still_slides_down_a_slope_too_steep_to_stand_on() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);
        spawn_slope(&mut sim, 55.0);
        let mut body = faller(&mut sim, Vec3::new(0.0, 1.5, 0.0));
        for _ in 0..60 {
            body.tick(&mut sim, Vec3::ZERO);
        }
        // Down the slope every half second (slowly: a grounded body's fall
        // starts again from rest every tick).
        let mut last = body.at(&sim);
        for half_second in 0..4 {
            for _ in 0..30 {
                body.tick(&mut sim, Vec3::ZERO);
            }
            let at = body.at(&sim);
            let moved = at - last;
            assert!(
                moved.x > 0.02 && moved.y < -0.03,
                "half second {half_second}: {last} -> {at}"
            );
            last = at;
        }
    }

    #[test]
    fn a_resting_character_still_walks_and_falls_off_a_ledge_onto_the_floor() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);
        spawn_floor(&mut sim);
        // A 1 m box whose top (y=1.1) ends at x=4.6.
        spawn_ledge(&mut sim, 1.0);
        let mut body = faller(&mut sim, Vec3::new(3.0, 2.5, 0.0));
        let on_top = comes_to_rest_exactly(&mut sim, &mut body);
        assert!((on_top.y - (1.1 + 0.8 + 0.016)).abs() < 1e-3, "{on_top}");
        // Off the edge at 1.5 m/s, then standing.
        for _ in 0..90 {
            body.tick(&mut sim, Vec3::new(0.025, 0.0, 0.0));
        }
        let below = comes_to_rest_exactly(&mut sim, &mut body);
        assert!(below.x > 4.6 + 0.3, "{below}");
        assert!((below.y - (0.1 + 0.8 + 0.016)).abs() < 1e-3, "{below}");
    }

    /// Regression test for campsite P24: jogging a capsule (step_height = 0.25)
    /// past a box's vertical corner (both axis-aligned and rotated, tall and
    /// just-too-tall like campsite's 28.9 cm stone_2) must neither lift the
    /// capsule nor push it into the box.
    #[test]
    fn stepping_holds_at_box_corners_without_lift_or_penetration() {
        let settings = CharacterSettings {
            step_height: 0.25,
            ..CharacterSettings::default()
        };
        // Cases: (name, box half_extents, box pos, box yaw_rad, start_xz, dir_xz)
        let cases = [
            // Axis-aligned tall box (1 m tall), capsule grazing its +Z corner.
            (
                "axis-aligned tall corner",
                Vec3::new(0.6, 0.5, 0.6),
                Vec3::new(0.0, 0.5, 0.0),
                0.0_f32,
                glam::Vec2::new(-1.5, 0.82),
                glam::Vec2::new(1.0, 0.0),
            ),
            // Rotated tall boulder (campsite's boulder: 1.15 m tall, turned 60°).
            (
                "rotated tall boulder",
                Vec3::new(0.6, 0.575, 1.15),
                Vec3::new(0.0, 0.575, 0.0),
                std::f32::consts::FRAC_PI_3,
                glam::Vec2::new(-1.5, 2.5),
                glam::Vec2::new(1.5, -2.5).normalize(),
            ),
            // Rotated stone_2 (campsite's 28.9 cm stone, taller than 25 cm step).
            (
                "rotated just-too-tall stone (28.9 cm)",
                Vec3::new(0.3, 0.149, 0.59),
                Vec3::new(0.0, 0.14, 0.0),
                std::f32::consts::FRAC_PI_4,
                glam::Vec2::new(0.0, -2.5),
                glam::Vec2::new(0.0, 1.0),
            ),
            // Rotated stone_2 at full 29.8 cm height.
            (
                "rotated just-too-tall stone (29.8 cm)",
                Vec3::new(0.3, 0.149, 0.59),
                Vec3::new(0.0, 0.149, 0.0),
                std::f32::consts::FRAC_PI_4,
                glam::Vec2::new(0.0, -2.5),
                glam::Vec2::new(0.0, 1.0),
            ),
        ];

        for (label, half, box_pos, yaw, start_xz, dir_xz) in cases {
            let mut sim = Sim::new(0, 1.0 / 60.0);
            sim.scheduler_mut()
                .add_system("physics", crate::system::physics_step);
            sim.world.spawn((
                RigidBody {
                    body_type: BodyType::Fixed,
                    linear_damping: 0.0,
                    angular_damping: 0.0,
                },
                Collider::new(ColliderShape::HalfSpace {}),
                Transform::default(),
            ));
            let rot = glam::Quat::from_rotation_y(yaw);
            sim.world.spawn((
                RigidBody {
                    body_type: BodyType::Fixed,
                    linear_damping: 0.0,
                    angular_damping: 0.0,
                },
                Collider::new(ColliderShape::Box { half_extents: half }),
                Transform {
                    position: box_pos,
                    rotation: rot,
                    scale: Vec3::ONE,
                },
            ));
            // Capsule: half_height = 0.6, radius = 0.3 (campsite/hiker player).
            let character = sim.world.spawn((
                RigidBody {
                    body_type: BodyType::KinematicPositionBased,
                    linear_damping: 0.0,
                    angular_damping: 0.0,
                },
                Collider::new(ColliderShape::Capsule {
                    half_height: 0.6,
                    radius: 0.3,
                }),
                settings,
                Transform::from_position(Vec3::new(start_xz.x, 0.95, start_xz.y)),
            ));
            sim.step().unwrap();

            // Settle on the half-space.
            let mut vertical = 0.0_f32;
            let dt = 1.0 / 60.0;
            for _ in 0..30 {
                vertical -= 9.81 * dt;
                let res = move_once(&mut sim, character, Vec3::Y * vertical * dt);
                if res.grounded && vertical < 0.0 {
                    vertical = 0.0;
                }
                sim.step().unwrap();
            }
            let standing_y = sim.world.get::<&Transform>(character).unwrap().position.y;
            let mut max_lift = 0.0_f32;
            let mut min_clearance = f32::MAX;

            // Jog at 3.5 m/s past/into the box corner for 3 seconds.
            for _ in 0..180 {
                vertical -= 9.81 * dt;
                let desired = Vec3::new(dir_xz.x * 3.5 * dt, vertical * dt, dir_xz.y * 3.5 * dt);
                let res = move_once(&mut sim, character, desired);
                if res.grounded && vertical < 0.0 {
                    vertical = 0.0;
                }
                sim.step().unwrap();
                let p = sim.world.get::<&Transform>(character).unwrap().position;
                max_lift = max_lift.max(p.y - standing_y);
                // Distance from capsule axis (in XZ) to the box's XZ footprint.
                let local = rot.inverse() * (p - box_pos);
                let dx = (local.x.abs() - half.x).max(0.0);
                let dz = (local.z.abs() - half.z).max(0.0);
                let dist = (dx * dx + dz * dz).sqrt();
                min_clearance = min_clearance.min(dist);
            }
            assert!(
                max_lift < 0.02,
                "{label}: lifted by {max_lift:.4} m above standing height {standing_y:.4}"
            );
            assert!(
                min_clearance > 0.3 - 0.02,
                "{label}: penetrated into box (clearance {min_clearance:.4} m < radius 0.3)"
            );
        }
    }

    /// Stairs (three consecutive 20 cm risers, 40 cm treads) and a narrow
    /// 18 cm root/curb on flat ground are both traversed cleanly with
    /// `step_height = 0.25`.
    #[test]
    fn stairs_and_narrow_roots_are_climbed_cleanly() {
        // 1. Flight of three 20 cm steps (total +0.60 m).
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);
        spawn_floor(&mut sim);
        for i in 0..3 {
            let h = 0.2 * (i + 1) as f32;
            let front_x = 0.6 + 0.4 * i as f32;
            let back_x = 6.0;
            let half_x = (back_x - front_x) / 2.0;
            let center_x = (front_x + back_x) / 2.0;
            let mut step = Collider::new(ColliderShape::Box {
                half_extents: Vec3::new(half_x, h / 2.0, 2.0),
            });
            step.offset = Vec3::new(0.0, h / 2.0, 0.0);
            sim.world.spawn((
                RigidBody {
                    body_type: BodyType::Fixed,
                    linear_damping: 0.0,
                    angular_damping: 0.0,
                },
                step,
                Transform::from_position(Vec3::new(center_x, 0.1, 0.0)),
            ));
        }
        let character = spawn_character(&mut sim, Vec3::new(0.0, 1.0, 0.0));
        sim.world
            .insert_one(
                character,
                CharacterSettings {
                    step_height: 0.25,
                    ..CharacterSettings::default()
                },
            )
            .unwrap();
        sim.step().unwrap();
        for _ in 0..30 {
            move_once(&mut sim, character, Vec3::new(0.0, -0.05, 0.0));
            sim.step().unwrap();
        }
        for _ in 0..180 {
            move_once(&mut sim, character, Vec3::new(0.025, -0.0027, 0.0));
            sim.step().unwrap();
        }
        let p = sim.world.get::<&Transform>(character).unwrap().position;
        assert!(
            p.x > 1.5 && (p.y - 1.516).abs() < 0.05,
            "expected to climb all three 20 cm steps (top y=0.7 -> center ~1.516), got {p}"
        );

        // 2. Narrow 18 cm root/curb (15 cm wide) lying across the path.
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);
        spawn_floor(&mut sim);
        let mut root = Collider::new(ColliderShape::Box {
            half_extents: Vec3::new(0.075, 0.09, 2.0),
        });
        root.offset = Vec3::new(0.0, 0.09, 0.0);
        sim.world.spawn((
            RigidBody {
                body_type: BodyType::Fixed,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            root,
            Transform::from_position(Vec3::new(1.0, 0.1, 0.0)),
        ));
        let character = spawn_character(&mut sim, Vec3::new(0.0, 1.0, 0.0));
        sim.world
            .insert_one(
                character,
                CharacterSettings {
                    step_height: 0.25,
                    ..CharacterSettings::default()
                },
            )
            .unwrap();
        sim.step().unwrap();
        for _ in 0..30 {
            move_once(&mut sim, character, Vec3::new(0.0, -0.05, 0.0));
            sim.step().unwrap();
        }
        for _ in 0..120 {
            move_once(&mut sim, character, Vec3::new(0.025, -0.0027, 0.0));
            sim.step().unwrap();
        }
        let p = sim.world.get::<&Transform>(character).unwrap().position;
        assert!(
            p.x > 1.8 && (p.y - 0.916).abs() < 0.05,
            "expected to step cleanly over the 18 cm root and land back on the floor, got {p}"
        );
    }

    #[test]
    fn character_settings_round_trip_and_validate() {
        let parsed: CharacterSettings = serde_json::from_value(serde_json::json!({})).unwrap();
        assert_eq!(parsed, CharacterSettings::default());
        assert_eq!(parsed.step_height, 0.0);

        let custom: CharacterSettings = serde_json::from_value(serde_json::json!({
            "step_height": 0.25,
            "max_slope_climb": 0.9,
            "min_slope_slide": 0.7
        }))
        .unwrap();
        assert_eq!(custom.step_height, 0.25);
        assert_eq!(
            serde_json::from_value::<CharacterSettings>(serde_json::to_value(custom).unwrap())
                .unwrap(),
            custom
        );

        for bad in [
            serde_json::json!({ "step_height": -0.1 }),
            serde_json::json!({ "max_slope_climb": -0.1 }),
            serde_json::json!({ "max_slope_climb": 1.6 }),
            serde_json::json!({ "min_slope_slide": 2.0 }),
            serde_json::json!({ "step_height": 0.2, "unknown": 1 }),
        ] {
            assert!(
                serde_json::from_value::<CharacterSettings>(bad.clone()).is_err(),
                "expected invalid: {bad}"
            );
        }
    }

    #[test]
    fn editing_character_settings_live_takes_effect_next_tick() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);
        spawn_floor(&mut sim);
        spawn_ledge(&mut sim, 0.2);
        let character = spawn_character(&mut sim, Vec3::new(0.0, 1.0, 0.0));
        sim.step().unwrap();
        for _ in 0..30 {
            move_once(&mut sim, character, Vec3::new(0.0, -0.05, 0.0));
            sim.step().unwrap();
        }
        // Without CharacterSettings, blocked at the 20 cm ledge.
        for _ in 0..60 {
            move_once(&mut sim, character, Vec3::new(0.025, -0.0027, 0.0));
            sim.step().unwrap();
        }
        let blocked = sim.world.get::<&Transform>(character).unwrap().position;
        assert!(blocked.x < 0.35, "blocked at {blocked}");

        // Attach CharacterSettings live: physics_step syncs it and next walk climbs.
        sim.world
            .insert_one(
                character,
                CharacterSettings {
                    step_height: 0.25,
                    ..CharacterSettings::default()
                },
            )
            .unwrap();
        sim.step().unwrap();
        for _ in 0..120 {
            move_once(&mut sim, character, Vec3::new(0.025, -0.0027, 0.0));
            sim.step().unwrap();
        }
        let climbed = sim.world.get::<&Transform>(character).unwrap().position;
        assert!(
            climbed.x > 1.5 && (climbed.y - 1.1).abs() < 0.05,
            "expected live CharacterSettings to climb ledge, got {climbed}"
        );
    }
}
