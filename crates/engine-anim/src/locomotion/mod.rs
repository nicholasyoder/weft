//! General N-legged procedural locomotion (`LeggedLocomotion`).
//!
//! Drives any articulated rig with $N \ge 1$ legs (bipeds/mechs, quadrupeds,
//! hexapods, arachnids, or crippled/asymmetric rigs) through:
//! - Filtered physics terrain probing (slopes, stairs, uneven ground)
//! - Hybrid phase-guided + support-constrained gait scheduling & Raibert lead
//! - Spring-damper chassis suspension (height, pitch, roll, banking, recoil)
//! - Analytical 2-bone, closed-form abduction+2-bone, and multi-bone FABRIK IK
//! - Runtime leg damage/disable (limping, folding, dragging, detaching, collapse)
//! - Per-foot touchdown/liftoff contact events for spatial audio and VFX

pub mod command;
pub mod events;
pub mod gait;
pub mod rig;
pub mod solver;
pub mod suspension;

pub use command::{BodyImpulse, LocomotionCommand};
pub use events::{FootEvent, FootEventKind, LocomotionEvents};
pub use gait::{GaitDef, GaitPreset, GaitSchedule};
pub use rig::{
    DisabledLegMode, GroundingConfig, LegChain, LegDef, LegLimits, LegRuntime, LegState,
    LeggedLocomotion, LocomotionRuntime, ModelForward, MultiBoneJoint, RigBackend, StabilityStatus,
};
pub use suspension::{SuspensionConfig, SuspensionRuntime};
