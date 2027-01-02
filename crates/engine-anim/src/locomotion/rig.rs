//! Data-driven N-legged locomotion rig component (`LeggedLocomotion`) and
//! per-leg configuration/runtime state.

use std::collections::HashSet;
use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI};

use engine_assets::skeleton::Skeleton;
use glam::{Quat, Vec2, Vec3};
use serde::{Deserialize, Serialize};

use crate::ik::{is_ancestor, JointRef};
use crate::locomotion::gait::GaitSchedule;
use crate::locomotion::suspension::{SuspensionConfig, SuspensionRuntime};

/// Which local axis the unturned rig faces in its rest pose.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModelForward {
    /// `-Z` forward (`+X` right, `+Y` up) — matches *Apex Lost* drones & cameras.
    #[serde(rename = "-z")]
    MinusZ,
    /// `+Z` forward (`-X` right, `+Y` up) — glTF standard & `games/hiker`.
    #[default]
    #[serde(rename = "+z")]
    PlusZ,
}

impl ModelForward {
    pub fn forward(self) -> Vec3 {
        match self {
            ModelForward::MinusZ => Vec3::NEG_Z,
            ModelForward::PlusZ => Vec3::Z,
        }
    }

    pub fn right(self) -> Vec3 {
        match self {
            ModelForward::MinusZ => Vec3::X,
            ModelForward::PlusZ => Vec3::NEG_X,
        }
    }
}

/// How [`LeggedLocomotion`] applies solved joint poses to the scene.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RigBackend {
    /// Primary mode: mutates skeleton `model_matrices` directly inside
    /// `animation_step` (produces `JointPalette` & propagates `PosedBy`).
    #[default]
    Skinned,
    /// Rigid-node hierarchy mode: each `JointRef::Name` names a `ChildOf`
    /// entity (resolved as `<prefix>/<name>` or exact scene name) whose
    /// `ChildOf.offset` is updated every tick.
    ArticulatedNodes,
}

/// One joint entry inside [`LegChain::MultiBone`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MultiBoneJoint {
    pub joint: JointRef,
    /// Optional maximum angular cone deviation from parent segment (radians).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_cone_angle: Option<f32>,
}

/// Kinematic chain topology for a single leg.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum LegChain {
    /// 2-bone leg: 3-DOF ball hip (`upper`) + 1-DOF knee (`lower`) -> `foot`.
    TwoBone {
        upper: JointRef,
        lower: JointRef,
        foot: JointRef,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        toe: Option<JointRef>,
    },
    /// 3-DOF robotics leg: 1-DOF hip abduction/yaw actuator (`hip`) + planar
    /// 2-bone chain (`upper -> lower -> foot`). Matches Spot quadrupeds
    /// (`hip_axis = [0, 0, 1]` roll) and hexapods/arachnids (`hip_axis = [0, 1, 0]` yaw).
    AbductTwoBone {
        hip: JointRef,
        #[serde(default = "default_hip_axis")]
        hip_axis: Vec3,
        upper: JointRef,
        lower: JointRef,
        foot: JointRef,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        toe: Option<JointRef>,
    },
    /// Generalized $K$-segment chain ($K \ge 2$): 3-bone digitigrade, 4+
    /// segment arachnids, etc., solved with constrained pole-guided FABRIK.
    MultiBone {
        joints: Vec<MultiBoneJoint>,
        foot: JointRef,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        toe: Option<JointRef>,
    },
}

fn default_hip_axis() -> Vec3 {
    Vec3::Z
}

impl LegChain {
    pub fn foot(&self) -> &JointRef {
        match self {
            LegChain::TwoBone { foot, .. }
            | LegChain::AbductTwoBone { foot, .. }
            | LegChain::MultiBone { foot, .. } => foot,
        }
    }

