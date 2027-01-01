/// Physics failures a scene, script, or Rust caller can cause. Surfaced
/// through `physics_step`'s `SystemError` (ADR-0017), so on the CLI/MCP
/// they arrive as `{code, message, context: {system, tick, entity}}`.
#[derive(Debug, thiserror::Error)]
pub enum PhysicsError {
    /// A `Collider` that [`crate::Collider::validate`] rejects, reaching
    /// `physics_step` without going through scene loading (which already
    /// rejects it as `SCENE_COMPONENT_ERROR`): built in Rust, say.
    #[error("entity {entity} has an invalid Collider: {reason}")]
    InvalidCollider { entity: String, reason: String },
    /// A `RigidBody` that [`crate::RigidBody::validate`] rejects (a NaN or
    /// negative damping), or an `InitialVelocity` that isn't finite, built
    /// in Rust: a scene file fails at load (`SCENE_COMPONENT_ERROR`).
    #[error("entity {entity} has an invalid RigidBody: {reason}")]
    InvalidBody { entity: String, reason: String },
    /// A `CharacterSettings` that [`crate::CharacterSettings::validate`]
    /// rejects (negative `step_height`, out-of-range slope angle), built in
    /// Rust: a scene file fails at load (`SCENE_COMPONENT_ERROR`).
    #[error("entity {entity} has invalid CharacterSettings: {reason}")]
    InvalidCharacter { entity: String, reason: String },
    /// A `Buoyancy` that [`crate::Buoyancy::validate`] rejects, or on a body
    /// that isn't dynamic (ADR-0112).
    #[error("entity {entity} has an invalid Buoyancy: {reason}")]
    InvalidBuoyancy { entity: String, reason: String },
    /// An entity with a `RigidBody` or a `Collider` but not all three of
    /// `RigidBody`, `Collider` and `Transform` (ADR-0064), which physics
    /// can't place: spawned so in Rust, or a registered body that lost its
    /// `Transform`. One that lost its `RigidBody` or `Collider` left physics
    /// instead (ADR-0124).
    /// A scene file never gets here (`SCENE_MISSING_COMPONENT` at load).
    #[error(
        "entity {entity} has {has} but no {}: a physics body needs RigidBody, Collider and Transform",
        .missing.join(" or ")
    )]
    IncompleteBody {
        entity: String,
        has: String,
        missing: Vec<String>,
    },
    /// A `fixed` or `dynamic` body's `Transform` moved or turned since
    /// physics last wrote it, or such a body given a kinematic target
    /// (`set_kinematic_translation`, `set_character_rotation`,
    /// `move_character*`, ADR-0080). Only a `kinematic_position_based` body
    /// follows its `Transform` (ADR-0059); a fixed body's collider would
    /// stay behind its mesh, and a dynamic body's pose is physics' own.
    #[error(
        "entity {entity}: {action}, but its RigidBody is {body_type}: \
         only a kinematic_position_based body follows its Transform or a kinematic target"
    )]
    BodyNotKinematic {
        entity: String,
        body_type: String,
        action: String,
    },
    /// A force, an impulse or an `InitialVelocity` on a body that isn't
    /// dynamic (ADR-0080, ADR-0119): rapier would ignore it.
    #[error(
        "entity {entity} was given {given}, but its RigidBody is {body_type}: \
         only a dynamic body is moved by one"
    )]
    BodyNotDynamic {
        entity: String,
        body_type: String,
        given: &'static str,
    },
    /// An impulse that isn't finite, or one at a point that isn't
    /// (ADR-0119): the body would be nowhere from then on.
    #[error("entity {entity} was given an invalid impulse: {reason}")]
    InvalidImpulse { entity: String, reason: String },
    /// Two writers for one body's pose in one tick: its `Transform` written
    /// and a target given through `PhysicsState` (`move_character`,
    /// `set_kinematic_translation`, `set_character_rotation`), or two
    /// targets for the same part of the pose (ADR-0080).
    #[error("entity {entity}'s pose has two writers in one tick: {reason}")]
    PoseConflict { entity: String, reason: String },
    /// A `PhysicsState` call naming an entity with no registered body
    /// (ADR-0080): not a `RigidBody` + `Collider` + `Transform` entity, or
    /// one spawned during this tick, after bodies were registered.
    #[error(
        "entity {entity} has no physics body: it isn't a RigidBody, Collider and Transform \
         entity, or it was spawned during this tick (bodies are registered at the start \
         of each tick and by the physics system)"
    )]
    UnknownBody { entity: String },
    /// A kinematic body's `Transform` was written with a pose physics can't
    /// take: a non-finite position or rotation, or a zero rotation.
    #[error("entity {entity}'s Transform is not a valid pose: {reason}")]
    InvalidPose { entity: String, reason: String },
    /// A query that can't be asked (ADR-0090): a shape cast with a
    /// non-positive radius, a negative `half_height`, a zero or non-finite
    /// direction, origin or rotation, or a negative or NaN distance. It
    /// names no entity; a caller with one adds it.
    #[error("invalid physics query: {reason}")]
    InvalidQuery { reason: String },
    /// A terrain or mesh collider or `ground_at` (ADR-0070, ADR-0101,
    /// ADR-0121) on a sim with no asset store to read its heightmap or mesh
    /// from (no `AssetsDir` resource): a `Sim` built in Rust.
    #[error("entity {entity} has a {what}, but there's no asset store to read it from")]
    NoAssetStore { entity: String, what: &'static str },
    /// A terrain's heightmap or mask or a collider's mesh couldn't be read:
    /// its asset error's own code (`ASSET_NOT_FOUND`,
    /// `ASSET_HEIGHTMAP_ERROR`, ...).
    #[error("entity {entity}'s {what}: {source}")]
    Asset {
        entity: String,
        what: &'static str,
        /// Boxed, since an asset error is large.
        source: Box<engine_assets::AssetError>,
    },
}

