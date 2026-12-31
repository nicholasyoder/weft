pub mod attachment;
pub mod components;
pub mod events;
pub mod foot_ik;
pub mod footsteps;
pub mod layers;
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
pub use layers::{AnimationLayer, LayerMode};
pub use state_machine::{
    AnimationState, Blend, BlendClip, Condition, Enter, StateMachine, Steer, Transition,
};
pub use system::{animation_step, clip_info, moved_by, turn_left_in_clip, AnimCache, ClipInfo};