    pub fn root(&self) -> Option<&JointRef> {
        match self {
            LegChain::TwoBone { upper, .. } => Some(upper),
            LegChain::AbductTwoBone { hip, .. } => Some(hip),
            LegChain::MultiBone { joints, .. } => joints.first().map(|j| &j.joint),
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        match self {
            LegChain::TwoBone {
                upper,
                lower,
                foot,
                toe,
            } => {
                upper.validate()?;
                lower.validate()?;
                foot.validate()?;
                if let Some(t) = toe {
                    t.validate()?;
                }
            }
            LegChain::AbductTwoBone {
                hip,
                hip_axis,
                upper,
                lower,
                foot,
                toe,
            } => {
                hip.validate()?;
                if !(hip_axis.is_finite() && hip_axis.length_squared() > 1e-8) {
                    return Err(format!(
                        "hip_axis must be finite and non-zero (got {hip_axis})"
                    ));
                }
                upper.validate()?;
                lower.validate()?;
                foot.validate()?;
                if let Some(t) = toe {
                    t.validate()?;
                }
            }
            LegChain::MultiBone { joints, foot, toe } => {
                if joints.len() < 2 {
                    return Err(format!(
                        "MultiBone chain requires at least 2 joints before foot (got {})",
                        joints.len()
                    ));
                }
                for j in joints {
                    j.joint.validate()?;
                    if let Some(cone) = j.max_cone_angle {
                        if !(cone.is_finite() && cone > 0.0 && cone <= PI) {
                            return Err(format!(
                                "MultiBone max_cone_angle must be in (0, pi] (got {cone})"
                            ));
                        }
                    }
                }
                foot.validate()?;
                if let Some(t) = toe {
                    t.validate()?;
                }
            }
        }
        Ok(())
    }
}

/// Per-leg joint angle and soft reach-clamping limits.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LegLimits {
    /// Minimum/maximum hip abduction or coxa yaw angle (radians).
    pub hip_range: [f32; 2],
    /// Minimum/maximum interior knee angle (radians).
    pub knee_range: [f32; 2],
    /// Maximum reach fraction of total segment length (default `0.995`).
    pub max_extension: f32,
    /// Soft hyperbolic-tangent compression onset as fraction of max_extension.
    pub soft_start: f32,
    /// Maximum foot tilt to match ground normal (radians in `[0, pi/2)`).
    pub max_foot_angle: f32,
}

impl Default for LegLimits {
    fn default() -> Self {
        Self {
            hip_range: [-0.85, 0.85],
            knee_range: [0.18, PI - 0.08],
            max_extension: 0.995,
            soft_start: 0.92,
            max_foot_angle: FRAC_PI_4,
        }
    }
}

impl LegLimits {
    pub fn validate(&self) -> Result<(), String> {
        let [h0, h1] = self.hip_range;
        if !(h0.is_finite() && h1.is_finite() && h0 <= h1) {
            return Err(format!(
                "hip_range must satisfy min <= max (got [{h0}, {h1}])"
            ));
        }
        let [k0, k1] = self.knee_range;
        if !(k0.is_finite() && k1.is_finite() && k0 > 0.0 && k0 < k1 && k1 < PI) {
            return Err(format!(
                "knee_range must satisfy 0 < min < max < pi (got [{k0}, {k1}])"
            ));
        }
        if !(self.max_extension.is_finite() && (0.5..=1.0).contains(&self.max_extension)) {
            return Err(format!(
                "max_extension must be in [0.5, 1.0] (got {})",
                self.max_extension
            ));
        }
        if !(self.soft_start.is_finite() && (0.5..=1.0).contains(&self.soft_start)) {
            return Err(format!(
                "soft_start must be in [0.5, 1.0] (got {})",
                self.soft_start
            ));
        }
        if !(self.max_foot_angle.is_finite()
            && self.max_foot_angle >= 0.0
            && self.max_foot_angle < FRAC_PI_2)
        {
            return Err(format!(
                "max_foot_angle must be in [0, pi/2) (got {})",
                self.max_foot_angle
            ));
        }
        Ok(())
    }
}

/// Visual/kinematic behavior of a disabled leg.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisabledLegMode {
    /// Tucks broken leg upward beneath its hip.
    #[default]
    Fold,
    /// Trails loosely behind its hip, scraping near the ground.
    Drag,
    /// Scales the leg's joint subtree to zero (hiding a skinned limb while the
    /// game spawns a dynamic physics debris copy).
    Detached,
}

/// Runtime combat health state of a single leg.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum LegState {
    #[default]
    Healthy,
    /// Crippled actuator: slower swing and stiffer limping cadence.
    Damaged {
        #[serde(default = "default_damaged_speed")]
        speed_scale: f32,
        #[serde(default = "default_damaged_stiffness")]
        stiffness: f32,
    },
    /// Non-load-bearing leg excluded from support checks & stepping.
    Disabled {
        #[serde(default)]
        mode: DisabledLegMode,
    },
}

