/// `" (prefab 'x')"` for an entity expanded from a prefab, so a component
/// error names where the bad value may actually live. Empty otherwise, so
/// messages for plain entities are unchanged.
fn via(prefab: &Option<String>) -> String {
    prefab
        .as_ref()
        .map(|p| format!(" (prefab '{p}')"))
        .unwrap_or_default()
}

/// `" (included from 'a.toml' <- 'b.toml')"` for a library reached through
/// other libraries (ADR-0056), nearest includer first. Empty for a file the
/// scene lists itself.
fn included(from: &[String]) -> String {
    if from.is_empty() {
        return String::new();
    }
    let chain: Vec<String> = from.iter().rev().map(|f| format!("'{f}'")).collect();
    format!(" (included from {})", chain.join(" <- "))
}

/// For an entity expanded from a prefab and missing its `Transform`, how
/// to place it: an instance with no `Transform` anywhere in its layers has
/// none (ADR-0064), even when everything in it is in world coordinates.
fn placement_hint(prefab: &Option<String>, missing: &[String]) -> String {
    if prefab.is_some() && missing.iter().any(|m| m == "Transform") {
        " (give the instance or the prefab a Transform; \
         `components.Transform = {}` places it at the origin)"
            .to_string()
    } else {
        String::new()
    }
}

/// What placed an unknown prefab (ADR-0056).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrefabUser {
    /// An `[[entity]]` with `prefab`.
    Entity(String),
    /// A part of another prefab, with `prefab`.
    Part { prefab: String, part: String },
    /// The scene's `spawnable` list (ADR-0120).
    Spawnable,
    /// A call to `spawn_prefab` (ADR-0120).
    Spawn,
}

