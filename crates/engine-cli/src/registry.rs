//! The engine's built-in `ComponentRegistry`/`SystemRegistry`, wiring
//! scene-file component/system names to the same Rust types the hardcoded
//! `basic` scenario and the renderer already use. `Game::engine()` uses
//! exactly these; a game's `Game` starts from them and adds its own
//! registrations (see `crate::game` and ADR-0029).

use engine_anim::{
    animation_step, footsteps_step, AnimationEvents, Animator, AttachedTo, FootIk, Footsteps,
    JointOverrides, JointPalette, LeggedLocomotion, LocomotionCommand, LocomotionEvents, MovedBy,
    PosedBy, RootMotion, StateMachine,
};
use engine_audio::{audio_step, AudioHeard, AudioSource, AudioSpatial, SoundsPlayed};
use engine_controller::{
    first_person_camera_system, first_person_system, third_person_camera_system,
    third_person_system, FirstPerson, FirstPersonCamera, Locomotion, Teleport, ThirdPerson,
    ThirdPersonCamera,
};
use engine_core::{
    ChildOf, Combustion, CombustionTrack, Decal, DropletBurst, FluidVolume, Grounded, HudQuad,
    LiquidBox, LiveWater, Optic, Ribbon, RibbonTrail, Scatter, Stream, StreamBodies, Sway, Terrain,
    Transform, WaterRipples,
};
use engine_fluids::{combustion_step, fluids_step, ribbons_step, WaterSounds};
use engine_physics::{
    physics_step, physics_sync, BodyType, Buoyancy, CharacterSettings, Collider, InitialVelocity,
    RigidBody,
};
use engine_render::{
    beams_step, particles_step, Beam, Camera, EmitterTrack, Light, LightProbe, Material, MeshRef,
    ParticleEmitter, Text, ViewModel,
};
use engine_scene::{ComponentRegistry, SystemRegistry};
use engine_script::Script;

/// Supplies a component type's scene-file name, so [`load`]/[`dump`] can be
/// generic over `T` instead of every component needing its own hand-written
/// `load_x`/`dump_x` pair (see `docs/roadmap/known-issues.md`'s
/// registry-boilerplate item).
pub trait Named {
    const NAME: &'static str;
}

/// Deserializes any `Named` component from its scene-file JSON value.
/// Registered per type as `load::<T>` — an ordinary monomorphized function
/// item, which coerces to the plain `fn` pointer `ComponentLoader` expects
/// exactly like a hand-written loader would.
pub fn load<T>(v: serde_json::Value, b: &mut hecs::EntityBuilder) -> Result<(), serde_json::Error>
where
    T: serde::de::DeserializeOwned + hecs::Component,
{
    b.add(serde_json::from_value::<T>(v)?);
    Ok(())
}

