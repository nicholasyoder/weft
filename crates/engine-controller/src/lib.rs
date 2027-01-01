//! Player controllers and camera rigs, shared by every game (ADR-0046).
//!
//! A controller is ordinary scene-authorable components plus systems that
//! `engine_cli::registry` registers as built-ins, so the stock `engine`
//! binary, the MCP server and every game binary load a scene that uses
//! one, with the same names:
//!
//! - [`FirstPerson`] on a kinematic capsule body and the `first_person`
//!   system (before `physics`): mouse/arrow look, WASD walk, Shift jog,
//!   Space jump, at real human scale.
//! - [`FirstPersonCamera`] on the `Camera` and the `first_person_camera`
//!   system (after `physics`): the camera at the body's eye, looking along
//!   its view.
//!
//! - [`ThirdPerson`] on a kinematic capsule body and the `third_person`
//!   system (before `physics` and `animation`): WASD relative to the
//!   camera, Shift runs, the body or its model facing its travel, carried
//!   by clips with a `MovedBy`, and the clip chosen from a [`Locomotion`]
//!   on the model (ADR-0090).
//! - [`ThirdPersonCamera`] on the `Camera` and the `third_person_camera`
//!   system (after `physics`): an orbit behind the body, turned by the
//!   mouse and arrows and zoomed by the wheel, kept out of geometry by a
//!   sphere cast, eased back out and in.
//!
//! - [`Teleport`], on either body or through [`teleport`]: put somewhere
//!   else within a tick, a respawn or a portal (ADR-0128).
//!
//! A game adds its own behaviour around them (the campsite's gathering
//! reads the camera's ray) rather than copying them.

mod common;
pub mod first_person;
pub mod teleport;
pub mod third_person;

pub use first_person::{
    first_person_camera_system, first_person_system, FirstPerson, FirstPersonCamera, PITCH_LIMIT,
};
pub use teleport::{teleport, Teleport};
pub use third_person::{
    third_person_camera_system, third_person_system, Gait, Locomotion, ModelForward, ThirdPerson,
    ThirdPersonCamera,
};