fn default_damaged_speed() -> f32 {
    0.65
}
fn default_damaged_stiffness() -> f32 {
    0.6
}

impl LegState {
    pub fn is_active(self) -> bool {
        !matches!(self, LegState::Disabled { .. })
    }

    pub fn swing_speed_scale(self) -> f32 {
        match self {
            LegState::Healthy => 1.0,
            LegState::Damaged { speed_scale, .. } => speed_scale.clamp(0.25, 1.5),
            LegState::Disabled { .. } => 0.0,
        }
    }
}

/// Definition of one leg in [`LeggedLocomotion`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LegDef {
    /// Unique identifier (`"fl"`, `"fr"`, `"bl"`, `"br"`, `"ml"`, ...).
    pub id: String,
    pub chain: LegChain,
    /// Preferred knee/elbow bend direction in chassis-local space (optional if
    /// rest pose has a clear non-colinear bend >= 2 deg).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pole: Option<Vec3>,
    /// Optional override for neutral stance foot offset in chassis-local XZ
    /// (metres). Extracted automatically from rest pose when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_offset: Option<Vec2>,
    /// Vertical distance from `foot` joint to bottom of foot pad (metres).
    /// Extracted automatically from rest pose `foot.y` when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sole_offset: Option<f32>,
    #[serde(default)]
    pub limits: LegLimits,
    #[serde(default)]
    pub state: LegState,
}

impl LegDef {
    pub fn validate(&self) -> Result<(), String> {
        if self.id.is_empty() {
            return Err("leg id is empty".to_string());
        }
        self.chain.validate()?;
        if let Some(p) = self.pole {
            if !(p.is_finite() && p.length_squared() > 1e-8) {
                return Err(format!(
                    "leg '{}' pole must be finite and non-zero",
                    self.id
                ));
            }
        }
        if let Some(h) = self.home_offset {
            if !h.is_finite() {
                return Err(format!("leg '{}' home_offset must be finite", self.id));
            }
        }
        if let Some(s) = self.sole_offset {
            if !(s.is_finite() && s >= 0.0) {
                return Err(format!(
                    "leg '{}' sole_offset must be finite and non-negative",
                    self.id
                ));
            }
        }
        self.limits
            .validate()
            .map_err(|why| format!("leg '{}': {why}", self.id))?;
        Ok(())
    }
}

/// Terrain probing and stair/slope clearance settings.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GroundingConfig {
    /// Height above entity origin where downward foot probes start (metres).
    pub probe_up: f32,
    /// Maximum depth below entity origin considered walkable ground (metres).
    pub max_drop: f32,
    /// Maximum lift above entity origin considered walkable ground (metres).
    pub max_lift: f32,
    /// Sphere-cast probe radius (metres; avoids heightfield seam cracks).
    pub probe_radius: f32,
    /// Steepest walkable surface angle from horizontal (radians).
    pub max_walkable_slope: f32,
    /// Minimum horizontal foot error (metres) to trigger a scheduled gait step.
    pub step_threshold: f32,
    /// Horizontal foot error (metres) at idle that triggers a resettling step.
    pub idle_settle_threshold: f32,
    /// Emergency horizontal displacement fraction of leg reach forcing immediate step.
    pub emergency_stretch_ratio: f32,
    /// Minimum time a foot must stay planted before lifting again (seconds).
    pub min_stance_time: f32,
    /// Foot tuck offset (metres, model space) while airborne.
    pub air_tuck: Vec3,
    /// If all ground probes miss below `-airborne_gap`, treat rig as airborne.
    pub airborne_gap: f32,
}

impl Default for GroundingConfig {
    fn default() -> Self {
        Self {
            probe_up: 0.9,
            max_drop: 0.75,
            max_lift: 0.65,
            probe_radius: 0.035,
            max_walkable_slope: 1.05, // ~60 deg
            step_threshold: 0.045,
            idle_settle_threshold: 0.055,
            emergency_stretch_ratio: 0.48,
            min_stance_time: 0.055,
            air_tuck: Vec3::new(0.0, 0.14, 0.0),
            airborne_gap: 0.25,
        }
    }
}

