pub mod attachment;
pub mod components;
pub mod events;
pub mod foot_ik;
pub mod footsteps;
pub mod ik;
pub mod layers;
pub mod locomotion;
pub mod overrides;
pub mod sampling;
pub mod state_machine;
pub mod system;

pub use attachment::AttachedTo;
pub use components::{Animator, ClipTime, Fading, MovedBy, PosedBy, RootMotion, RootMotionMode};
pub use engine_assets::animation::GroundMotion;
pub use engine_core::JointPalette;
pub use events::{AnimationEvents, ClipEvent, FiredEvent};
pub use foot_ik::{FootIk, FootIkLeg};
pub use footsteps::{footsteps_step, Footstep, Footsteps};
pub use ik::{
    solve_abduct_two_bone, solve_fabrik_chain, solve_two_bone_chain, AbductTwoBoneParams,
    FabrikJointLimit, FabrikParams, JointRef, TwoBoneParams,
};
pub use layers::{AnimationLayer, LayerMode};
pub use locomotion::{
    BodyImpulse, DisabledLegMode, FootEvent, FootEventKind, GaitDef, GaitPreset, GaitSchedule,
    GroundingConfig, LegChain, LegDef, LegLimits, LegRuntime, LegState, LeggedLocomotion,
    LocomotionCommand, LocomotionEvents, LocomotionRuntime, ModelForward, MultiBoneJoint,
    RigBackend, StabilityStatus, SuspensionConfig, SuspensionRuntime,
};
pub use overrides::{JointOverride, JointOverrides, OverrideMode};
pub use state_machine::{
    AnimationState, Blend, BlendClip, Condition, Enter, StateMachine, Steer, Transition,
};
pub use system::{animation_step, clip_info, moved_by, turn_left_in_clip, AnimCache, ClipInfo};