impl std::fmt::Display for PrefabUser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Entity(entity) => write!(f, "entity '{entity}' uses"),
            Self::Part { prefab, part } => write!(f, "prefab '{prefab}' part '{part}' places"),
            Self::Spawnable => write!(f, "`spawnable` lists"),
            Self::Spawn => write!(f, "the game spawned"),
        }
    }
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
    /// A `[fluid.<name>]` that isn't a fluid (ADR-0110).
    #[error("scene '{path}': [fluid.{fluid}] is invalid: {reason}")]
    InvalidFluid {
        path: String,
        fluid: String,
        reason: String,
    },
    /// A `Decal`, `DropletBurst`, `FluidVolume`, `Stream` or `LiquidBox` of a
    /// fluid that's neither built in nor defined by the scene (ADR-0110).
    #[error(
        "scene '{path}': entity '{entity}'{} names unknown fluid '{fluid}' (there are {})",
        via(.prefab), .available.join(", ")
    )]
    UnknownFluid {
        path: String,
        entity: String,
        prefab: Option<String>,
        fluid: String,
        available: Vec<String>,
    },
    /// An entity with a component that does nothing without others it
    /// lacks (ADR-0064): a `RigidBody` with no `Transform`, a `MeshRef`
    /// with no `Material`. The registry declares which
    /// (`ComponentRegistry::require`). `missing` is in declaration order.
    #[error(
        "scene '{path}': entity '{entity}'{} has {component} but no {}: {component} needs {}{}",
        via(.prefab),
        .missing.join(" or "),
        .missing.join(" and "),
        placement_hint(.prefab, .missing)
    )]
    MissingComponent {
        path: String,
        entity: String,
        /// The prefab the entity was expanded from, if any (ADR-0035).
        prefab: Option<String>,
        component: String,
        missing: Vec<String>,
    },
    /// An entity with a component and one it can't be combined with
    /// (ADR-0078): a `Scatter` draws its mesh at every placement, but a
    /// collider, a light or a sound would act once, at the entity.
    #[error(
        "scene '{path}': entity '{entity}' has {component} and {}, which can't go together: {component} draws its mesh at every placement, but {} would act once, at the entity",
        .conflicts.join(" and "), .conflicts.join(" and ")
    )]
    ComponentConflict {
        path: String,
        entity: String,
        prefab: Option<String>,
        component: String,
        conflicts: Vec<String>,
    },
    #[error("scene '{path}': references unknown system '{system}'")]
    UnknownSystem { path: String, system: String },
    /// A `prefab_files` entry that can't be read. `file` is the resolved
    /// path (relative entries resolve against the directory of the file
    /// that lists them). `included_from` is the chain of library files
    /// that led to it, outermost first; empty when the scene lists it.
    #[error(
        "scene '{path}': failed to read prefab file '{file}'{}: {source}",
        included(.included_from)
    )]
    PrefabReadFailed {
        path: String,
        file: String,
        included_from: Vec<String>,
        #[source]
        source: std::io::Error,
    },
    #[error(
        "scene '{path}': failed to parse prefab file '{file}'{}: {source}",
        included(.included_from)
    )]
    PrefabParseFailed {
        path: String,
        file: String,
        included_from: Vec<String>,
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
    /// A `prefab` that names nothing: on an `[[entity]]`, or on a part of
    /// another prefab (ADR-0056).
    #[error(
        "scene '{path}': {used_by} unknown prefab '{prefab}' (defined: {})",
        if .available.is_empty() { "none".to_string() } else { .available.join(", ") }
    )]
    UnknownPrefab {
        path: String,
        used_by: PrefabUser,
        prefab: String,
        /// Every prefab the scene can see, sorted.
        available: Vec<String>,
    },
    /// A prefab spawned while the sim runs that the scene's `spawnable`
    /// doesn't list (ADR-0120): a package wouldn't have its assets.
    #[error(
        "scene '{path}': the game spawned prefab '{prefab}', which the scene doesn't list in `spawnable` (listed: {})",
        if .spawnable.is_empty() { "none".to_string() } else { .spawnable.join(", ") }
    )]
    NotSpawnable {
        path: String,
        prefab: String,
        spawnable: Vec<String>,
    },
    /// A prefab definition that can't be expanded: it defines nothing, its
    /// parts' names are empty, duplicated, or contain `/`, or a part that
    /// places another prefab overrides it in a way an instance couldn't
    /// (`part` names that part, ADR-0056).
    #[error("scene '{path}': prefab '{prefab}' {reason}")]
    InvalidPrefab {
        path: String,
        prefab: String,
        part: Option<String>,
        reason: String,
    },
    /// Prefabs that place each other in a loop (ADR-0056). `chain` starts
    /// and ends with the same prefab.
    #[error("scene '{path}': prefabs place each other in a cycle: {}", .chain.join(" -> "))]
    PrefabCycle { path: String, chain: Vec<String> },
    /// Library files that include each other in a loop (ADR-0056). `chain`
    /// starts at the scene and ends with the file included a second time.
    #[error(
        "scene '{path}': prefab files include each other in a cycle: {}",
        .chain.join(" -> ")
    )]
    PrefabIncludeCycle { path: String, chain: Vec<String> },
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
    /// A `Grounded` placement in a scene with no `Terrain` to settle it on
    /// (ADR-0075). `entity` is the first one.
    #[error(
        "scene '{path}': entity '{entity}' is Grounded, but the scene has no Terrain to settle it on"
    )]
    GroundNoTerrain { path: String, entity: String },
    /// A `ChildOf` that can't be placed (ADR-0125), found as the scene
    /// loads or a prefab is spawned: the same codes as in a tick.
    #[error("scene '{path}': {source}")]
    Hierarchy {
        path: String,
        source: engine_core::SystemError,
    },
    /// A `Grounded` placement with a foot (or, without feet, its origin)
    /// past every terrain's edge. `point` is the foot's world x and z;
    /// `placement` the scatter placement's index (ADR-0078), for one.
    #[error(
        "scene '{path}': entity '{entity}'{} is Grounded, but its foot at x = {}, z = {} is off every terrain",
        .placement.map(|i| format!("'s placement {i}")).unwrap_or_default(), .point[0], .point[1]
    )]
    GroundOffTerrain {
        path: String,
        entity: String,
        placement: Option<usize>,
        point: [f32; 2],
    },
    /// A terrain's heightmap that can't be read while settling `Grounded`
    /// placements on it.
    #[error(
        "scene '{path}': can't settle Grounded entities on terrain '{terrain}': its heightmap '{hash}' failed to load: {source}"
    )]
    GroundHeightmap {
        path: String,
        terrain: String,
        hash: String,
        /// Boxed, as `PrefabParseFailed`'s is: an asset error is large.
        #[source]
        source: Box<engine_assets::AssetError>,
    },
    /// A world with `Grounded` placements settled without an `AssetsDir`
    /// to read its terrains' heightmaps from: a `Sim` built in Rust.
    #[error(
        "scene '{path}': can't settle Grounded entities: no AssetsDir resource to read the terrain's heightmap from"
    )]
    GroundNoAssetStore { path: String },
}