impl GroundingConfig {
    pub fn validate(&self) -> Result<(), String> {
        for (name, v) in [
            ("probe_up", self.probe_up),
            ("probe_radius", self.probe_radius),
            ("airborne_gap", self.airborne_gap),
        ] {
            if !(v.is_finite() && v > 0.0) {
                return Err(format!(
                    "GroundingConfig {name} must be finite and positive (got {v})"
                ));
            }
        }
        for (name, v) in [
            ("max_drop", self.max_drop),
            ("max_lift", self.max_lift),
            ("step_threshold", self.step_threshold),
            ("idle_settle_threshold", self.idle_settle_threshold),
            ("emergency_stretch_ratio", self.emergency_stretch_ratio),
            ("min_stance_time", self.min_stance_time),
        ] {
            if !(v.is_finite() && v >= 0.0) {
                return Err(format!(
                    "GroundingConfig {name} must be finite and non-negative (got {v})"
                ));
            }
        }
        if !(self.max_walkable_slope.is_finite()
            && self.max_walkable_slope > 0.0
            && self.max_walkable_slope < FRAC_PI_2)
        {
            return Err(format!(
                "GroundingConfig max_walkable_slope must be in (0, pi/2) (got {})",
                self.max_walkable_slope
            ));
        }
        if !self.air_tuck.is_finite() {
            return Err("GroundingConfig air_tuck must be finite".to_string());
        }
        Ok(())
    }
}

/// Overall physical stability state reported by [`LeggedLocomotion`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StabilityStatus {
    #[default]
    Stable,
    Limping,
    Collapsed,
}

/// Per-leg deterministic runtime stepping state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LegRuntime {
    /// Current world-space foot contact/end-effector position.
    pub foot_world: Vec3,
    /// Current ground normal under this foot (world space).
    pub foot_normal: Vec3,
    /// Whether this foot is currently swinging through the air.
    pub swinging: bool,
    /// Normalized swing progress in `[0, 1]`.
    pub swing_progress: f32,
    /// Duration of the active swing (seconds).
    pub swing_duration: f32,
    /// World-space liftoff position of active swing.
    pub swing_start: Vec3,
    /// World-space landing target of active swing.
    pub swing_target: Vec3,
    /// Peak world Y of the swing arc (incorporating midpoint obstacle clearance).
    pub swing_apex_y: f32,
    /// Current blended phase offset `[0, 1)`.
    pub active_phase: f32,
    /// Seconds spent continuously grounded since last touchdown.
    pub stance_time: f32,
    /// Whether this leg's world foot position has been initialized.
    pub initialized: bool,
}

impl Default for LegRuntime {
    fn default() -> Self {
        Self {
            foot_world: Vec3::ZERO,
            foot_normal: Vec3::Y,
            swinging: false,
            swing_progress: 0.0,
            swing_duration: 0.25,
            swing_start: Vec3::ZERO,
            swing_target: Vec3::ZERO,
            swing_apex_y: 0.0,
            active_phase: 0.0,
            stance_time: 1.0,
            initialized: false,
        }
    }
}

/// Deterministic runtime state of [`LeggedLocomotion`] (dumped in `inspect`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LocomotionRuntime {
    pub initialized: bool,
    pub cycle_phase: f32,
    pub gait_index: usize,
    pub active_duty_factor: f32,
    pub active_step_height: f32,
    pub active_body_bob: f32,
    pub prev_position: Vec3,
    pub prev_rotation: Quat,
    pub filtered_velocity: Vec3,
    pub filtered_yaw_rate: f32,
    pub filtered_accel: Vec3,
    pub airborne: bool,
    pub fall_speed: f32,
    pub stability: StabilityStatus,
    /// Recommended max-speed multiplier in `[0, 1]` for game AI when limping.
    pub speed_scale: f32,
    pub suspension: SuspensionRuntime,
    pub legs: Vec<LegRuntime>,
}

