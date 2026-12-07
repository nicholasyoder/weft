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
    /// negative damping), built in Rust: a scene file fails at load
    /// (`SCENE_COMPONENT_ERROR`).
    #[error("entity {entity} has an invalid RigidBody: {reason}")]
    InvalidBody { entity: String, reason: String },
    /// An entity with a `RigidBody` or a `Collider` but not all three of
    /// `RigidBody`, `Collider` and `Transform` (ADR-0064), which physics
    /// can't place: spawned so in Rust, or a registered body that lost one.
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
    /// physics last wrote it. Only a `kinematic_position_based` body
    /// follows its `Transform` (ADR-0059); a fixed body's collider would
    /// stay behind its mesh, and a dynamic body's pose is physics' own.
    #[error(
        "entity {entity}'s Transform was moved, but its RigidBody is {body_type}: \
         only a kinematic_position_based body follows its Transform"
    )]
    BodyNotKinematic { entity: String, body_type: String },
    /// A kinematic body whose `Transform` was written and which was also
    /// given a target through `PhysicsState` (`move_character`,
    /// `set_kinematic_translation`, `set_character_rotation`) in the same
    /// tick: two writers for one pose.
    #[error(
        "entity {entity}'s Transform was written and it was also moved through \
         PhysicsState in the same tick: use one or the other"
    )]
    PoseConflict { entity: String },
    /// A kinematic body's `Transform` was written with a pose physics can't
    /// take: a non-finite position or rotation, or a zero rotation.
    #[error("entity {entity}'s Transform is not a valid pose: {reason}")]
    InvalidPose { entity: String, reason: String },
    /// A terrain collider (ADR-0070) on a sim with no asset store to read
    /// its heightmap from (no `AssetsDir` resource): a `Sim` built in Rust.
    #[error(
        "entity {entity} has a terrain collider, but there's no asset store to read its heightmap from"
    )]
    NoAssetStore { entity: String },
    /// A terrain collider's heightmap couldn't be read: its asset error's
    /// own code (`ASSET_NOT_FOUND`, `ASSET_HEIGHTMAP_ERROR`, ...).
    #[error("entity {entity}'s terrain collider: {source}")]
    Asset {
        entity: String,
        source: engine_assets::AssetError,
    },
}

impl PhysicsError {
    /// The entity at fault, by `engine_core::entity_label`.
    pub fn entity(&self) -> &str {
        match self {
            Self::InvalidCollider { entity, .. }
            | Self::InvalidBody { entity, .. }
            | Self::IncompleteBody { entity, .. }
            | Self::BodyNotKinematic { entity, .. }
            | Self::PoseConflict { entity }
            | Self::InvalidPose { entity, .. }
            | Self::NoAssetStore { entity }
            | Self::Asset { entity, .. } => entity,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidCollider { .. } => "PHYSICS_INVALID_COLLIDER",
            Self::InvalidBody { .. } => "PHYSICS_INVALID_BODY",
            Self::IncompleteBody { .. } => "PHYSICS_BODY_INCOMPLETE",
            Self::BodyNotKinematic { .. } => "PHYSICS_BODY_NOT_KINEMATIC",
            Self::PoseConflict { .. } => "PHYSICS_POSE_CONFLICT",
            Self::InvalidPose { .. } => "PHYSICS_INVALID_POSE",
            Self::NoAssetStore { .. } => "PHYSICS_NO_ASSET_STORE",
            Self::Asset { source, .. } => source.code(),
        }
    }
}

impl From<PhysicsError> for engine_core::scheduler::SystemError {
    fn from(e: PhysicsError) -> Self {
        Self::new(e.code(), e.to_string()).with_entity(e.entity())
    }
}