impl PhysicsError {
    /// The entity at fault, by `engine_core::entity_label`.
    pub fn entity(&self) -> &str {
        match self {
            Self::InvalidCollider { entity, .. }
            | Self::InvalidBody { entity, .. }
            | Self::InvalidCharacter { entity, .. }
            | Self::InvalidBuoyancy { entity, .. }
            | Self::IncompleteBody { entity, .. }
            | Self::BodyNotKinematic { entity, .. }
            | Self::BodyNotDynamic { entity, .. }
            | Self::InvalidImpulse { entity, .. }
            | Self::PoseConflict { entity, .. }
            | Self::UnknownBody { entity }
            | Self::InvalidPose { entity, .. }
            | Self::NoAssetStore { entity, .. }
            | Self::Asset { entity, .. } => entity,
            Self::InvalidQuery { .. } => "",
        }
    }

    /// The same error naming `entity` by its scene name. `PhysicsState`'s
    /// methods have no world to look the name up in, so their errors name
    /// the raw id; a caller with the world relabels them with this.
    pub fn named(mut self, world: &hecs::World, entity: hecs::Entity) -> Self {
        let label = engine_core::entity_label(world, entity);
        match &mut self {
            Self::InvalidCollider { entity, .. }
            | Self::InvalidBody { entity, .. }
            | Self::InvalidCharacter { entity, .. }
            | Self::InvalidBuoyancy { entity, .. }
            | Self::IncompleteBody { entity, .. }
            | Self::BodyNotKinematic { entity, .. }
            | Self::BodyNotDynamic { entity, .. }
            | Self::InvalidImpulse { entity, .. }
            | Self::PoseConflict { entity, .. }
            | Self::UnknownBody { entity }
            | Self::InvalidPose { entity, .. }
            | Self::NoAssetStore { entity, .. }
            | Self::Asset { entity, .. } => *entity = label,
            Self::InvalidQuery { .. } => {}
        }
        self
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidCollider { .. } => "PHYSICS_INVALID_COLLIDER",
            Self::InvalidBody { .. } => "PHYSICS_INVALID_BODY",
            Self::InvalidCharacter { .. } => "PHYSICS_INVALID_CHARACTER",
            Self::InvalidBuoyancy { .. } => "PHYSICS_INVALID_BUOYANCY",
            Self::IncompleteBody { .. } => "PHYSICS_BODY_INCOMPLETE",
            Self::BodyNotKinematic { .. } => "PHYSICS_BODY_NOT_KINEMATIC",
            Self::BodyNotDynamic { .. } => "PHYSICS_BODY_NOT_DYNAMIC",
            Self::InvalidImpulse { .. } => "PHYSICS_INVALID_IMPULSE",
            Self::PoseConflict { .. } => "PHYSICS_POSE_CONFLICT",
            Self::UnknownBody { .. } => "PHYSICS_UNKNOWN_BODY",
            Self::InvalidPose { .. } => "PHYSICS_INVALID_POSE",
            Self::NoAssetStore { .. } => "PHYSICS_NO_ASSET_STORE",
            Self::InvalidQuery { .. } => "PHYSICS_INVALID_QUERY",
            Self::Asset { source, .. } => source.code(),
        }
    }
}

impl From<PhysicsError> for engine_core::scheduler::SystemError {
    fn from(e: PhysicsError) -> Self {
        let error = Self::new(e.code(), e.to_string());
        match e.entity() {
            "" => error,
            entity => error.with_entity(entity),
        }
    }
}