impl SceneError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::ReadFailed { .. } => "SCENE_READ_ERROR",
            Self::ParseFailed { .. } => "SCENE_PARSE_ERROR",
            Self::UnknownComponent { .. } => "SCENE_UNKNOWN_COMPONENT",
            Self::ComponentDeserializeFailed { .. } => "SCENE_COMPONENT_ERROR",
            Self::MissingComponent { .. } => "SCENE_MISSING_COMPONENT",
            Self::ComponentConflict { .. } => "SCENE_COMPONENT_CONFLICT",
            Self::UnknownSystem { .. } => "SCENE_UNKNOWN_SYSTEM",
            Self::PrefabReadFailed { .. } => "SCENE_PREFAB_READ_ERROR",
            Self::PrefabParseFailed { .. } => "SCENE_PREFAB_PARSE_ERROR",
            Self::DuplicatePrefab { .. } => "SCENE_DUPLICATE_PREFAB",
            Self::UnknownPrefab { .. } => "SCENE_UNKNOWN_PREFAB",
            Self::NotSpawnable { .. } => "SCENE_PREFAB_NOT_SPAWNABLE",
            Self::InvalidPrefab { .. } => "SCENE_PREFAB_ERROR",
            Self::InvalidInstance { .. } => "SCENE_PREFAB_INSTANCE_ERROR",
            Self::PrefabCycle { .. } => "SCENE_PREFAB_CYCLE",
            Self::PrefabIncludeCycle { .. } => "SCENE_PREFAB_INCLUDE_CYCLE",
            Self::InvalidFluid { .. } => "SCENE_INVALID_FLUID",
            Self::UnknownFluid { .. } => "SCENE_UNKNOWN_FLUID",
            Self::Hierarchy { source, .. } => source.code,
            Self::GroundNoTerrain { .. } => "SCENE_GROUND_NO_TERRAIN",
            Self::GroundOffTerrain { .. } => "SCENE_GROUND_OFF_TERRAIN",
            Self::GroundHeightmap { .. } => "SCENE_GROUND_HEIGHTMAP_ERROR",
            Self::GroundNoAssetStore { .. } => "SCENE_GROUND_NO_ASSET_STORE",
        }
    }

    /// The entity at fault, by name, when there is one.
    pub fn entity(&self) -> Option<&str> {
        match self {
            Self::UnknownComponent { entity, .. }
            | Self::ComponentDeserializeFailed { entity, .. }
            | Self::UnknownFluid { entity, .. }
            | Self::MissingComponent { entity, .. }
            | Self::ComponentConflict { entity, .. }
            | Self::InvalidInstance { entity, .. }
            | Self::GroundNoTerrain { entity, .. }
            | Self::GroundOffTerrain { entity, .. }
            | Self::UnknownPrefab {
                used_by: PrefabUser::Entity(entity),
                ..
            } => Some(entity),
            Self::GroundHeightmap { terrain, .. } => Some(terrain),
            Self::Hierarchy { source, .. } => source.entity.as_deref(),
            _ => None,
        }
    }
}

/// So a system that spawns prefabs (ADR-0120) can pass a failure on.
impl From<SceneError> for engine_core::scheduler::SystemError {
    fn from(e: SceneError) -> Self {
        let error = Self::new(e.code(), e.to_string());
        match e.entity() {
            Some(entity) => error.with_entity(entity),
            None => error,
        }
    }
}
