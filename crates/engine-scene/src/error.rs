/// `" (prefab 'x')"` for an entity expanded from a prefab, so a component
/// error names where the bad value may actually live. Empty otherwise, so
/// messages for plain entities are unchanged.
fn via(prefab: &Option<String>) -> String {
    prefab
        .as_ref()
        .map(|p| format!(" (prefab '{p}')"))
        .unwrap_or_default()
}

#[derive(Debug, thiserror::Error)]
pub enum SceneError {
    #[error("failed to read scene file '{path}': {source}")]
    ReadFailed {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse scene file '{path}': {source}")]
    ParseFailed {
        path: String,
        #[source]
        source: toml::de::Error,
    },
    #[error(
        "scene '{path}': entity '{entity}'{} references unknown component '{component}'",
        via(.prefab)
    )]
    UnknownComponent {
        path: String,
        entity: String,
        /// The prefab the entity was expanded from, if any (ADR-0035).
        prefab: Option<String>,
        component: String,
    },
    #[error(
        "scene '{path}': entity '{entity}'{} component '{component}' failed to deserialize: {source}",
        via(.prefab)
    )]
    ComponentDeserializeFailed {
        path: String,
        entity: String,
        /// The prefab the entity was expanded from, if any (ADR-0035).
        prefab: Option<String>,
        component: String,
        #[source]
        source: serde_json::Error,
    },
    #[error("scene '{path}': references unknown system '{system}'")]
    UnknownSystem { path: String, system: String },
    /// A `prefab_files` entry that can't be read. `file` is the resolved
    /// path (relative entries resolve against the scene file's directory).
    #[error("scene '{path}': failed to read prefab file '{file}': {source}")]
    PrefabReadFailed {
        path: String,
        file: String,
        #[source]
        source: std::io::Error,
    },
    #[error("scene '{path}': failed to parse prefab file '{file}': {source}")]
    PrefabParseFailed {
        path: String,
        file: String,
        /// Boxed: a `toml` error is large, and this variant also carries
        /// the file, which would make every `Result<_, SceneError>` larger.
        #[source]
        source: Box<toml::de::Error>,
    },
    /// The same prefab name defined twice, in the scene and/or its prefab
    /// files. `defined_in` names both places.
    #[error(
        "scene '{path}': prefab '{prefab}' is defined more than once (in '{}' and '{}')",
        .defined_in[0], .defined_in[1]
    )]
    DuplicatePrefab {
        path: String,
        prefab: String,
        defined_in: [String; 2],
    },
    #[error(
        "scene '{path}': entity '{entity}' uses unknown prefab '{prefab}' (defined: {})",
        if .available.is_empty() { "none".to_string() } else { .available.join(", ") }
    )]
    UnknownPrefab {
        path: String,
        entity: String,
        prefab: String,
        /// Every prefab the scene can see, sorted.
        available: Vec<String>,
    },
    /// A prefab definition that can't be expanded: it defines nothing, or
    /// its parts' names are empty, duplicated, or contain `/`.
    #[error("scene '{path}': prefab '{prefab}' {reason}")]
    InvalidPrefab {
        path: String,
        prefab: String,
        reason: String,
    },
    /// An entity that instantiates a prefab in a way that can't be
    /// expanded: overrides on a part that doesn't exist, a non-`Transform`
    /// override on a multi-part instance, `parts` without a prefab, or a
    /// placement whose composed `Transform` would shear.
    #[error("scene '{path}': entity '{entity}' {reason}")]
    InvalidInstance {
        path: String,
        entity: String,
        prefab: Option<String>,
        part: Option<String>,
        reason: String,
    },
}

impl SceneError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::ReadFailed { .. } => "SCENE_READ_ERROR",
            Self::ParseFailed { .. } => "SCENE_PARSE_ERROR",
            Self::UnknownComponent { .. } => "SCENE_UNKNOWN_COMPONENT",
            Self::ComponentDeserializeFailed { .. } => "SCENE_COMPONENT_ERROR",
            Self::UnknownSystem { .. } => "SCENE_UNKNOWN_SYSTEM",
            Self::PrefabReadFailed { .. } => "SCENE_PREFAB_READ_ERROR",
            Self::PrefabParseFailed { .. } => "SCENE_PREFAB_PARSE_ERROR",
            Self::DuplicatePrefab { .. } => "SCENE_DUPLICATE_PREFAB",
            Self::UnknownPrefab { .. } => "SCENE_UNKNOWN_PREFAB",
            Self::InvalidPrefab { .. } => "SCENE_PREFAB_ERROR",
            Self::InvalidInstance { .. } => "SCENE_PREFAB_INSTANCE_ERROR",
        }
    }
}