/// General N-legged procedural locomotion component.
///
/// Placed on a skinned robot's `Animator` entity (with `RigBackend::Skinned`,
/// the default) or on the root entity of an articulated `ChildOf` hierarchy
/// (`RigBackend::ArticulatedNodes`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "LeggedLocomotionFields")]
pub struct LeggedLocomotion {
    pub chassis: JointRef,
    pub legs: Vec<LegDef>,
    #[serde(default)]
    pub backend: RigBackend,
    #[serde(default)]
    pub model_forward: ModelForward,
    /// Optional physics body entity to exclude from ground probes (by name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// Collision-group bitmask for walkable ground probes (`QueryFilter::mask`).
    #[serde(default = "default_ground_mask")]
    pub ground_mask: u32,
    #[serde(default)]
    pub gaits: GaitSchedule,
    #[serde(default)]
    pub suspension: SuspensionConfig,
    #[serde(default)]
    pub grounding: GroundingConfig,
    /// Minimum active legs required to stay standing before entering
    /// `StabilityStatus::Collapsed` (auto-derived from `legs.len()` if `None`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_viable_legs: Option<usize>,
    #[serde(default)]
    pub runtime: LocomotionRuntime,
}

fn default_ground_mask() -> u32 {
    u32::MAX
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LeggedLocomotionFields {
    chassis: JointRef,
    legs: Vec<LegDef>,
    #[serde(default)]
    backend: RigBackend,
    #[serde(default)]
    model_forward: ModelForward,
    #[serde(default)]
    body: Option<String>,
    #[serde(default = "default_ground_mask")]
    ground_mask: u32,
    #[serde(default)]
    gaits: GaitSchedule,
    #[serde(default)]
    suspension: SuspensionConfig,
    #[serde(default)]
    grounding: GroundingConfig,
    #[serde(default)]
    min_viable_legs: Option<usize>,
    #[serde(default)]
    runtime: LocomotionRuntime,
}

impl TryFrom<LeggedLocomotionFields> for LeggedLocomotion {
    type Error = String;

    fn try_from(f: LeggedLocomotionFields) -> Result<Self, String> {
        let loco = Self {
            chassis: f.chassis,
            legs: f.legs,
            backend: f.backend,
            model_forward: f.model_forward,
            body: f.body,
            ground_mask: f.ground_mask,
            gaits: f.gaits,
            suspension: f.suspension,
            grounding: f.grounding,
            min_viable_legs: f.min_viable_legs,
            runtime: f.runtime,
        };
        loco.validate()?;
        Ok(loco)
    }
}

impl LeggedLocomotion {
    pub fn new(chassis: impl Into<JointRef>, legs: Vec<LegDef>) -> Self {
        Self {
            chassis: chassis.into(),
            legs,
            backend: RigBackend::Skinned,
            model_forward: ModelForward::PlusZ,
            body: None,
            ground_mask: u32::MAX,
            gaits: GaitSchedule::default(),
            suspension: SuspensionConfig::default(),
            grounding: GroundingConfig::default(),
            min_viable_legs: None,
            runtime: LocomotionRuntime::default(),
        }
    }

    /// Updates a leg's combat state by its `id`. Returns `true` if found.
    pub fn set_leg_state(&mut self, leg_id: &str, state: LegState) -> bool {
        if let Some(leg) = self.legs.iter_mut().find(|l| l.id == leg_id) {
            leg.state = state;
            true
        } else {
            false
        }
    }

    /// Minimum healthy/damaged legs required before collapse.
    pub fn effective_min_viable_legs(&self) -> usize {
        self.min_viable_legs.unwrap_or(match self.legs.len() {
            0..=2 => 1,
            3..=4 => 2,
            _ => 3,
        })
    }

    pub fn validate(&self) -> Result<(), String> {
        self.chassis
            .validate()
            .map_err(|why| format!("LeggedLocomotion chassis: {why}"))?;
        if self.legs.is_empty() {
            return Err("LeggedLocomotion legs must have at least 1 leg".to_string());
        }
        if self.body.as_deref() == Some("") {
            return Err("LeggedLocomotion body must name an entity (or be left out)".to_string());
        }
        let mut ids = HashSet::new();
        for (i, leg) in self.legs.iter().enumerate() {
            leg.validate()
                .map_err(|why| format!("LeggedLocomotion legs[{i}]: {why}"))?;
            if !ids.insert(leg.id.as_str()) {
                return Err(format!(
                    "LeggedLocomotion legs[{i}] duplicates leg id '{}'",
                    leg.id
                ));
            }
        }
        self.gaits
            .validate()
            .map_err(|why| format!("LeggedLocomotion gaits: {why}"))?;
        self.suspension
            .validate()
            .map_err(|why| format!("LeggedLocomotion suspension: {why}"))?;
        self.grounding
            .validate()
            .map_err(|why| format!("LeggedLocomotion grounding: {why}"))?;
        Ok(())
    }

    /// Resolves and validates every joint index and parent-child link against
    /// `skeleton` (used by `RigBackend::Skinned`).
    pub fn resolve_skeleton(&self, skeleton: &Skeleton) -> Result<ResolvedRig, String> {
        self.validate()?;
        let chassis = self
            .chassis
            .resolve(skeleton)
            .map_err(|why| format!("chassis: {why}"))?;
        let mut feet = HashSet::new();
        let mut resolved_legs = Vec::with_capacity(self.legs.len());

        for (i, leg) in self.legs.iter().enumerate() {
            let chain = match &leg.chain {
                LegChain::TwoBone {
                    upper,
                    lower,
                    foot,
                    toe,
                } => {
                    let u = upper
                        .resolve(skeleton)
                        .map_err(|w| format!("legs[{i}].upper: {w}"))?;
                    let l = lower
                        .resolve(skeleton)
                        .map_err(|w| format!("legs[{i}].lower: {w}"))?;
                    let f = foot
                        .resolve(skeleton)
                        .map_err(|w| format!("legs[{i}].foot: {w}"))?;
                    let t = toe
                        .as_ref()
                        .map(|t| {
                            t.resolve(skeleton)
                                .map_err(|w| format!("legs[{i}].toe: {w}"))
                        })
                        .transpose()?;
                    if !is_ancestor(skeleton, chassis, u) {
                        return Err(format!(
                            "chassis ({chassis}) is not an ancestor of legs[{i}].upper ({u})"
                        ));
                    }
                    if !is_ancestor(skeleton, u, l) || u == l {
                        return Err(format!(
                            "legs[{i}].lower ({l}) must be a descendant of upper ({u})"
                        ));
                    }
                    if !is_ancestor(skeleton, l, f) || l == f {
                        return Err(format!(
                            "legs[{i}].foot ({f}) must be a descendant of lower ({l})"
                        ));
                    }
                    if let Some(t) = t {
                        if !is_ancestor(skeleton, f, t) || f == t {
                            return Err(format!(
                                "legs[{i}].toe ({t}) must be a descendant of foot ({f})"
                            ));
                        }
                    }
                    ResolvedChain::TwoBone {
                        upper: u,
                        lower: l,
                        foot: f,
                        toe: t,
                    }
                }
                LegChain::AbductTwoBone {
                    hip,
                    hip_axis,
                    upper,
                    lower,
                    foot,
                    toe,
                } => {
                    let h = hip
                        .resolve(skeleton)
                        .map_err(|w| format!("legs[{i}].hip: {w}"))?;
                    let u = upper
                        .resolve(skeleton)
                        .map_err(|w| format!("legs[{i}].upper: {w}"))?;
                    let l = lower
                        .resolve(skeleton)
                        .map_err(|w| format!("legs[{i}].lower: {w}"))?;
                    let f = foot
                        .resolve(skeleton)
                        .map_err(|w| format!("legs[{i}].foot: {w}"))?;
                    let t = toe
                        .as_ref()
                        .map(|t| {
                            t.resolve(skeleton)
                                .map_err(|w| format!("legs[{i}].toe: {w}"))
                        })
                        .transpose()?;
                    if !is_ancestor(skeleton, chassis, h) {
                        return Err(format!(
                            "chassis ({chassis}) is not an ancestor of legs[{i}].hip ({h})"
                        ));
                    }
                    if !is_ancestor(skeleton, h, u) || h == u {
                        return Err(format!(
                            "legs[{i}].upper ({u}) must be a descendant of hip ({h})"
                        ));
                    }
                    if !is_ancestor(skeleton, u, l) || u == l {
                        return Err(format!(
                            "legs[{i}].lower ({l}) must be a descendant of upper ({u})"
                        ));
                    }
                    if !is_ancestor(skeleton, l, f) || l == f {
                        return Err(format!(
                            "legs[{i}].foot ({f}) must be a descendant of lower ({l})"
                        ));
                    }
                    if let Some(t) = t {
                        if !is_ancestor(skeleton, f, t) || f == t {
                            return Err(format!(
                                "legs[{i}].toe ({t}) must be a descendant of foot ({f})"
                            ));
                        }
                    }
                    ResolvedChain::AbductTwoBone {
                        hip: h,
                        hip_axis: hip_axis.normalize(),
                        upper: u,
                        lower: l,
                        foot: f,
                        toe: t,
                    }
                }
                LegChain::MultiBone { joints, foot, toe } => {
                    let mut idx_list = Vec::with_capacity(joints.len());
                    let mut cones = Vec::with_capacity(joints.len());
                    for (j_i, spec) in joints.iter().enumerate() {
                        let idx = spec
                            .joint
                            .resolve(skeleton)
                            .map_err(|w| format!("legs[{i}].joints[{j_i}]: {w}"))?;
                        idx_list.push(idx);
                        cones.push(spec.max_cone_angle);
                    }
                    let f = foot
                        .resolve(skeleton)
                        .map_err(|w| format!("legs[{i}].foot: {w}"))?;
                    let t = toe
                        .as_ref()
                        .map(|t| {
                            t.resolve(skeleton)
                                .map_err(|w| format!("legs[{i}].toe: {w}"))
                        })
                        .transpose()?;
                    if !is_ancestor(skeleton, chassis, idx_list[0]) {
                        return Err(format!(
                            "chassis ({chassis}) is not an ancestor of legs[{i}].joints[0] ({})",
                            idx_list[0]
                        ));
                    }
                    for w in idx_list.windows(2) {
                        if !is_ancestor(skeleton, w[0], w[1]) || w[0] == w[1] {
                            return Err(format!(
                                "legs[{i}] joint {} must be a descendant of {}",
                                w[1], w[0]
                            ));
                        }
                    }
                    let last_j = *idx_list.last().unwrap();
                    if !is_ancestor(skeleton, last_j, f) || last_j == f {
                        return Err(format!(
                            "legs[{i}].foot ({f}) must be a descendant of joint {last_j}"
                        ));
                    }
                    if let Some(t) = t {
                        if !is_ancestor(skeleton, f, t) || f == t {
                            return Err(format!(
                                "legs[{i}].toe ({t}) must be a descendant of foot ({f})"
                            ));
                        }
                    }
                    ResolvedChain::MultiBone {
                        joints: idx_list,
                        cones,
                        foot: f,
                        toe: t,
                    }
                }
            };
            let foot_idx = chain.foot();
            if !feet.insert(foot_idx) {
                return Err(format!(
                    "legs[{i}].foot ({foot_idx}) is already driven by another leg"
                ));
            }
            resolved_legs.push(chain);
        }

        Ok(ResolvedRig {
            chassis,
            legs: resolved_legs,
        })
    }
}

/// Validated skeleton joint indices for one [`LeggedLocomotion`] rig.
#[derive(Debug, Clone)]
pub struct ResolvedRig {
    pub chassis: u16,
    pub legs: Vec<ResolvedChain>,
}

#[derive(Debug, Clone)]
pub enum ResolvedChain {
    TwoBone {
        upper: u16,
        lower: u16,
        foot: u16,
        toe: Option<u16>,
    },
    AbductTwoBone {
        hip: u16,
        hip_axis: Vec3,
        upper: u16,
        lower: u16,
        foot: u16,
        toe: Option<u16>,
    },
    MultiBone {
        joints: Vec<u16>,
        cones: Vec<Option<f32>>,
        foot: u16,
        toe: Option<u16>,
    },
}

impl ResolvedChain {
    pub fn root(&self) -> u16 {
        match self {
            ResolvedChain::TwoBone { upper, .. } => *upper,
            ResolvedChain::AbductTwoBone { hip, .. } => *hip,
            ResolvedChain::MultiBone { joints, .. } => joints[0],
        }
    }

    pub fn upper(&self) -> u16 {
        match self {
            ResolvedChain::TwoBone { upper, .. } => *upper,
            ResolvedChain::AbductTwoBone { upper, .. } => *upper,
            ResolvedChain::MultiBone { joints, .. } => joints[0],
        }
    }

    pub fn foot(&self) -> u16 {
        match self {
            ResolvedChain::TwoBone { foot, .. }
            | ResolvedChain::AbductTwoBone { foot, .. }
            | ResolvedChain::MultiBone { foot, .. } => *foot,
        }
    }
}
