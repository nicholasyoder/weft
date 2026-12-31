//! Analytical 2-bone foot IK on terrain (hiker P5, ADR-0095).
//!
//! Placed on an entity alongside its [`crate::Animator`] and `Transform`,
//! [`FootIk`] runs inside `animation_step` after sampling the skeleton's
//! model-space pose and before writing `JointPalette` (so `PosedBy` followers
//! inherit the lowered pelvis and torso on the same tick).
//!
//! Each tick:
//! 1. Probe the physics world downward beneath each leg's foot using a small
//!    sphere cast (`PhysicsState::cast_shape`, skipping sensors and the
//!    character's own body collider, avoiding heightfield triangle-edge seams).
//! 2. Compute each foot's vertical adjustment (`y_ground - origin.y`, plus the
//!    exact `h_ankle * (1 / cos(slope) - 1)` clearance so a tilted foot's sole
//!    rests flush on the slope).
//! 3. Lower `pelvis` (and all its descendants) smoothly to accommodate the
//!    lowest grounded foot without over-extending either leg; snap within
//!    `1e-4` so a standing character settles to bit-identical poses every tick.
//! 4. Solve each leg's 2-bone chain (`hip -> knee -> ankle`) analytically via
//!    the law of cosines while preserving the animation's natural knee bend
//!    plane, then restore the ankle's animated heading tilted by the ground
//!    normal (faded smoothly off during swing).

use std::collections::HashSet;
use std::f32::consts::{FRAC_PI_2, FRAC_PI_4};

use engine_assets::skeleton::Skeleton;
use engine_core::scheduler::SystemError;
use engine_core::{entity_label, Transform};
use engine_physics::{CastShape, PhysicsState};
use glam::{Mat4, Quat, Vec3, Vec4};
use serde::{Deserialize, Serialize};

use crate::sampling;

/// Maximum legs on one [`FootIk`] component (bipeds, quadrupeds, arachnids).
const MAX_LEGS: usize = 8;

/// If every leg's ground hit is more than this many model-space metres below
/// the character's origin, the character is airborne (jumping/falling) and
/// foot IK relaxes smoothly back to the animated pose.
const AIRBORNE_GAP: f32 = 0.15;

/// Sole lift band (model metres above rest) over which foot-to-slope tilt
/// fades from 1.0 (planted) to 0.0 (mid-swing). Covers heel-strike and
/// toe-off cleanly while relaxing the foot during peak swing.
const PLANT_FADE_LOW: f32 = 0.04;
const PLANT_FADE_HIGH: f32 = 0.14;

/// Maximum leg extension ratio before the 2-bone solver clamps reach, leaving
/// a small safety margin against the straight-leg singularity.
const MAX_EXTENSION: f32 = 0.999;

/// One leg chain driven by [`FootIk`] (ADR-0095): `hip -> knee -> ankle`,
/// with an optional `toe` joint (child of `ankle`) used to centre the ground
/// probe and measure sole lift.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FootIkLeg {
    pub hip: u16,
    pub knee: u16,
    pub ankle: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toe: Option<u16>,
}

/// Analytical 2-bone foot IK on terrain (hiker P5, ADR-0095), placed on an
/// entity alongside its [`crate::Animator`] and `Transform`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "FootIkFields")]
pub struct FootIk {
    /// Joint index of the pelvis (must be an ancestor of every leg's `hip`).
    pub pelvis: u16,
    /// The leg chains to solve (`1..=8` legs).
    pub legs: Vec<FootIkLeg>,
    /// Optional physics body entity to exclude from ground probes (named as
    /// `inspect` names it, e.g. `"player"` when a controller capsule carries
    /// the model). When omitted, excludes this entity itself if it has a body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// Maximum height a foot may lift above the model's floor (metres).
    pub max_lift: f32,
    /// Maximum depth a foot (and pelvis) may drop below the model's floor
    /// (metres).
    pub max_drop: f32,
    /// Height above the model's floor where each downward ground probe starts
    /// (metres).
    pub probe_up: f32,
    /// Radius of the sphere swept downward to find the ground (metres).
    pub probe_radius: f32,
    /// Maximum foot tilt angle to align with the ground normal (radians in
    /// `[0, π/2)`; `0.0` keeps height IK without tilting ankles).
    pub max_foot_angle: f32,
    /// Exponential smoothing time constant (seconds) for the pelvis vertical
    /// offset (`0.0` snaps every tick).
    pub pelvis_smooth: f32,
    /// Seconds the legs take to let go of the ground when the figure
    /// leaves it, and to take it up again on landing (ADR-0100).
    #[serde(skip_serializing_if = "is_default_air_fade")]
    pub air_fade: f32,
    /// Written by the body's controller: the figure is off the ground, and
    /// its legs are the clips' own.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub airborne: bool,
    /// Written by `animation_step`: how far the legs have let go, 0 (not at
    /// all) to 1.
    #[serde(skip_serializing_if = "is_zero")]
    pub let_go: f32,
    /// Written by `animation_step`: what the ground was doing to each leg
    /// as the figure left it, which is what fades: the ground falling away
    /// under a jump never pulls a leg after it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub left: Vec<Option<LegGround>>,
    /// Written by `animation_step`: current smoothed pelvis vertical offset in
    /// model metres (`<= 0.0`), initialized on the first grounded tick.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pelvis_offset: Option<f32>,
}

/// What the ground does to a leg: world metres it moves the ankle by, and
/// the normal it tilts the foot to (up for a foot in mid-swing).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LegGround {
    pub lift: f32,
    pub normal: Vec3,
}

impl FootIk {
    /// Creates a [`FootIk`] with the default probe, reach, tilt, and smoothing
    /// settings for `pelvis` and `legs`.
    pub fn new(pelvis: u16, legs: Vec<FootIkLeg>) -> Self {
        Self {
            pelvis,
            legs,
            body: None,
            max_lift: default_max_lift(),
            max_drop: default_max_drop(),
            probe_up: default_probe_up(),
            probe_radius: default_probe_radius(),
            max_foot_angle: default_max_foot_angle(),
            pelvis_smooth: default_pelvis_smooth(),
            air_fade: default_air_fade(),
            airborne: false,
            let_go: 0.0,
            left: Vec::new(),
            pelvis_offset: None,
        }
    }