/// Dumps any `Named` component to its scene-file JSON value. Bound on
/// `Serialize` alone (not `Clone`) — `serde_json::to_value(&*c)` uses
/// serde's blanket `impl Serialize for &T`, so this covers `Copy` types,
/// `Clone`-only types, and types with neither, uniformly.
pub fn dump<T>(e: &hecs::EntityRef) -> Option<(&'static str, serde_json::Value)>
where
    T: Named + serde::Serialize + hecs::Component,
{
    e.get::<&T>()
        .map(|c| (T::NAME, serde_json::to_value(&*c).unwrap()))
}

impl Named for Transform {
    const NAME: &'static str = "Transform";
}
impl Named for Camera {
    const NAME: &'static str = "Camera";
}
impl Named for MeshRef {
    const NAME: &'static str = "MeshRef";
}
impl Named for Material {
    const NAME: &'static str = "Material";
}
impl Named for ViewModel {
    const NAME: &'static str = "ViewModel";
}
impl Named for Optic {
    const NAME: &'static str = "Optic";
}
impl Named for HudQuad {
    const NAME: &'static str = "HudQuad";
}

impl Named for Text {
    const NAME: &'static str = "Text";
}
impl Named for Light {
    const NAME: &'static str = "Light";
}
impl Named for LightProbe {
    const NAME: &'static str = "LightProbe";
}
impl Named for ParticleEmitter {
    const NAME: &'static str = "ParticleEmitter";
}
impl Named for Beam {
    const NAME: &'static str = "Beam";
}
impl Named for Teleport {
    const NAME: &'static str = "Teleport";
}
impl Named for EmitterTrack {
    const NAME: &'static str = "EmitterTrack";
}
impl Named for Script {
    const NAME: &'static str = "Script";
}
impl Named for RigidBody {
    const NAME: &'static str = "RigidBody";
}
impl Named for Collider {
    const NAME: &'static str = "Collider";
}
/// A dynamic body's velocity as physics takes it up (ADR-0119).
impl Named for InitialVelocity {
    const NAME: &'static str = "InitialVelocity";
}
/// Physics tuning for a kinematic character body (ADR-0036, ADR-0094).
impl Named for CharacterSettings {
    const NAME: &'static str = "CharacterSettings";
}
/// `JointPalette` is computed by `animation_step` every tick, never
/// hand-authored — but it's registered with a real loader (not a rejecting
/// stub) rather than inventing a "dump-only" registry mechanism, since a
/// scene-authored initial value is harmless and gets overwritten the very
/// next tick an `Animator` is present, the same relationship `Transform`
/// already has with `physics_step`.
impl Named for Animator {
    const NAME: &'static str = "Animator";
}
impl Named for JointPalette {
    const NAME: &'static str = "JointPalette";
}
/// A skinned mesh posed by another entity's `Animator` (ADR-0087).
impl Named for PosedBy {
    const NAME: &'static str = "PosedBy";
}
/// The ground motion an `Animator`'s clips made last tick (ADR-0088),
/// written by `animation_step` like `JointPalette`.
impl Named for RootMotion {
    const NAME: &'static str = "RootMotion";
}
/// A body moved by an `Animator`'s root motion (ADR-0088).
impl Named for MovedBy {
    const NAME: &'static str = "MovedBy";
}
/// An entity held by a joint of an `Animator`'s skeleton (ADR-0098).
impl Named for AttachedTo {
    const NAME: &'static str = "AttachedTo";
}
/// The states an `Animator` plays and what moves it between them
/// (ADR-0100).
impl Named for StateMachine {
    const NAME: &'static str = "StateMachine";
}
/// The clip events an `Animator` passed this tick (ADR-0100), written by
/// `animation_step`.
impl Named for AnimationEvents {
    const NAME: &'static str = "AnimationEvents";
}
/// A figure's footsteps, by the ground it's on (ADR-0101).
impl Named for Footsteps {
    const NAME: &'static str = "Footsteps";
}
/// Analytical 2-bone foot IK on terrain (ADR-0095).
impl Named for FootIk {
    const NAME: &'static str = "FootIk";
}
/// Procedural per-joint overrides (head look-at, turret aim, recoil).
impl Named for JointOverrides {
    const NAME: &'static str = "JointOverrides";
}
/// General N-legged procedural locomotion.
impl Named for LeggedLocomotion {
    const NAME: &'static str = "LeggedLocomotion";
}
/// Per-tick steering and combat intent for `LeggedLocomotion`.
impl Named for LocomotionCommand {
    const NAME: &'static str = "LocomotionCommand";
}
/// Per-tick foot touchdown/liftoff contact events from `LeggedLocomotion`.
impl Named for LocomotionEvents {
    const NAME: &'static str = "LocomotionEvents";
}
impl Named for AudioSource {
    const NAME: &'static str = "AudioSource";
}
/// Places an entity's sounds in the world (ADR-0062).
impl Named for AudioSpatial {
    const NAME: &'static str = "AudioSpatial";
}
/// `AudioHeard` is computed by `audio_step` every tick (ADR-0062), the same
/// posture as `SoundsPlayed` below.
impl Named for AudioHeard {
    const NAME: &'static str = "AudioHeard";
}
/// `SoundsPlayed` is computed by `audio_step` every tick, never
/// hand-authored — registered with a real loader anyway, same "harmless
/// scene-authored initial value, overwritten next tick" posture
/// `JointPalette` established (ADR-0015).
impl Named for SoundsPlayed {
    const NAME: &'static str = "SoundsPlayed";
}
/// The shared first-person controller and camera rig (engine-controller,
/// ADR-0046), built in so every game and the stock binary can use them.
impl Named for FirstPerson {
    const NAME: &'static str = "FirstPerson";
}
impl Named for FirstPersonCamera {
    const NAME: &'static str = "FirstPersonCamera";
}
/// The shared third-person controller, its gait and its camera
/// (engine-controller, ADR-0090).
impl Named for ThirdPerson {
    const NAME: &'static str = "ThirdPerson";
}
impl Named for ThirdPersonCamera {
    const NAME: &'static str = "ThirdPersonCamera";
}
impl Named for Locomotion {
    const NAME: &'static str = "Locomotion";
}
/// An entity that goes where another goes (ADR-0125).
impl Named for ChildOf {
    const NAME: &'static str = "ChildOf";
}
/// Heightmap terrain (ADR-0070), drawn by the renderer and, with a
/// `kind = "terrain"` collider, collided with by physics.
impl Named for Terrain {
    const NAME: &'static str = "Terrain";
}
/// A placement settled onto the terrain when the scene loads (ADR-0075).
impl Named for Grounded {
    const NAME: &'static str = "Grounded";
}
/// A mesh drawn at many placements without an entity each (ADR-0078). Its
/// dump is a summary, not the placements.
impl Named for Scatter {
    const NAME: &'static str = "Scatter";
}
/// A mesh bent by the scene's wind (ADR-0082).
impl Named for Sway {
    const NAME: &'static str = "Sway";
}

/// A fluid on the surfaces around it (ADR-0109).
impl Named for Decal {
    const NAME: &'static str = "Decal";
}
/// Drops of a fluid, thrown once (ADR-0110).
impl Named for DropletBurst {
    const NAME: &'static str = "DropletBurst";
}
/// A body of water (ADR-0111).
impl Named for FluidVolume {
    const NAME: &'static str = "FluidVolume";
}
/// The ripples on one, the `fluids` system's (ADR-0112).
impl Named for WaterRipples {
    const NAME: &'static str = "WaterRipples";
}
/// Water that moves by itself (ADR-0116).
impl Named for LiveWater {
    const NAME: &'static str = "LiveWater";
}
/// A box of any fluid that moves by itself (ADR-0117).
impl Named for LiquidBox {
    const NAME: &'static str = "LiquidBox";
}
/// Fire, smoke and explosions (ADR-0130).
impl Named for Combustion {
    const NAME: &'static str = "Combustion";
}
/// Its clock: the `combustion` system's.
impl Named for CombustionTrack {
    const NAME: &'static str = "CombustionTrack";
}
/// What floats in one (ADR-0112).
impl Named for Buoyancy {
    const NAME: &'static str = "Buoyancy";
}

/// Running water (ADR-0113).
impl Named for Stream {
    const NAME: &'static str = "Stream";
}
/// What's in it, the `fluids` system's.
impl Named for StreamBodies {
    const NAME: &'static str = "StreamBodies";
}
/// What meeting the water sounds like (ADR-0115).
impl Named for WaterSounds {
    const NAME: &'static str = "WaterSounds";
}
/// A strip where an entity has been (ADR-0114).
impl Named for Ribbon {
    const NAME: &'static str = "Ribbon";
}
/// Its points, the `ribbons` system's.
impl Named for RibbonTrail {
    const NAME: &'static str = "RibbonTrail";
}

pub fn components() -> ComponentRegistry {
    let mut registry = ComponentRegistry::new();
    registry.register("Transform", load::<Transform>, dump::<Transform>);
    registry.register("Camera", load::<Camera>, dump::<Camera>);
    registry.register("MeshRef", load::<MeshRef>, dump::<MeshRef>);
    registry.register("Material", load::<Material>, dump::<Material>);
    registry.register("Text", load::<Text>, dump::<Text>);
    registry.register("HudQuad", load::<HudQuad>, dump::<HudQuad>);
    registry.register("Light", load::<Light>, dump::<Light>);
    registry.register("LightProbe", load::<LightProbe>, dump::<LightProbe>);
    registry.register(
        "ParticleEmitter",
        load::<ParticleEmitter>,
        dump::<ParticleEmitter>,
    );
    registry.register("Script", load::<Script>, dump::<Script>);
    registry.register("RigidBody", load::<RigidBody>, dump::<RigidBody>);
    registry.register("Collider", load::<Collider>, dump::<Collider>);
    registry.register(
        "InitialVelocity",
        load::<InitialVelocity>,
        dump::<InitialVelocity>,
    );
    registry.register(
        "CharacterSettings",
        load::<CharacterSettings>,
        dump::<CharacterSettings>,
    );
    registry.register("Animator", load::<Animator>, dump::<Animator>);
    registry.register("JointPalette", load::<JointPalette>, dump::<JointPalette>);
    registry.register("PosedBy", load::<PosedBy>, dump::<PosedBy>);
    registry.register("RootMotion", load::<RootMotion>, dump::<RootMotion>);
    registry.register("MovedBy", load::<MovedBy>, dump::<MovedBy>);
    registry.register("AttachedTo", load::<AttachedTo>, dump::<AttachedTo>);
    registry.register("ChildOf", load::<ChildOf>, dump::<ChildOf>);
    registry.register("FootIk", load::<FootIk>, dump::<FootIk>);
    registry.register(
        "JointOverrides",
        load::<JointOverrides>,
        dump::<JointOverrides>,
    );
    registry.register(
        "LeggedLocomotion",
        load::<LeggedLocomotion>,
        dump::<LeggedLocomotion>,
    );
    registry.register(
        "LocomotionCommand",
        load::<LocomotionCommand>,
        dump::<LocomotionCommand>,
    );
    registry.register(
        "LocomotionEvents",
        load::<LocomotionEvents>,
        dump::<LocomotionEvents>,
    );
    registry.register("StateMachine", load::<StateMachine>, dump::<StateMachine>);
    registry.register(
        "AnimationEvents",
        load::<AnimationEvents>,
        dump::<AnimationEvents>,
    );
    registry.register("Footsteps", load::<Footsteps>, dump::<Footsteps>);
    registry.register("AudioSource", load::<AudioSource>, dump::<AudioSource>);
    registry.register("SoundsPlayed", load::<SoundsPlayed>, dump::<SoundsPlayed>);
    registry.register("AudioSpatial", load::<AudioSpatial>, dump::<AudioSpatial>);
    registry.register("AudioHeard", load::<AudioHeard>, dump::<AudioHeard>);
    registry.register("FirstPerson", load::<FirstPerson>, dump::<FirstPerson>);
    registry.register(
        "FirstPersonCamera",
        load::<FirstPersonCamera>,
        dump::<FirstPersonCamera>,
    );
    registry.register("ThirdPerson", load::<ThirdPerson>, dump::<ThirdPerson>);
    registry.register(
        "ThirdPersonCamera",
        load::<ThirdPersonCamera>,
        dump::<ThirdPersonCamera>,
    );
    registry.register("Locomotion", load::<Locomotion>, dump::<Locomotion>);
    registry.register("Terrain", load::<Terrain>, dump::<Terrain>);
    registry.register("Grounded", load::<Grounded>, dump::<Grounded>);
    registry.register("Scatter", load::<Scatter>, dump::<Scatter>);
    registry.register("Sway", load::<Sway>, dump::<Sway>);
    registry.register("ViewModel", load::<ViewModel>, dump::<ViewModel>);
    registry.register("Optic", load::<Optic>, dump::<Optic>);
    registry.register("Decal", load::<Decal>, dump::<Decal>);
    registry.register("DropletBurst", load::<DropletBurst>, dump::<DropletBurst>);
    registry.register("FluidVolume", load::<FluidVolume>, dump::<FluidVolume>);
    registry.register("LiveWater", load::<LiveWater>, dump::<LiveWater>);
    registry.register("LiquidBox", load::<LiquidBox>, dump::<LiquidBox>);
    registry.register("Combustion", load::<Combustion>, dump::<Combustion>);
    registry.register(
        "CombustionTrack",
        load::<CombustionTrack>,
        dump::<CombustionTrack>,
    );
    registry.register("WaterRipples", load::<WaterRipples>, dump::<WaterRipples>);
    registry.register("Buoyancy", load::<Buoyancy>, dump::<Buoyancy>);
    registry.register("Stream", load::<Stream>, dump::<Stream>);
    registry.register("StreamBodies", load::<StreamBodies>, dump::<StreamBodies>);
    registry.register("WaterSounds", load::<WaterSounds>, dump::<WaterSounds>);
    registry.register("Ribbon", load::<Ribbon>, dump::<Ribbon>);
    registry.register("Teleport", load::<Teleport>, dump::<Teleport>);
    registry.register("Beam", load::<Beam>, dump::<Beam>);
    registry.register("EmitterTrack", load::<EmitterTrack>, dump::<EmitterTrack>);
    registry.register("RibbonTrail", load::<RibbonTrail>, dump::<RibbonTrail>);

    // What each built-in does nothing without (ADR-0064): the systems
    // that read these query for the whole set and skip an entity missing
    // part of it, so a scene that leaves one out fails to load instead
    // (SCENE_MISSING_COMPONENT). A `Material` alone, a `Transform` alone
    // and a looping `AudioSource` alone are complete; a prefab's shared
    // components reach collider-only parts too.
    // A script writing a Scatter replaces it: its dump is a summary (ADR-0080).
    registry.written_whole("Scatter");
    // Writing a burst throws it again: its dump sums up its drops (ADR-0110).
    registry.written_whole("DropletBurst");
    // The same, of a grid of ripples (ADR-0112).
    registry.written_whole("WaterRipples");
    // And of a strip's points (ADR-0114).
    registry.written_whole("RibbonTrail");
    registry.written_whole("EmitterTrack");
    registry.written_whole("CombustionTrack");

    registry.require("RigidBody", &["Transform", "Collider"]);
    registry.require("Collider", &["Transform", "RigidBody"]);
    registry.require("InitialVelocity", &["Transform", "RigidBody", "Collider"]);
    registry.require("CharacterSettings", &["Transform", "RigidBody", "Collider"]);
    registry.require("MeshRef", &["Transform", "Material"]);
    registry.require("ViewModel", &["Transform", "MeshRef"]);
    registry.require("Optic", &["Transform", "MeshRef", "ViewModel"]);
    registry.require("Camera", &["Transform"]);
    registry.require("Light", &["Transform"]);
    registry.require("LightProbe", &["Transform"]);
    registry.require("ParticleEmitter", &["Transform"]);
    registry.require("EmitterTrack", &["ParticleEmitter"]);
    registry.require("AudioSpatial", &["Transform"]);
    registry.require("Decal", &["Transform"]);
    registry.require("DropletBurst", &["Transform"]);
    registry.require("FluidVolume", &["Transform"]);
    registry.require("LiveWater", &["FluidVolume"]);
    registry.require("LiquidBox", &["Transform"]);
    registry.require("Combustion", &["Transform"]);
    registry.require("CombustionTrack", &["Combustion"]);
    registry.require("WaterRipples", &["FluidVolume"]);
    registry.require("Stream", &["Transform"]);
    registry.require("StreamBodies", &["Stream"]);
    registry.require("WaterSounds", &["FluidVolume|Stream"]);
    registry.require("Ribbon", &["Transform"]);
    registry.require("RibbonTrail", &["Ribbon"]);
    registry.require("Buoyancy", &["Transform", "RigidBody", "Collider"]);
    registry.require("Animator", &["MeshRef"]);
    registry.require("FootIk", &["Animator", "Transform"]);
    registry.require(
        "JointOverrides",
        &["Animator|LeggedLocomotion", "Transform"],
    );
    registry.require("LeggedLocomotion", &["Transform"]);
    registry.require("LocomotionCommand", &["LeggedLocomotion"]);
    registry.require("PosedBy", &["Transform", "MeshRef"]);
    registry.require("AttachedTo", &["Transform"]);
    registry.require("ChildOf", &["Transform"]);
    // A controller moves a body by clips (ADR-0088, ADR-0090).
    registry.require("MovedBy", &["FirstPerson|ThirdPerson"]);
    registry.require("Teleport", &["FirstPerson|ThirdPerson"]);
    registry.require("FirstPerson", &["Transform", "RigidBody", "Collider"]);
    registry.require("FirstPersonCamera", &["Transform", "Camera"]);
    registry.require("ThirdPerson", &["Transform", "RigidBody", "Collider"]);
    registry.require("ThirdPersonCamera", &["Transform", "Camera"]);
    registry.require("Locomotion", &["Animator"]);
    registry.require("StateMachine", &["Animator"]);
    registry.require("Footsteps", &["Animator|LeggedLocomotion", "Transform"]);
    registry.exclude(
        "LeggedLocomotion",
        &["FootIk", "PosedBy", "Scatter", "ViewModel"],
    );
    // Both would choose the Animator's clip (ADR-0100).
    registry.exclude("StateMachine", &["Locomotion", "Scatter"]);
    // Two controllers on one body would both move it (PHYSICS_POSE_CONFLICT
    // every tick); two rigs on one camera would both place it.
    registry.exclude("ThirdPerson", &["FirstPerson"]);
    registry.exclude("ThirdPersonCamera", &["FirstPersonCamera"]);
    registry.require("Terrain", &["Transform"]);
    registry.require("Grounded", &["Transform"]);
    registry.require("Scatter", &["Transform", "MeshRef"]);
    registry.require("Sway", &["Transform", "MeshRef"]);
    // A skinned mesh is posed by its joints, which the wind's bend in the
    // vertex stage doesn't compose with (ADR-0082).
    registry.exclude("Sway", &["Animator", "PosedBy"]);
    // A posed mesh takes its animator's pose and placement every tick
    // (ADR-0087): it has no clock of its own, and a body would fight the
    // placement it's given.
    registry.exclude(
        "PosedBy",
        &[
            "Animator",
            "FootIk",
            "RigidBody",
            "Collider",
            "CharacterSettings",
        ],
    );
    // An attached entity is placed on its joint every tick (ADR-0098), after
    // physics and the sampling it follows. Query-only kinematic hitboxes
    // (`KinematicPositionBased` + `Collider { filter = 0 }`) are permitted so
    // limb/head weak points track animated bones on the same tick; any other
    // RigidBody/Collider conflicts.
    registry.exclude(
        "AttachedTo",
        &[
            "Animator",
            "PosedBy",
            "CharacterSettings",
            "FirstPersonCamera",
            "ThirdPersonCamera",
            "Terrain",
            "Grounded",
        ],
    );
    registry.exclude_when("AttachedTo", &["RigidBody", "Collider"], |b| {
        let is_kinematic = b
            .get::<&RigidBody>()
            .is_some_and(|rb| rb.body_type == BodyType::KinematicPositionBased);
        let is_query_only = b.get::<&Collider>().is_some_and(|c| c.filter == 0);
        !(is_kinematic && is_query_only)
    });
    // A child is placed on its parent after every system (ADR-0125): what
    // places an entity too would be undone. A body has to be kinematic (or
    // fixed, on what stays), which physics checks.
    registry.exclude(
        "ChildOf",
        &[
            "AttachedTo",
            "PosedBy",
            "CharacterSettings",
            "FirstPerson",
            "ThirdPerson",
            "FirstPersonCamera",
            "ThirdPersonCamera",
            "Buoyancy",
            "InitialVelocity",
            "Terrain",
            "Scatter",
        ],
    );
    // A scatter draws its mesh at every placement (ADR-0078); these would
    // act once, at the entity, which a scene listing placements can't
    // mean. A script, a game's own component and `Grounded` (which
    // settles each placement) can go with one.
    registry.exclude(
        "Scatter",
        &[
            "RigidBody",
            "Collider",
            "CharacterSettings",
            "Animator",
            "FootIk",
            "PosedBy",
            "AttachedTo",
            "Camera",
            "Light",
            "LightProbe",
            "ParticleEmitter",
            "Decal",
            "DropletBurst",
            "FluidVolume",
            "LiveWater",
            "LiquidBox",
            "Combustion",
            "Stream",
            "Ribbon",
            "Beam",
            "Buoyancy",
            "AudioSource",
            "AudioSpatial",
            "Text",
            "HudQuad",
            "Terrain",
            "FirstPerson",
            "FirstPersonCamera",
            "ThirdPerson",
            "ThirdPersonCamera",
        ],
    );
    // A view model's `Transform` is in the camera's space (ADR-0122); these
    // would read it as a place in the world.
    registry.exclude(
        "ViewModel",
        &[
            "RigidBody",
            "Collider",
            "CharacterSettings",
            "Buoyancy",
            "FirstPerson",
            "ThirdPerson",
            "FootIk",
            "Footsteps",
            "Camera",
            "Light",
            "LightProbe",
            "ParticleEmitter",
            "Decal",
            "DropletBurst",
            "FluidVolume",
            "LiquidBox",
            "Combustion",
            "Stream",
            "Ribbon",
            "Beam",
            "AudioSpatial",
            "Terrain",
            "Grounded",
            "Scatter",
            "Sway",
        ],
    );
    registry
}

pub fn systems() -> SystemRegistry {
    let mut registry = SystemRegistry::new();
    registry.register("physics", physics_step);
    // Bodies registered before any system runs (ADR-0080).
    registry.tick_start("physics", physics_sync);
    registry.register("animation", animation_step);
    registry.register("footsteps", footsteps_step);
    registry.register("audio", audio_step);
    registry.register("particles", particles_step);
    registry.register("fluids", fluids_step);
    registry.register("ribbons", ribbons_step);
    registry.register("beams", beams_step);
    registry.register("combustion", combustion_step);
    registry.register("first_person", first_person_system);
    registry.register("first_person_camera", first_person_camera_system);
    registry.register("third_person", third_person_system);
    registry.register("third_person_camera", third_person_camera_system);
    registry
}
