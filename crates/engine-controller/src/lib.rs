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
//! A game adds its own behaviour around them (the campsite's gathering
//! reads the camera's ray) rather than copying them.

pub mod first_person;

pub use first_person::{
    first_person_camera_system, first_person_system, FirstPerson, FirstPersonCamera, PITCH_LIMIT,
};
