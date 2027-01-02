//! Per-foot contact and stability events emitted each tick by
//! [`crate::LeggedLocomotion`], consumed by `footsteps_step` (for spatial
//! surface-aware audio) and game VFX systems (dust, sparks, camera shake).

use glam::Vec3;
use serde::{Deserialize, Serialize};

/// Type of foot contact transition emitted on a tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FootEventKind {
    /// Foot transitioned from swing (or airborne) to ground contact.
    Touchdown,
    /// Foot lifted off the ground to begin a swing.
    Liftoff,
    /// A disabled dragging leg scraped along the ground.
    DragScrape,
}

/// One foot contact event emitted during a tick.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FootEvent {
    pub tick: u64,
    pub leg_id: String,
    pub kind: FootEventKind,
    /// World-space contact position.
    pub position: Vec3,
    /// Outward surface normal at contact.
    pub normal: Vec3,
    /// Surface material name resolved via `engine_physics::surface_of` (e.g.
    /// `"concrete"`, `"metal"`, `"asphalt"`, `"grass"`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<String>,
    /// Approximate downward contact speed in m/s (scales audio volume & dust).
    pub impact_speed: f32,
}

/// Per-tick procedural locomotion events written on the robot entity by
/// `animation_step` (cleared at the start of every tick, mirroring
/// [`crate::AnimationEvents`]).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocomotionEvents {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub foot_events: Vec<FootEvent>,
    /// True on ticks where the rig is in `StabilityStatus::Collapsed`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub collapsed: bool,
}
