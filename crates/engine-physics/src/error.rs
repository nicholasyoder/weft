/// Physics failures a scene, script, or Rust caller can cause. Surfaced
/// through `physics_step`'s `SystemError` (ADR-0017), so on the CLI/MCP
/// they arrive as `{code, message, context: {system, tick}}`.
#[derive(Debug, thiserror::Error)]
pub enum PhysicsError {
    /// A `Collider` that [`crate::Collider::validate`] rejects, reaching
    /// `physics_step` without going through scene loading (which already
    /// rejects it as `SCENE_COMPONENT_ERROR`): built in Rust, say.
    #[error("entity {entity} has an invalid Collider: {reason}")]
    InvalidCollider { entity: String, reason: String },
}

impl PhysicsError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidCollider { .. } => "PHYSICS_INVALID_COLLIDER",
        }
    }
}

impl From<PhysicsError> for engine_core::scheduler::SystemError {
    fn from(e: PhysicsError) -> Self {
        Self::new(e.code(), e.to_string())
    }
}