    /// Validates all fields (independent of any skeleton). Called at scene
    /// load and at runtime for Rust-built components.
    pub fn validate(&self) -> Result<(), String> {
        if self.legs.is_empty() || self.legs.len() > MAX_LEGS {
            return Err(format!(
                "FootIk legs must have between 1 and {MAX_LEGS} entries (got {})",
                self.legs.len()
            ));
        }
        if self.body.as_deref() == Some("") {
            return Err("FootIk body must name an entity (or be left out)".to_string());
        }
        for (name, value) in [
            ("max_lift", self.max_lift),
            ("max_drop", self.max_drop),
            ("pelvis_smooth", self.pelvis_smooth),
            ("air_fade", self.air_fade),
        ] {
            if !(value.is_finite() && value >= 0.0) {
                return Err(format!(
                    "FootIk {name} must be a finite, non-negative number (got {value})"
                ));
            }
        }
        for (name, value) in [
            ("probe_up", self.probe_up),
            ("probe_radius", self.probe_radius),
        ] {
            if !(value.is_finite() && value > 0.0) {
                return Err(format!(
                    "FootIk {name} must be a finite, positive number (got {value})"
                ));
            }
        }
        if !(self.max_foot_angle.is_finite()
            && self.max_foot_angle >= 0.0
            && self.max_foot_angle < FRAC_PI_2)
        {
            return Err(format!(
                "FootIk max_foot_angle must be a finite angle in [0, π/2) radians (got {})",
                self.max_foot_angle
            ));
        }
        if !(0.0..=1.0).contains(&self.let_go) {
            return Err(format!(
                "FootIk let_go must be from 0 to 1 (got {})",
                self.let_go
            ));
        }
        if let Some(offset) = self.pelvis_offset {
            if !offset.is_finite() {
                return Err(format!(
                    "FootIk pelvis_offset must be finite (got {offset})"
                ));
            }
        }
        Ok(())
    }

    /// Validates joint indices and parent-child topology against `skeleton`.
    pub fn validate_against_skeleton(&self, skeleton: &Skeleton) -> Result<(), String> {
        self.validate()?;
        let count = skeleton.joints.len();
        let in_bounds = |role: &str, idx: u16| -> Result<(), String> {
            if (idx as usize) >= count {
                Err(format!(
                    "FootIk {role} joint {idx} is out of range for a skeleton with {count} joints"
                ))
            } else {
                Ok(())
            }
        };
        in_bounds("pelvis", self.pelvis)?;
        let mut ankles = HashSet::new();
        for (i, leg) in self.legs.iter().enumerate() {
            in_bounds(&format!("legs[{i}].hip"), leg.hip)?;
            in_bounds(&format!("legs[{i}].knee"), leg.knee)?;
            in_bounds(&format!("legs[{i}].ankle"), leg.ankle)?;
            if let Some(toe) = leg.toe {
                in_bounds(&format!("legs[{i}].toe"), toe)?;
            }
            if !is_ancestor(skeleton, self.pelvis, leg.hip) {
                return Err(format!(
                    "FootIk pelvis joint {} is not an ancestor of legs[{i}].hip ({})",
                    self.pelvis, leg.hip
                ));
            }
            if skeleton.joints[leg.knee as usize].parent != Some(leg.hip) {
                return Err(format!(
                    "FootIk legs[{i}].knee ({}) must be a direct child of hip ({}) (parent is {:?})",
                    leg.knee, leg.hip, skeleton.joints[leg.knee as usize].parent
                ));
            }
            if skeleton.joints[leg.ankle as usize].parent != Some(leg.knee) {
                return Err(format!(
                    "FootIk legs[{i}].ankle ({}) must be a direct child of knee ({}) (parent is {:?})",
                    leg.ankle, leg.knee, skeleton.joints[leg.ankle as usize].parent
                ));
            }
            if let Some(toe) = leg.toe {
                if skeleton.joints[toe as usize].parent != Some(leg.ankle) {
                    return Err(format!(
                        "FootIk legs[{i}].toe ({toe}) must be a direct child of ankle ({}) (parent is {:?})",
                        leg.ankle, skeleton.joints[toe as usize].parent
                    ));
                }
            }
            if !ankles.insert(leg.ankle) {
                return Err(format!(
                    "FootIk legs[{i}].ankle ({}) is already driven by another leg",
                    leg.ankle
                ));
            }
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FootIkFields {
    pelvis: u16,
    legs: Vec<FootIkLeg>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default = "default_max_lift")]
    max_lift: f32,
    #[serde(default = "default_max_drop")]
    max_drop: f32,
    #[serde(default = "default_probe_up")]
    probe_up: f32,
    #[serde(default = "default_probe_radius")]
    probe_radius: f32,
    #[serde(default = "default_max_foot_angle")]
    max_foot_angle: f32,
    #[serde(default = "default_pelvis_smooth")]
    pelvis_smooth: f32,
    #[serde(default = "default_air_fade")]
    air_fade: f32,
    #[serde(default)]
    airborne: bool,
    #[serde(default)]
    let_go: f32,
    #[serde(default)]
    left: Vec<Option<LegGround>>,
    #[serde(default)]
    pelvis_offset: Option<f32>,
}

impl TryFrom<FootIkFields> for FootIk {
    type Error = String;

