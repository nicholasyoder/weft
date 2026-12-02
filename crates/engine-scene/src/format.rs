use std::collections::BTreeMap;

use serde::Deserialize;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Meta {
    pub dt: Option<f32>,
}

fn default_volume() -> f32 {
    1.0
}

/// Scene-authorable mixer group volumes (see ADR-0016) — a fourth
/// top-level table alongside `meta`/`entity`/`system`, mirroring `Meta`'s
/// own "all fields optional, sensible defaults" shape so every existing
/// scene file keeps working unchanged (implicit full volume).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AudioMeta {
    #[serde(default = "default_volume")]
    pub master: f32,
    #[serde(default = "default_volume")]
    pub music: f32,
    #[serde(default = "default_volume")]
    pub sfx: f32,
}

impl Default for AudioMeta {
    fn default() -> Self {
        Self {
            master: default_volume(),
            music: default_volume(),
            sfx: default_volume(),
        }
    }
}

fn default_sky_color() -> [f32; 3] {
    [0.35, 0.45, 0.6]
}

fn default_ground_color() -> [f32; 3] {
    [0.25, 0.22, 0.18]
}

fn default_ambient_intensity() -> f32 {
    0.35
}

fn default_map_lighting_clamp() -> f32 {
    16.0
}

/// Scene-authorable environment lighting (ADR-0021, ADR-0025, ADR-0031) —
/// a fifth top-level table alongside `meta`/`audio`/`entity`/`system`.
/// Every field is optional. Defaults are literal-duplicated from
/// `engine_types::EnvironmentSettings::default()` (same stylistic
/// convention `AudioMeta`/`AudioSettings` already established) — keep the
/// two in sync if either is retuned.
///
/// Parsed through [`RawEnvironmentMeta`] so a table that sets `map` *and*
/// a hemisphere field (`sky_color`, `ground_color`, `intensity`) fails as
/// `SCENE_PARSE_ERROR`: with a map, the map is the environment and those
/// fields would silently do nothing.
#[derive(Debug, Deserialize)]
#[serde(try_from = "RawEnvironmentMeta")]
pub(crate) struct EnvironmentMeta {
    pub sky_color: [f32; 3],
    pub ground_color: [f32; 3],
    pub intensity: f32,
    /// HDR environment-map content hash (ADR-0025).
    pub map: Option<String>,
    pub map_intensity: f32,
    /// Degrees around `+Y`.
    pub map_rotation: f32,
    pub map_lighting_clamp: f32,
}

/// `[environment]` exactly as written, before defaults.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawEnvironmentMeta {
    sky_color: Option<[f32; 3]>,
    ground_color: Option<[f32; 3]>,
    intensity: Option<f32>,
    map: Option<String>,
    map_intensity: Option<f32>,
    map_rotation: Option<f32>,
    map_lighting_clamp: Option<f32>,
}

impl TryFrom<RawEnvironmentMeta> for EnvironmentMeta {
    type Error = String;

    fn try_from(raw: RawEnvironmentMeta) -> Result<Self, String> {
        if raw.map.is_some() {
            let hemisphere = [
                ("sky_color", raw.sky_color.is_some()),
                ("ground_color", raw.ground_color.is_some()),
                ("intensity", raw.intensity.is_some()),
            ];
            if let Some((name, _)) = hemisphere.iter().find(|(_, set)| *set) {
                return Err(format!(
                    "[environment] sets both `map` and `{name}`: with a map, the map lights the \
                     scene (scale it with `map_intensity`), and the hemisphere fields only \
                     describe the fallback environment for scenes without one"
                ));
            }
        } else {
            let map_only = [
                ("map_intensity", raw.map_intensity.is_some()),
                ("map_rotation", raw.map_rotation.is_some()),
                ("map_lighting_clamp", raw.map_lighting_clamp.is_some()),
            ];
            if let Some((name, _)) = map_only.iter().find(|(_, set)| *set) {
                return Err(format!(
                    "[environment] sets `{name}` without a `map` for it to apply to"
                ));
            }
        }
        Ok(Self {
            sky_color: raw.sky_color.unwrap_or_else(default_sky_color),
            ground_color: raw.ground_color.unwrap_or_else(default_ground_color),
            intensity: raw.intensity.unwrap_or_else(default_ambient_intensity),
            map: raw.map,
            map_intensity: raw.map_intensity.unwrap_or_else(default_map_intensity),
            map_rotation: raw.map_rotation.unwrap_or(0.0),
            map_lighting_clamp: raw
                .map_lighting_clamp
                .unwrap_or_else(default_map_lighting_clamp),
        })
    }
}

fn default_map_intensity() -> f32 {
    1.0
}

impl Default for EnvironmentMeta {
    fn default() -> Self {
        Self {
            sky_color: default_sky_color(),
            ground_color: default_ground_color(),
            intensity: default_ambient_intensity(),
            map: None,
            map_intensity: default_map_intensity(),
            map_rotation: 0.0,
            map_lighting_clamp: default_map_lighting_clamp(),
        }
    }
}

/// One `[[entity]]`. With `prefab`, it's an instance: `components` and
/// `parts` are overrides on the prefab's (ADR-0035); without, `components`
/// is the whole entity. Unknown keys are denied, so a misspelled `prefab`
/// fails instead of spawning an empty entity.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EntityDef {
    pub name: String,
    pub prefab: Option<String>,
    #[serde(default)]
    pub components: BTreeMap<String, toml::Value>,
    /// Per-part overrides for a multi-part prefab instance, by part name.
    #[serde(default)]
    pub parts: BTreeMap<String, PartOverrideDef>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PartOverrideDef {
    #[serde(default)]
    pub components: BTreeMap<String, toml::Value>,
}

/// One `[prefab.<name>]` (ADR-0035). `components` alone is a one-entity
/// prefab. With `[[prefab.<name>.part]]`s, each part is one entity, and
/// `components` is shared by every part.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PrefabDef {
    #[serde(default)]
    pub components: BTreeMap<String, toml::Value>,
    #[serde(default, rename = "part")]
    pub parts: Vec<PartDef>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PartDef {
    pub name: String,
    #[serde(default)]
    pub components: BTreeMap<String, toml::Value>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SystemDef {
    pub name: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SceneDef {
    /// Prefab library files, relative to the scene file's directory.
    #[serde(default)]
    pub prefab_files: Vec<String>,
    #[serde(default)]
    pub meta: Meta,
    #[serde(default)]
    pub audio: AudioMeta,
    #[serde(default)]
    pub environment: EnvironmentMeta,
    #[serde(default, rename = "prefab")]
    pub prefabs: BTreeMap<String, PrefabDef>,
    #[serde(default, rename = "entity")]
    pub entities: Vec<EntityDef>,
    #[serde(default, rename = "system")]
    pub systems: Vec<SystemDef>,
}

/// A prefab library file: `[prefab.<name>]` tables and nothing else. In
/// particular no `prefab_files`, so libraries can't include each other and
/// there are no include cycles to detect (ADR-0035).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PrefabFileDef {
    #[serde(default, rename = "prefab")]
    pub prefabs: BTreeMap<String, PrefabDef>,
}
