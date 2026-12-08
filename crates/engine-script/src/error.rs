#[derive(Debug, thiserror::Error)]
pub enum ScriptError {
    #[error("failed to read script file '{path}': {source}")]
    ReadFailed {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to load script '{path}': {source}")]
    LoadFailed {
        path: String,
        #[source]
        source: mlua::Error,
    },
    /// A script that ran past its instruction or memory budget: an endless
    /// loop, say.
    #[error("script '{path}' ran past its budget of {limit} {budget} {during}")]
    BudgetExceeded {
        path: String,
        during: String,
        budget: &'static str,
        limit: u64,
    },
    #[error("script '{path}' has no function named '{function}'")]
    UnknownFunction { path: String, function: String },
    #[error("script '{path}' function '{function}' failed for entity '{entity}': {source}")]
    RuntimeFailed {
        path: String,
        function: String,
        entity: String,
        #[source]
        source: Box<mlua::Error>,
    },
    #[error(
        "script '{path}' function '{function}' returned a value entity '{entity}' couldn't be updated with: {source}"
    )]
    ResultDecodeFailed {
        path: String,
        function: String,
        entity: String,
        #[source]
        source: Box<mlua::Error>,
    },
    #[error(
        "script '{path}' function '{function}' returned an unknown component '{component}' for entity '{entity}'"
    )]
    UnknownComponent {
        path: String,
        function: String,
        entity: String,
        component: String,
    },
    #[error(
        "script '{path}' function '{function}' returned component '{component}' for entity '{entity}' that failed to deserialize: {source}"
    )]
    ComponentDeserializeFailed {
        path: String,
        function: String,
        entity: String,
        component: String,
        #[source]
        source: serde_json::Error,
    },
    /// What a script returned would leave the entity with a component
    /// without what it needs (ADR-0064, ADR-0080): a `MeshRef` without a
    /// `Material`, say. Nothing is written.
    #[error(
        "script '{path}' function '{function}' would leave entity '{entity}' with a {component} but no {}",
        .missing.join(" or ")
    )]
    MissingComponent {
        path: String,
        function: String,
        entity: String,
        component: String,
        missing: Vec<String>,
    },
    /// What a script returned would leave the entity with components that
    /// can't go together (ADR-0078, ADR-0080): a `Collider` on a
    /// `Scatter`, say. Nothing is written.
    #[error(
        "script '{path}' function '{function}' would leave entity '{entity}' with a {component} and a {}, which can't go together",
        .conflicts.join(" and a ")
    )]
    ComponentConflict {
        path: String,
        function: String,
        entity: String,
        component: String,
        conflicts: Vec<String>,
    },
}

impl ScriptError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::ReadFailed { .. } => "SCRIPT_READ_ERROR",
            Self::LoadFailed { .. } => "SCRIPT_LOAD_ERROR",
            Self::BudgetExceeded { .. } => "SCRIPT_BUDGET_EXCEEDED",
            Self::UnknownFunction { .. } => "SCRIPT_UNKNOWN_FUNCTION",
            Self::RuntimeFailed { .. } => "SCRIPT_RUNTIME_ERROR",
            Self::ResultDecodeFailed { .. } => "SCRIPT_RESULT_ERROR",
            Self::UnknownComponent { .. } => "SCRIPT_UNKNOWN_COMPONENT",
            Self::ComponentDeserializeFailed { .. } => "SCRIPT_COMPONENT_ERROR",
            Self::MissingComponent { .. } => "SCRIPT_MISSING_COMPONENT",
            Self::ComponentConflict { .. } => "SCRIPT_COMPONENT_CONFLICT",
        }
    }
}