    fn try_from(f: FootIkFields) -> Result<Self, String> {
        let ik = FootIk {
            pelvis: f.pelvis,
            legs: f.legs,
            body: f.body,
            max_lift: f.max_lift,
            max_drop: f.max_drop,
            probe_up: f.probe_up,
            probe_radius: f.probe_radius,
            max_foot_angle: f.max_foot_angle,
            pelvis_smooth: f.pelvis_smooth,
            air_fade: f.air_fade,
            airborne: f.airborne,
            let_go: f.let_go,
            left: f.left,
            pelvis_offset: f.pelvis_offset,
        };
        ik.validate()?;
        Ok(ik)
    }
}

fn default_max_lift() -> f32 {
    0.35
}
fn default_max_drop() -> f32 {
    0.35
}
fn default_probe_up() -> f32 {
    0.6
}
fn default_probe_radius() -> f32 {
    0.03
}
fn default_max_foot_angle() -> f32 {
    FRAC_PI_4
}
fn default_pelvis_smooth() -> f32 {
    0.06
}

fn default_air_fade() -> f32 {
    0.15
}
fn is_default_air_fade(value: &f32) -> bool {
    *value == default_air_fade()
}
fn is_zero(value: &f32) -> bool {
    *value == 0.0
}

/// Whether `ancestor` is `joint` or an ancestor of `joint` in `skeleton`.
fn is_ancestor(skeleton: &Skeleton, ancestor: u16, joint: u16) -> bool {
    let mut cur = Some(joint);
    while let Some(i) = cur {
        if i == ancestor {
            return true;
        }
        cur = skeleton.joints.get(i as usize).and_then(|j| j.parent);
    }
    false
}

/// Exponential ease matching `ThirdPersonCamera`'s smoothing (ADR-0090):
/// snaps within `1e-4` so a still character rests at a bit-identical pose.
fn ease(value: f32, target: f32, time: f32, dt: f32) -> f32 {
    if time <= 0.0 {
        return target;
    }
    let eased = target + (value - target) * (-dt / time).exp();
    if (eased - target).abs() < 1e-4 {
        target
    } else {
        eased
    }
}

/// Smooth plant weight in `[0, 1]` from sole height above rest.
fn plant_weight(foot_lift: f32) -> f32 {
    let t = ((foot_lift - PLANT_FADE_LOW) / (PLANT_FADE_HIGH - PLANT_FADE_LOW)).clamp(0.0, 1.0);
    1.0 - t * t * (3.0 - 2.0 * t)
}

/// Lift over its rest height (model metres) at which a toe or a heel
/// starts to leave the ground, and at which it has left it, for
/// [`planted_point`]: tighter than the sole's fade, since a foot that's
/// peeling off or coming down isn't what the body turns on.
const CONTACT_LOW: f32 = 0.01;
const CONTACT_HIGH: f32 = 0.04;

/// Where the figure stands in `model_matrices` (model space, before any
/// IK), for turning it about (ADR-0096): each leg's toe while that's
/// down, else its heel (the ankle), the legs weighted by how far down
/// they are, so the point moves smoothly from one foot to the next.
/// `None` with no foot down.
pub(crate) fn planted_point(
    skeleton: &Skeleton,
    model_matrices: &[Mat4],
    ik: &FootIk,
) -> Option<Vec3> {
    let rest_model = sampling::rest_model_poses(skeleton);
    let contact = |joint: u16| -> Option<(Vec3, f32)> {
        let at = model_matrices.get(joint as usize)?.w_axis.truncate();
        let lift = at.y - rest_model.get(joint as usize)?.w_axis.y;
        let t = ((lift - CONTACT_LOW) / (CONTACT_HIGH - CONTACT_LOW)).clamp(0.0, 1.0);
        Some((at, 1.0 - t * t * (3.0 - 2.0 * t)))
    };
    let mut sum = Vec3::ZERO;
    let mut total = 0.0;
    for leg in &ik.legs {
        let (toe, down) = leg.toe.and_then(contact).unwrap_or((Vec3::ZERO, 0.0));
        let (heel, heel_down) = contact(leg.ankle)?;
        let heel_down = heel_down * (1.0 - down);
        sum += toe * down + heel * heel_down;
        total += down + heel_down;
    }
    (total > 1e-3).then(|| sum / total)
}

/// Clamped shortest-arc rotation from `up` to `normal`, up to `max_angle`.
fn clamped_slope_rotation(up: Vec3, normal: Vec3, max_angle: f32) -> (Quat, f32) {
    let angle = up.angle_between(normal);
    if max_angle <= 0.0 || angle <= 1e-5 {
        return (Quat::IDENTITY, 0.0);
    }
    let clamped = angle.min(max_angle);
    let axis = up.cross(normal);
    if axis.length_squared() <= 1e-10 {
        return (Quat::IDENTITY, 0.0);
    }
    (Quat::from_axis_angle(axis.normalize(), clamped), clamped)
}

/// Translates `root` and every descendant of `root` in `model_matrices` by
/// `delta` (model space).
fn translate_subtree(skeleton: &Skeleton, model_matrices: &mut [Mat4], root: u16, delta: Vec3) {
    if delta == Vec3::ZERO {
        return;
    }
    let d = Vec4::new(delta.x, delta.y, delta.z, 0.0);
    for (idx, m) in model_matrices
        .iter_mut()
        .enumerate()
        .take(skeleton.joints.len())
        .skip(root as usize)
    {
        if is_ancestor(skeleton, root, idx as u16) {
            m.w_axis += d;
        }
    }
}

/// Applies rigid rotation `rot` about `pivot` (model space) to `root` and
/// every descendant of `root` in `model_matrices`.
fn rotate_subtree_about(
    skeleton: &Skeleton,
    model_matrices: &mut [Mat4],
    root: u16,
    pivot: Vec3,
    rot: Quat,
) {
    if rot.w.abs() >= 1.0 - 1e-7 {
        return;
    }
    let delta =
        Mat4::from_translation(pivot) * Mat4::from_quat(rot) * Mat4::from_translation(-pivot);
    for (idx, m) in model_matrices
        .iter_mut()
        .enumerate()
        .take(skeleton.joints.len())
        .skip(root as usize)
    {
        if is_ancestor(skeleton, root, idx as u16) {
            *m = delta * *m;
        }
    }
}

/// Extracts the normalized rotation of a model-space joint matrix.
fn matrix_rotation(m: Mat4) -> Quat {
    let (_, rot, _) = m.to_scale_rotation_translation();
    rot.normalize()
}

/// Analytically solves one 2-bone leg chain (`hip -> knee -> ankle`) in model
/// space so `ankle` reaches `target_ankle` (clamped to `[|L1-L2|+eps,
/// (L1+L2)*MAX_EXTENSION]`) while preserving the animation's natural knee bend
/// plane, then sets the ankle's orientation to `ankle_align * R_ankle_anim`.
pub(crate) fn solve_two_bone_leg(
    skeleton: &Skeleton,
    model_matrices: &mut [Mat4],
    rest_model: &[Mat4],
    leg: FootIkLeg,
    target_ankle: Vec3,
    ankle_align: Quat,
) {
    let hip = leg.hip as usize;
    let knee = leg.knee as usize;
    let ankle = leg.ankle as usize;

    let p_h = model_matrices[hip].w_axis.truncate();
    let p_k = model_matrices[knee].w_axis.truncate();
    let p_a = model_matrices[ankle].w_axis.truncate();
    let r_ankle_anim = matrix_rotation(model_matrices[ankle]);

    let a = (p_k - p_h).length();
    let b = (p_a - p_k).length();
    if a <= 1e-5 || b <= 1e-5 {
        return;
    }

    let v_ht = target_ankle - p_h;
    let c_raw = v_ht.length();
    if c_raw <= 1e-5 {
        return;
    }
    let dir_ht = v_ht / c_raw;
    let min_c = (a - b).abs() + 1e-3 * (a + b);
    let max_c = (a + b) * MAX_EXTENSION;
    if min_c >= max_c {
        return;
    }
    let c = c_raw.clamp(min_c, max_c);

    // Knee pole direction: prefer the current animated bend perpendicular to
    // the hip->ankle line; if the animated leg is nearly straight, fall back
    // to the rest pose's bend rotated into the current hip frame, and finally
    // model +Z.
    let v_hk = p_k - p_h;
    let v_ha_dir = (p_a - p_h).normalize_or_zero();
    let bend_anim = v_hk - v_ha_dir * v_hk.dot(v_ha_dir);
    let pole_hint = if bend_anim.length_squared() > (1e-3 * a) * (1e-3 * a) {
        bend_anim.normalize()
    } else {
        rest_pole_hint(rest_model, model_matrices[hip], leg)
    };

    let bend_proj = pole_hint - dir_ht * pole_hint.dot(dir_ht);
    let bend_dir = if bend_proj.length_squared() > 1e-8 {
        bend_proj.normalize()
    } else {
        let fallback = Vec3::Z - dir_ht * dir_ht.z;
        if fallback.length_squared() > 1e-8 {
            fallback.normalize()
        } else {
            dir_ht.any_orthonormal_vector()
        }
    };

    // Law of cosines in the (dir_ht, bend_dir) plane.
    let x = (a * a + c * c - b * b) / (2.0 * c);
    let y = (a * a - x * x).max(0.0).sqrt();
    let p_k_new = p_h + dir_ht * x + bend_dir * y;
    let p_a_new = p_h + dir_ht * c;

    // 1. Rotate hip (and descendants) so knee lands on p_k_new.
    let d_hip = Quat::from_rotation_arc((p_k - p_h) / a, (p_k_new - p_h) / a);
    rotate_subtree_about(skeleton, model_matrices, leg.hip, p_h, d_hip);

    // 2. Rotate knee (and descendants) so ankle lands on p_a_new.
    let p_a_mid = model_matrices[ankle].w_axis.truncate();
    let d_knee = Quat::from_rotation_arc(
        (p_a_mid - p_k_new).normalize_or_zero(),
        (p_a_new - p_k_new).normalize_or_zero(),
    );
    rotate_subtree_about(skeleton, model_matrices, leg.knee, p_k_new, d_knee);

    // 3. Restore animated ankle orientation tilted by `ankle_align`, rotating
    //    ankle and its descendants (such as `toe`) rigidly about `p_a_new`.
    let r_ankle_cur = matrix_rotation(model_matrices[ankle]);
    let r_ankle_want = (ankle_align * r_ankle_anim).normalize();
    let d_ankle = (r_ankle_want * r_ankle_cur.inverse()).normalize();
    rotate_subtree_about(skeleton, model_matrices, leg.ankle, p_a_new, d_ankle);
}

/// Computes the leg's bend direction from the rest pose, rotated from the rest
/// hip frame into the current posed hip frame.
fn rest_pole_hint(rest_model: &[Mat4], cur_hip: Mat4, leg: FootIkLeg) -> Vec3 {
    let rh = rest_model[leg.hip as usize].w_axis.truncate();
    let rk = rest_model[leg.knee as usize].w_axis.truncate();
    let ra = rest_model[leg.ankle as usize].w_axis.truncate();
    let v_hk = rk - rh;
    let v_ha_dir = (ra - rh).normalize_or_zero();
    let bend = v_hk - v_ha_dir * v_hk.dot(v_ha_dir);
    if bend.length_squared() <= 1e-8 {
        return Vec3::Z;
    }
    let rest_hip_rot = matrix_rotation(rest_model[leg.hip as usize]);
    let cur_hip_rot = matrix_rotation(cur_hip);
    let local_bend = rest_hip_rot.inverse() * bend.normalize();
    (cur_hip_rot * local_bend).normalize_or_zero()
}

/// Resolves `FootIk.body` (when set) to the unique physics body entity to
/// exclude from ground probes, or `ANIMATION_UNKNOWN_BODY` naming `entity`.
fn resolve_exclude_body(
    world: &hecs::World,
    physics: &PhysicsState,
    entity: hecs::Entity,
    body_name: Option<&str>,
) -> Result<Option<hecs::Entity>, SystemError> {
    let Some(name) = body_name else {
        return Ok(physics.has_body(entity).then_some(entity));
    };
    let mut found = None;
    let mut count = 0usize;
    for e in world.iter() {
        let id = e.entity();
        if entity_label(world, id) == name {
            found = Some(id);
            count += 1;
        }
    }
    let label = || entity_label(world, entity);
    let target = match (found, count) {
        (Some(id), 1) => id,
        (_, 0) => {
            let label = label();
            return Err(SystemError::new(
                "ANIMATION_UNKNOWN_BODY",
                format!("entity {label}'s FootIk names body '{name}', but no entity has that name"),
            )
            .with_entity(label));
        }
        _ => {
            let label = label();
            return Err(SystemError::new(
                "ANIMATION_UNKNOWN_BODY",
                format!(
                    "entity {label}'s FootIk names body '{name}', but more than one entity has \
                     that name"
                ),
            )
            .with_entity(label));
        }
    };
    if !physics.has_body(target) {
        let label = label();
        return Err(SystemError::new(
            "ANIMATION_UNKNOWN_BODY",
            format!(
                "entity {label}'s FootIk names body '{name}', but that entity has no physics body"
            ),
        )
        .with_entity(label));
    }
    Ok(Some(target))
}

struct LegProbe {
    leg: FootIkLeg,
    /// Pre-pelvis-shift animated ankle position in world space.
    ankle_world: Vec3,
    /// Hit ground normal in world space.
    ground_normal: Vec3,
    /// Desired vertical ankle shift in world space (clamped).
    delta_y: f32,
    /// Plant weight in `[0, 1]` for ankle slope tilt.
    w_plant: f32,
}

/// Applies [`FootIk`] to `model_matrices` in place and updates what it
/// keeps from tick to tick in `ik`. Validates `ik` against `skeleton` even when
/// no `PhysicsState` is present so misconfigured rigs fail loudly.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_foot_ik(
    world: &hecs::World,
    physics: Option<&PhysicsState>,
    entity: hecs::Entity,
    transform: Transform,
    skeleton: &Skeleton,
    model_matrices: &mut [Mat4],
    ik: &mut FootIk,
    dt: f32,
) -> Result<(), SystemError> {
    if let Err(reason) = ik.validate_against_skeleton(skeleton) {
        let label = entity_label(world, entity);
        return Err(SystemError::new(
            "ANIMATION_INVALID_FOOT_IK",
            format!("entity {label}'s FootIk is invalid: {reason}"),
        )
        .with_entity(label));
    }
    let Some(physics) = physics else {
        return Ok(());
    };
    let exclude = resolve_exclude_body(world, physics, entity, ik.body.as_deref())?;

    let scale_y = transform.scale.y.abs();
    if scale_y <= 1e-5 || !transform.position.is_finite() {
        return Ok(());
    }
    let m_entity = Mat4::from_scale_rotation_translation(
        transform.scale,
        transform.rotation,
        transform.position,
    );
    let m_inv = m_entity.inverse();
    if !m_inv.is_finite() {
        return Ok(());
    }

    // Off the ground, the legs let go of it, and take it up on landing
    // (ADR-0100).
    let toward = if ik.airborne { 1.0 } else { 0.0 };
    let step = if ik.air_fade > 0.0 {
        dt / ik.air_fade
    } else {
        1.0
    };
    ik.let_go += (toward - ik.let_go).clamp(-step, step);
    if !ik.airborne {
        ik.left.clear();
    }
    let hold = 1.0 - ik.let_go * ik.let_go * (3.0 - 2.0 * ik.let_go);

    let rest_model = sampling::rest_model_poses(skeleton);
    let origin_y = transform.position.y;
    let probe_up_w = ik.probe_up * scale_y;
    let max_lift_w = ik.max_lift * scale_y;
    let max_drop_w = ik.max_drop * scale_y;
    let probe_radius_w = (ik.probe_radius * scale_y).max(1e-3);
    // Cast far enough below `max_drop` to tell a cliff edge from walkable ground.
    let probe_dist_w = probe_up_w + max_drop_w + 0.35 * scale_y;

    let mut probes: Vec<Option<LegProbe>> = Vec::with_capacity(ik.legs.len());
    let mut highest_ground_rel = f32::NEG_INFINITY;

    for &leg in &ik.legs {
        let p_ankle_model = model_matrices[leg.ankle as usize].w_axis.truncate();
        let p_ankle_world = m_entity.transform_point3(p_ankle_model);
        if hold == 0.0 {
            break;
        }

        let probe_at = |x: f32, z: f32| -> Result<Option<(Vec3, Vec3)>, SystemError> {
            let start = Vec3::new(x, origin_y + probe_up_w, z);
            let hit = physics
                .cast_shape(
                    CastShape::Sphere {
                        radius: probe_radius_w,
                    },
                    start,
                    Quat::IDENTITY,
                    Vec3::NEG_Y,
                    probe_dist_w,
                    exclude,
                )
                .map_err(|e| SystemError::from(e.named(world, entity)))?;
            let Some(hit) = hit else {
                return Ok(None);
            };
            // Reject hits that started in penetration (overhang/ceiling) or
            // nearly vertical walls (`normal.y <= 0.1`).
            if hit.distance <= 1e-4 || hit.normal.y <= 0.1 {
                return Ok(None);
            }
            let n = hit.normal.normalize();
            let y = hit.point.y - ((x - hit.point.x) * n.x + (z - hit.point.z) * n.z) / n.y;
            Ok(Some((Vec3::new(x, y, z), n)))
        };

        let Some((g_ankle, n_ankle)) = probe_at(p_ankle_world.x, p_ankle_world.z)? else {
            probes.push(None);
            continue;
        };

        let (n, anim_sole_y, rest_sole_y) = if let Some(toe) = leg.toe {
            let p_toe_model = model_matrices[toe as usize].w_axis.truncate();
            let p_toe_world = m_entity.transform_point3(p_toe_model);
            let rest_ankle_y = rest_model[leg.ankle as usize].w_axis.y;
            let rest_toe_y = rest_model[toe as usize].w_axis.y;
            // Probe under the toe and one lateral shoe-width point to form a
            // continuous 3-point footprint plane `(g_ankle, g_toe, g_side)`.
            // Because ground heights are C0 continuous across heightfield
            // triangle edges (unlike per-triangle normals), the resulting foot
            // pitch and roll bridge ridges cleanly without single-tick normal
            // pops.
            let n_eff = match probe_at(p_toe_world.x, p_toe_world.z)? {
                Some((g_toe, _)) if (g_toe.y - g_ankle.y).abs() <= max_lift_w + max_drop_w => {
                    let fwd = g_toe - g_ankle;
                    let horiz_sq = fwd.x * fwd.x + fwd.z * fwd.z;
                    if horiz_sq > 1e-4 {
                        let horiz_len = horiz_sq.sqrt();
                        // Lateral probe 6 cm (half a shoe width) to the side of
                        // the foot's midpoint.
                        let side_x = -fwd.z / horiz_len;
                        let side_z = fwd.x / horiz_len;
                        let half_w = 0.06 * scale_y;
                        let sx = 0.5 * (g_ankle.x + g_toe.x) + side_x * half_w;
                        let sz = 0.5 * (g_ankle.z + g_toe.z) + side_z * half_w;
                        let side_vec = match probe_at(sx, sz)? {
                            Some((g_side, _))
                                if (g_side.y - g_ankle.y).abs() <= max_lift_w + max_drop_w =>
                            {
                                g_side - g_ankle
                            }
                            _ => Vec3::new(side_x * half_w, 0.0, side_z * half_w),
                        };
                        let cross = side_vec.cross(fwd);
                        if cross.length_squared() > 1e-8 {
                            let mut normal = cross.normalize();
                            if normal.y < 0.0 {
                                normal = -normal;
                            }
                            normal
                        } else {
                            n_ankle
                        }
                    } else {
                        n_ankle
                    }
                }
                _ => n_ankle,
            };
            (
                n_eff,
                p_ankle_model.y.min(p_toe_model.y),
                rest_ankle_y.min(rest_toe_y),
            )
        } else {
            (
                n_ankle,
                p_ankle_model.y,
                rest_model[leg.ankle as usize].w_axis.y,
            )
        };

        let ground_y = g_ankle.y;
        let rel_y = ground_y - origin_y;
        highest_ground_rel = highest_ground_rel.max(rel_y);

        // Foot hanging off a deep drop/cliff: don't yank the character down.
        if rel_y < -(max_drop_w + 0.25 * scale_y) {
            probes.push(None);
            continue;
        }

        let foot_lift = (anim_sole_y - rest_sole_y).max(0.0);
        let w_plant = plant_weight(foot_lift);
        let (_, clamped_angle) = clamped_slope_rotation(Vec3::Y, n, ik.max_foot_angle);
        let cos_tilt = clamped_angle.cos().max(0.5);
        let anim_ankle_h = (p_ankle_world.y - origin_y).clamp(0.0, 0.3 * scale_y);
        let slope_extra = anim_ankle_h * (1.0 / cos_tilt - 1.0) * w_plant;
        let delta_y = (rel_y + slope_extra).clamp(-max_drop_w, max_lift_w);

        probes.push(Some(LegProbe {
            leg,
            ankle_world: p_ankle_world,
            ground_normal: n,
            delta_y,
            w_plant,
        }));
    }
    if ik.airborne && ik.left.is_empty() {
        ik.left = probes
            .iter()
            .map(|p| {
                p.as_ref().map(|p| LegGround {
                    lift: p.delta_y,
                    normal: Vec3::Y.lerp(p.ground_normal, p.w_plant).normalize(),
                })
            })
            .collect();
    }
    if ik.airborne && hold > 0.0 {
        // What the ground was as it was left, from where the legs are now.
        probes = ik
            .legs
            .iter()
            .zip(&ik.left)
            .map(|(&leg, left)| {
                let ankle = model_matrices[leg.ankle as usize].w_axis.truncate();
                left.map(|left| LegProbe {
                    leg,
                    ankle_world: m_entity.transform_point3(ankle),
                    ground_normal: left.normal,
                    delta_y: left.lift,
                    w_plant: 1.0,
                })
            })
            .collect();
        highest_ground_rel = 0.0;
    }
    if hold < 1.0 {
        for probe in probes.iter_mut().flatten() {
            probe.delta_y *= hold;
            probe.w_plant *= hold;
        }
    }

    let airborne_limit = AIRBORNE_GAP.min(ik.max_drop.max(AIRBORNE_GAP)) * scale_y;
    let airborne = highest_ground_rel == f32::NEG_INFINITY || highest_ground_rel < -airborne_limit;

    let target_pelvis_model = if airborne {
        0.0
    } else {
        let min_delta_w = probes
            .iter()
            .flatten()
            .map(|p| p.delta_y)
            .fold(0.0_f32, f32::min);
        (min_delta_w.clamp(-max_drop_w, 0.0)) / scale_y
    };

    let mut pelvis_model = match ik.pelvis_offset {
        None => target_pelvis_model,
        Some(current) => ease(current, target_pelvis_model, ik.pelvis_smooth, dt),
    };

    // Never let pelvis smoothing lag above the height required for a grounded
    // leg to reach its target without over-extending past `MAX_EXTENSION`.
    if !airborne {
        let mut reach_ceiling = 0.0_f32;
        let mut has_reach_limit = false;
        for probe in probes.iter().flatten() {
            let p_h = model_matrices[probe.leg.hip as usize].w_axis.truncate();
            let p_k = model_matrices[probe.leg.knee as usize].w_axis.truncate();
            let p_a = model_matrices[probe.leg.ankle as usize].w_axis.truncate();
            let max_c = ((p_k - p_h).length() + (p_a - p_k).length()) * MAX_EXTENSION;
            let target_a =
                m_inv.transform_point3(probe.ankle_world + Vec3::new(0.0, probe.delta_y, 0.0));
            let horiz_sq = (target_a.x - p_h.x).powi(2) + (target_a.z - p_h.z).powi(2);
            let max_dy = (max_c * max_c - horiz_sq).max(0.0).sqrt();
            let needed = (target_a.y + max_dy - p_h.y).min(0.0);
            if !has_reach_limit || needed < reach_ceiling {
                reach_ceiling = needed;
                has_reach_limit = true;
            }
        }
        if has_reach_limit {
            pelvis_model = pelvis_model.min(reach_ceiling).max(-ik.max_drop);
        }
    }

    // 1. Shift pelvis (and every descendant: spine, upper body, both legs).
    let pelvis_world = pelvis_model * scale_y;
    if pelvis_world.abs() > 1e-6 {
        let pelvis_delta_model = m_inv.transform_vector3(Vec3::new(0.0, pelvis_world, 0.0));
        translate_subtree(skeleton, model_matrices, ik.pelvis, pelvis_delta_model);
    }

    ik.pelvis_offset = Some(pelvis_model);
    if airborne {
        return Ok(());
    }

    // 2. Solve each grounded leg's 2-bone chain and align its ankle.
    let inv_rot = transform.rotation.inverse();
    let up_model = (inv_rot * Vec3::Y).normalize_or_zero();
    for probe in probes.into_iter().flatten() {
        let normal_model = (inv_rot * probe.ground_normal).normalize_or_zero();
        let (q_slope, clamped_angle) =
            clamped_slope_rotation(up_model, normal_model, ik.max_foot_angle);
        let q_align = Quat::IDENTITY.slerp(q_slope, probe.w_plant);

        // Flat ground with zero shift and zero tilt: leave the leg untouched
        // (bit-identical to animation without FootIk).
        if probe.delta_y.abs() < 1e-6
            && pelvis_world.abs() < 1e-6
            && (probe.w_plant * clamped_angle) < 1e-6
        {
            continue;
        }
        let target_ankle_world = probe.ankle_world + Vec3::new(0.0, probe.delta_y, 0.0);
        let target_ankle_model = m_inv.transform_point3(target_ankle_world);
        solve_two_bone_leg(
            skeleton,
            model_matrices,
            &rest_model,
            probe.leg,
            target_ankle_model,
            q_align,
        );
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_assets::skeleton::{Joint, Trs};

    fn trs(t: [f32; 3]) -> Trs {
        Trs {
            translation: t,
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
        }
    }

    fn identity_mat() -> [[f32; 4]; 4] {
        Mat4::IDENTITY.to_cols_array_2d()
    }

    /// Minimal biped skeleton matching Rocketbox's topology:
    /// 0: root (0, 0, 0)
    /// 1: pelvis (0, 0.90, 0)
    /// 2: L hip (+0.10, 0.90, 0), 3: L knee (+0.10, 0.50, +0.02),
    /// 4: L ankle (+0.10, 0.10, 0), 5: L toe (+0.10, 0.00, +0.14)
    /// 6: R hip (-0.10, 0.90, 0), 7: R knee (-0.10, 0.50, +0.02),
    /// 8: R ankle (-0.10, 0.10, 0), 9: R toe (-0.10, 0.00, +0.14)
    fn biped_skeleton(knee_z_offset: f32) -> Skeleton {
        let j = |parent, t| Joint {
            name: None,
            parent,
            inverse_bind_matrix: identity_mat(),
            local_rest_transform: trs(t),
        };
        Skeleton {
            joints: vec![
                j(None, [0.0, 0.0, 0.0]),
                j(Some(0), [0.0, 0.90, 0.0]),
                j(Some(1), [0.10, 0.0, 0.0]),
                j(Some(2), [0.0, -0.40, knee_z_offset]),
                j(Some(3), [0.0, -0.40, -knee_z_offset]),
                j(Some(4), [0.0, -0.10, 0.14]),
                j(Some(1), [-0.10, 0.0, 0.0]),
                j(Some(6), [0.0, -0.40, knee_z_offset]),
                j(Some(7), [0.0, -0.40, -knee_z_offset]),
                j(Some(8), [0.0, -0.10, 0.14]),
            ],
        }
    }

    fn left_leg() -> FootIkLeg {
        FootIkLeg {
            hip: 2,
            knee: 3,
            ankle: 4,
            toe: Some(5),
        }
    }

    fn right_leg() -> FootIkLeg {
        FootIkLeg {
            hip: 6,
            knee: 7,
            ankle: 8,
            toe: Some(9),
        }
    }

    /// The figure stands on the toe that's down, on a heel with its toe
    /// up, between two feet both down, and on nothing with both up.
    #[test]
    fn the_planted_point_is_the_foot_thats_down() {
        let skeleton = biped_skeleton(0.02);
        let ik = FootIk::new(1, vec![left_leg(), right_leg()]);
        let standing = sampling::rest_model_poses(&skeleton);
        let lifted = |joints: &[usize]| {
            let mut pose = standing.clone();
            for &j in joints {
                pose[j].w_axis.y += 0.1;
            }
            planted_point(&skeleton, &pose, &ik)
        };
        let near = |p: Option<Vec3>, x: f32, z: f32| {
            let p = p.unwrap();
            assert!((p.x - x).abs() < 1e-5 && (p.z - z).abs() < 1e-5, "{p}");
        };
        near(lifted(&[]), 0.0, 0.14);
        near(lifted(&[8, 9]), 0.10, 0.14);
        near(lifted(&[4, 5]), -0.10, 0.14);
        near(lifted(&[5, 8, 9]), 0.10, 0.0);
        assert_eq!(lifted(&[4, 5, 8, 9]), None);
    }

    #[test]
    fn two_bone_ik_reaches_target_preserves_bone_lengths_and_bends_forward() {
        let skeleton = biped_skeleton(0.02);
        let rest = sampling::rest_model_poses(&skeleton);
        let mut posed = rest.clone();
        let leg = left_leg();

        let p_h = posed[2].w_axis.truncate();
        let l1 = (posed[3].w_axis.truncate() - p_h).length();
        let l2 = (posed[4].w_axis.truncate() - posed[3].w_axis.truncate()).length();

        // Lift the ankle by +15 cm (e.g. stepping onto an uphill slope).
        let target = posed[4].w_axis.truncate() + Vec3::new(0.0, 0.15, 0.0);
        solve_two_bone_leg(&skeleton, &mut posed, &rest, leg, target, Quat::IDENTITY);

        let h_after = posed[2].w_axis.truncate();
        let k_after = posed[3].w_axis.truncate();
        let a_after = posed[4].w_axis.truncate();
        let toe_after = posed[5].w_axis.truncate();

        assert!((h_after - p_h).length() < 1e-5, "hip moved: {h_after}");
        assert!(
            (a_after - target).length() < 1e-4,
            "ankle missed target: {a_after} vs {target}"
        );
        assert!(
            ((k_after - h_after).length() - l1).abs() < 1e-4,
            "thigh length drifted"
        );
        assert!(
            ((a_after - k_after).length() - l2).abs() < 1e-4,
            "shin length drifted"
        );
        assert!(
            k_after.z > 0.15,
            "knee should bend forward (+Z), got {k_after}"
        );
        // Ankle orientation stayed flat (same toe offset from ankle).
        let toe_rel = toe_after - a_after;
        assert!(
            (toe_rel - Vec3::new(0.0, -0.10, 0.14)).length() < 1e-4,
            "toe offset drifted: {toe_rel}"
        );
    }

    #[test]
    fn straight_leg_uses_rest_bend_or_forward_fallback_without_flipping() {
        // Perfectly straight leg in the current pose, slight forward bend in rest.
        let rest_skel = biped_skeleton(0.02);
        let rest = sampling::rest_model_poses(&rest_skel);
        let straight_skel = biped_skeleton(0.0);
        let mut posed = sampling::rest_model_poses(&straight_skel);
        let target = posed[4].w_axis.truncate() + Vec3::new(0.0, 0.12, 0.0);

        solve_two_bone_leg(
            &rest_skel,
            &mut posed,
            &rest,
            left_leg(),
            target,
            Quat::IDENTITY,
        );
        let k_after = posed[3].w_axis.truncate();
        let a_after = posed[4].w_axis.truncate();
        assert!((a_after - target).length() < 1e-4);
        assert!(k_after.z > 0.10, "straight leg flipped knee: {k_after}");
    }

    #[test]
    fn over_extended_target_clamps_to_max_reach_without_nans() {
        let skeleton = biped_skeleton(0.02);
        let rest = sampling::rest_model_poses(&skeleton);
        let mut posed = rest.clone();
        let p_h = posed[2].w_axis.truncate();
        let l1 = (posed[3].w_axis.truncate() - p_h).length();
        let l2 = (posed[4].w_axis.truncate() - posed[3].w_axis.truncate()).length();

        // Target 50 cm beyond full extension.
        let target = p_h + Vec3::new(0.0, -(l1 + l2 + 0.5), 0.0);
        solve_two_bone_leg(
            &skeleton,
            &mut posed,
            &rest,
            left_leg(),
            target,
            Quat::IDENTITY,
        );

        let a_after = posed[4].w_axis.truncate();
        assert!(a_after.is_finite());
        let dist = (a_after - p_h).length();
        assert!(
            (dist - (l1 + l2) * MAX_EXTENSION).abs() < 1e-3,
            "expected clamped reach, got {dist} vs {}",
            (l1 + l2) * MAX_EXTENSION
        );
    }

    #[test]
    fn ankle_slope_alignment_plants_both_heel_and_toe_on_28_percent_slope() {
        let skeleton = biped_skeleton(0.02);
        let rest = sampling::rest_model_poses(&skeleton);
        let mut posed = rest.clone();

        // 28% uphill slope facing +Z: y_ground(z) = 0.28 * z, normal = (0, 1, -0.28).normalize()
        let slope = 0.28_f32;
        let normal = Vec3::new(0.0, 1.0, -slope).normalize();
        let (q_slope, angle) = clamped_slope_rotation(Vec3::Y, normal, FRAC_PI_4);
        let h_ankle = posed[4].w_axis.y; // 0.10 m
        let g_ankle = slope * posed[4].w_axis.z; // 0.0
        let target_ankle = Vec3::new(
            posed[4].w_axis.x,
            g_ankle + h_ankle / angle.cos(),
            posed[4].w_axis.z,
        );

        solve_two_bone_leg(
            &skeleton,
            &mut posed,
            &rest,
            left_leg(),
            target_ankle,
            q_slope,
        );

        let a = posed[4].w_axis.truncate();
        let toe = posed[5].w_axis.truncate();
        // Perpendicular distance of toe to slope plane y = slope * z must be 0.
        let toe_perp = (toe - Vec3::new(0.0, slope * toe.z, toe.z)).dot(normal);
        assert!(
            toe_perp.abs() < 1e-4,
            "toe should sit flush on 28% slope (perp={toe_perp:.5}, toe={toe}, ankle={a})"
        );
    }

    #[test]
    fn foot_ik_round_trips_and_validates_fields_and_topology() {
        let ik: FootIk = serde_json::from_value(serde_json::json!({
            "pelvis": 1,
            "legs": [
                { "hip": 2, "knee": 3, "ankle": 4, "toe": 5 },
                { "hip": 6, "knee": 7, "ankle": 8, "toe": 9 }
            ],
            "body": "player"
        }))
        .unwrap();
        assert_eq!(ik.pelvis, 1);
        assert_eq!(ik.legs.len(), 2);
        assert_eq!(ik.body.as_deref(), Some("player"));
        let skeleton = biped_skeleton(0.02);
        assert!(ik.validate_against_skeleton(&skeleton).is_ok());

        let again: FootIk = serde_json::from_value(serde_json::to_value(&ik).unwrap()).unwrap();
        assert_eq!(again, ik);

        // Reject bad fields.
        for bad in [
            serde_json::json!({ "pelvis": 1, "legs": [] }),
            serde_json::json!({ "pelvis": 1, "legs": [{"hip": 2, "knee": 3, "ankle": 4}], "body": "" }),
            serde_json::json!({ "pelvis": 1, "legs": [{"hip": 2, "knee": 3, "ankle": 4}], "max_lift": -0.1 }),
            serde_json::json!({ "pelvis": 1, "legs": [{"hip": 2, "knee": 3, "ankle": 4}], "probe_radius": 0.0 }),
            serde_json::json!({ "pelvis": 1, "legs": [{"hip": 2, "knee": 3, "ankle": 4}], "max_foot_angle": 2.0 }),
            serde_json::json!({ "pelvis": 1, "legs": [{"hip": 2, "knee": 3, "ankle": 4}], "extra": 1 }),
        ] {
            assert!(
                serde_json::from_value::<FootIk>(bad.clone()).is_err(),
                "{bad}"
            );
        }

        // Reject broken topology against skeleton.
        let bad_pelvis = FootIk::new(2, vec![left_leg(), right_leg()]); // 2 is L hip, not ancestor of R hip
        assert!(bad_pelvis.validate_against_skeleton(&skeleton).is_err());

        let bad_chain = FootIk::new(
            1,
            vec![FootIkLeg {
                hip: 2,
                knee: 4, // child of 3, not 2
                ankle: 5,
                toe: None,
            }],
        );
        assert!(bad_chain.validate_against_skeleton(&skeleton).is_err());

        let dup_ankle = FootIk::new(1, vec![left_leg(), left_leg()]);
        assert!(dup_ankle.validate_against_skeleton(&skeleton).is_err());
    }
}
