//! Runtime control inputs (`LocomotionCommand`) written by game AI or player
//! controllers to steer a [`crate::LeggedLocomotion`] entity without hacking
//! transforms or IK directly.

use glam::Vec3;
use serde::{Deserialize, Serialize};

/// An instantaneous physical impact on the robot's chassis (e.g. bullet hit,
/// blast wave, melee stagger) that rocks the spring-damper body suspension
/// while planted feet stay locked to the ground.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyImpulse {
    /// Impulse vector in world space (m/s equivalent velocity delta on chassis).
    pub impulse: Vec3,
    /// Application point relative to chassis center in chassis-local metres
    /// (produces torque proportional to `local_offset x local_impulse`).
    #[serde(default)]
    pub local_offset: Vec3,
}

/// Per-tick steering and combat intent for a [`crate::LeggedLocomotion`]
/// entity. Optional: when absent, locomotion infers velocity and yaw rate
/// directly from `Transform` deltas.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "LocomotionCommandFields")]
pub struct LocomotionCommand {
    /// Optional explicit world-space ground velocity (m/s). When `None`,
    /// inferred from `Transform.position` deltas.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub velocity: Option<Vec3>,
    /// Optional explicit yaw angular velocity about +Y (rad/s). When `None`,
    /// inferred from `Transform.rotation` deltas.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yaw_rate: Option<f32>,
    /// Desired vertical crouch offset in metres (negative lowers chassis).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub crouch: f32,
    /// Explicit airborne flag (e.g. from a jump controller). When `false`,
    /// ground probes can still detect airborne drops automatically.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub airborne: bool,
    /// Optional name of a gait in `LeggedLocomotion.gaits` to force regardless
    /// of speed (e.g. stealth crawl or combat crouch-walk).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gait_override: Option<String>,
    /// Pending hit/recoil impulses consumed and cleared by `animation_step`
    /// every tick.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub impulses: Vec<BodyImpulse>,
}

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LocomotionCommandFields {
    #[serde(default)]
    velocity: Option<Vec3>,
    #[serde(default)]
    yaw_rate: Option<f32>,
    #[serde(default)]
    crouch: f32,
    #[serde(default)]
    airborne: bool,
    #[serde(default)]
    gait_override: Option<String>,
    #[serde(default)]
    impulses: Vec<BodyImpulse>,
}

impl TryFrom<LocomotionCommandFields> for LocomotionCommand {
    type Error = String;

    fn try_from(f: LocomotionCommandFields) -> Result<Self, String> {
        let cmd = Self {
            velocity: f.velocity,
            yaw_rate: f.yaw_rate,
            crouch: f.crouch,
            airborne: f.airborne,
            gait_override: f.gait_override,
            impulses: f.impulses,
        };
        cmd.validate()?;
        Ok(cmd)
    }
}

impl LocomotionCommand {
    /// Queues a physical hit impulse to be consumed on the next animation tick.
    pub fn apply_impulse(&mut self, world_impulse: Vec3, local_offset: Vec3) {
        if world_impulse.is_finite() && local_offset.is_finite() {
            self.impulses.push(BodyImpulse {
                impulse: world_impulse,
                local_offset,
            });
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if let Some(v) = self.velocity {
            if !v.is_finite() {
                return Err(format!(
                    "LocomotionCommand velocity must be finite (got {v})"
                ));
            }
        }
        if let Some(w) = self.yaw_rate {
            if !w.is_finite() {
                return Err(format!(
                    "LocomotionCommand yaw_rate must be finite (got {w})"
                ));
            }
        }
        if !self.crouch.is_finite() {
            return Err(format!(
                "LocomotionCommand crouch must be finite (got {})",
                self.crouch
            ));
        }
        for (i, imp) in self.impulses.iter().enumerate() {
            if !(imp.impulse.is_finite() && imp.local_offset.is_finite()) {
                return Err(format!("LocomotionCommand impulses[{i}] must be finite"));
            }
        }
        Ok(())
    }
}
