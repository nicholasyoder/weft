use std::collections::BTreeMap;

use serde::Deserialize;

#[derive(Debug, Default, Deserialize)]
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

#[derive(Debug, Deserialize)]
pub(crate) struct EntityDef {
    pub name: String,
    #[serde(default)]
    pub components: BTreeMap<String, toml::Value>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct SystemDef {
    pub name: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct SceneDef {
    #[serde(default)]
    pub meta: Meta,
    #[serde(default)]
    pub audio: AudioMeta,
    #[serde(default)]
    pub environment: EnvironmentMeta,
    #[serde(default, rename = "entity")]
    pub entities: Vec<EntityDef>,
    #[serde(default, rename = "system")]
    pub systems: Vec<SystemDef>,
}
