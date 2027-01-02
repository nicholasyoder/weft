use std::collections::BTreeMap;

use serde::Deserialize;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Meta {
    /// Seconds per tick: finite and positive, or the scene fails to load
    /// (`SCENE_PARSE_ERROR`). An infinite one panicked the live audio
    /// clock; zero or negative ones froze or reversed time.
    #[serde(default, deserialize_with = "positive_dt")]
    pub dt: Option<f32>,
}

fn positive_dt<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
    let dt = f32::deserialize(d)?;
    if dt.is_finite() && dt > 0.0 {
        Ok(Some(dt))
    } else {
        Err(serde::de::Error::custom(format!(
            "[meta] dt must be a finite, positive number of seconds (got {dt})"
        )))
    }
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
    #[serde(default = "default_volume")]
    pub ambience: f32,
    /// ADR-0115.
    #[serde(default, deserialize_with = "share")]
    pub muffled: f32,
    #[serde(default = "default_muffled_cutoff", deserialize_with = "cutoff")]
    pub muffled_cutoff: f32,
    #[serde(default = "default_muffled_volume", deserialize_with = "share")]
    pub muffled_volume: f32,
    #[serde(default, deserialize_with = "share")]
    pub reverb: f32,
    #[serde(default = "default_reverb_room", deserialize_with = "reverb_room")]
    pub reverb_room: f32,
    #[serde(default = "default_reverb_damping", deserialize_with = "share")]
    pub reverb_damping: f32,
}

fn default_muffled_cutoff() -> f32 {
    engine_core::DEFAULT_MUFFLED_CUTOFF
}
fn default_muffled_volume() -> f32 {
    engine_core::DEFAULT_MUFFLED_VOLUME
}
fn default_reverb_room() -> f32 {
    engine_core::DEFAULT_REVERB_ROOM
}
fn default_reverb_damping() -> f32 {
    engine_core::DEFAULT_REVERB_DAMPING
}

fn within<'de, D: serde::Deserializer<'de>>(d: D, [lo, hi]: [f32; 2]) -> Result<f32, D::Error> {
    let v = f32::deserialize(d)?;
    match v.is_finite() && (lo..=hi).contains(&v) {
        true => Ok(v),
        false => Err(serde::de::Error::custom(format!(
            "[audio] muffled, muffled_volume, reverb and reverb_damping must be from 0 to 1, \
             reverb_room from 0 to 0.98, and muffled_cutoff from 20 to 20000 (got {v}, for one \
             from {lo} to {hi})"
        ))),
    }
}
fn share<'de, D: serde::Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
    within(d, [0.0, 1.0])
}
fn cutoff<'de, D: serde::Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
    within(d, engine_core::MUFFLED_CUTOFFS)
}
fn reverb_room<'de, D: serde::Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
    within(d, engine_core::REVERB_ROOMS)
}

impl Default for AudioMeta {
    fn default() -> Self {
        Self {
            master: default_volume(),
            music: default_volume(),
            sfx: default_volume(),
            ambience: default_volume(),
            muffled: 0.0,
            muffled_cutoff: default_muffled_cutoff(),
            muffled_volume: default_muffled_volume(),
            reverb: 0.0,
            reverb_room: default_reverb_room(),
            reverb_damping: default_reverb_damping(),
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
/// fields would silently do nothing. The same goes for a key that needs
/// something absent: a `map_*`, `sun_disc_*` or `ground_albedo` key
/// without `map` (only a map draws a sky to put the disc in, ADR-0042, and
/// the fallback environment has its own `ground_color`, ADR-0045), and a `map_b_*` key or
/// `map_blend` without `map_b` (ADR-0040). Such a key written at its
/// default is accepted, since it changes nothing: the world dump prints
/// every key, so a dumped environment writes back once its `null`s are
/// dropped.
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
    /// Second map to crossfade toward (ADR-0040), and its own settings.
    pub map_b: Option<String>,
    pub map_b_intensity: f32,
    pub map_b_rotation: f32,
    pub map_b_lighting_clamp: f32,
    /// 0 = only `map`, 1 = only `map_b`.
    pub map_blend: f32,
    /// The sun disc at the shadow-casting light (ADR-0042): angular
    /// diameter in degrees, and a radiance multiplier.
    pub sun_disc_size: f32,
    pub sun_disc_intensity: f32,
    /// A lit ground standing in for the map below its horizon, in the
    /// lighting only (ADR-0045).
    pub ground_albedo: Option<[f32; 3]>,
    /// Distance haze (ADR-0071), `[environment.haze]`: valid with or
    /// without a map, every key optional, off unless `density > 0`.
    pub haze: engine_core::Haze,
    /// Wind (ADR-0082), `[environment.wind]`: every key optional, off
    /// unless `strength > 0`.
    pub wind: engine_core::Wind,
    /// Ambient occlusion (ADR-0105), `[environment.ambient_occlusion]`:
    /// every key optional, off unless `strength > 0`.
    pub ambient_occlusion: engine_core::AmbientOcclusion,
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
    map_b: Option<String>,
    map_b_intensity: Option<f32>,
    map_b_rotation: Option<f32>,
    map_b_lighting_clamp: Option<f32>,
    map_blend: Option<f32>,
    sun_disc_size: Option<f32>,
    sun_disc_intensity: Option<f32>,
    ground_albedo: Option<[f32; 3]>,
    haze: Option<engine_core::Haze>,
    wind: Option<engine_core::Wind>,
    ambient_occlusion: Option<engine_core::AmbientOcclusion>,
}

impl TryFrom<RawEnvironmentMeta> for EnvironmentMeta {
    type Error = String;

    fn try_from(raw: RawEnvironmentMeta) -> Result<Self, String> {
        // A key that only applies with (or without) a map may still be
        // written at its default, which is what the world dump prints for
        // it: a dumped environment then loads back as it is. Any other
        // value would silently do nothing, so it fails.
        fn differs<T: PartialEq>(value: &Option<T>, default: T) -> bool {
            value.as_ref().is_some_and(|v| *v != default)
        }
        if raw.map.is_some() {
            let hemisphere = [
                ("sky_color", differs(&raw.sky_color, default_sky_color())),
                (
                    "ground_color",
                    differs(&raw.ground_color, default_ground_color()),
                ),
                (
                    "intensity",
                    differs(&raw.intensity, default_ambient_intensity()),
                ),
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
                (
                    "map_intensity",
                    differs(&raw.map_intensity, default_map_intensity()),
                ),
                ("map_rotation", differs(&raw.map_rotation, 0.0)),
                (
                    "map_lighting_clamp",
                    differs(&raw.map_lighting_clamp, default_map_lighting_clamp()),
                ),
                ("map_b", raw.map_b.is_some()),
                (
                    "sun_disc_size",
                    differs(&raw.sun_disc_size, default_sun_disc_size()),
                ),
                ("sun_disc_intensity", differs(&raw.sun_disc_intensity, 1.0)),
                ("ground_albedo", raw.ground_albedo.is_some()),
            ];
            if let Some((name, _)) = map_only.iter().find(|(_, set)| *set) {
                return Err(format!(
                    "[environment] sets `{name}` without a `map` for it to apply to"
                ));
            }
        }
        if raw.map_b.is_none() {
            let map_b_only = [
                (
                    "map_b_intensity",
                    differs(&raw.map_b_intensity, default_map_intensity()),
                ),
                ("map_b_rotation", differs(&raw.map_b_rotation, 0.0)),
                (
                    "map_b_lighting_clamp",
                    differs(&raw.map_b_lighting_clamp, default_map_lighting_clamp()),
                ),
                ("map_blend", differs(&raw.map_blend, 0.0)),
            ];
            if let Some((name, _)) = map_b_only.iter().find(|(_, set)| *set) {
                return Err(format!(
                    "[environment] sets `{name}` without a `map_b` for it to apply to"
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
            map_b: raw.map_b,
            map_b_intensity: raw.map_b_intensity.unwrap_or_else(default_map_intensity),
            map_b_rotation: raw.map_b_rotation.unwrap_or(0.0),
            map_b_lighting_clamp: raw
                .map_b_lighting_clamp
                .unwrap_or_else(default_map_lighting_clamp),
            map_blend: raw.map_blend.unwrap_or(0.0),
            sun_disc_size: raw.sun_disc_size.unwrap_or_else(default_sun_disc_size),
            sun_disc_intensity: raw.sun_disc_intensity.unwrap_or(1.0),
            ground_albedo: raw.ground_albedo,
            haze: raw.haze.unwrap_or_default(),
            wind: raw.wind.unwrap_or_default(),
            ambient_occlusion: raw.ambient_occlusion.unwrap_or_default(),
        })
    }
}

fn default_map_intensity() -> f32 {
    1.0
}

/// The real sun's angular diameter, in degrees.
fn default_sun_disc_size() -> f32 {
    0.53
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
            map_b: None,
            map_b_intensity: default_map_intensity(),
            map_b_rotation: 0.0,
            map_b_lighting_clamp: default_map_lighting_clamp(),
            map_blend: 0.0,
            sun_disc_size: default_sun_disc_size(),
            sun_disc_intensity: 1.0,
            ground_albedo: None,
            haze: engine_core::Haze::OFF,
            wind: engine_core::Wind::OFF,
            ambient_occlusion: engine_core::AmbientOcclusion::OFF,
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
    /// Per-part overrides for a multi-part prefab instance, by part path:
    /// `lid`, or `<part>/<subpart>` through a nested prefab (ADR-0056).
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
/// prefab. With `[[prefab.<name>.part]]`s, each part is one entity (or,
/// for a part that places another prefab, that prefab's entities;
/// ADR-0056), and `components` is shared by every part.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PrefabDef {
    #[serde(default)]
    pub components: BTreeMap<String, toml::Value>,
    #[serde(default, rename = "part")]
    pub parts: Vec<PartDef>,
}

/// One `[[prefab.<name>.part]]`. With `prefab`, the part is an instance of
/// that prefab (ADR-0056): `components` and `parts` are overrides on it,
/// exactly as on an `[[entity]]` instance. Without, `components` is the
/// part.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PartDef {
    pub name: String,
    pub prefab: Option<String>,
    #[serde(default)]
    pub components: BTreeMap<String, toml::Value>,
    /// Overrides on the placed prefab's parts, by part path.
    #[serde(default)]
    pub parts: BTreeMap<String, PartOverrideDef>,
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
    /// The prefabs the game may spawn while it runs (ADR-0120).
    #[serde(default)]
    pub spawnable: Vec<String>,
    #[serde(default)]
    pub meta: Meta,
    #[serde(default)]
    pub audio: AudioMeta,
    #[serde(default)]
    pub environment: EnvironmentMeta,
    /// `[fluid.<name>]` (ADR-0110): profiles over the built-in ones, read
    /// by `Fluids::define`.
    #[serde(default, rename = "fluid")]
    pub fluids: BTreeMap<String, toml::Value>,
    #[serde(default, rename = "prefab")]
    pub prefabs: BTreeMap<String, PrefabDef>,
    #[serde(default, rename = "entity")]
    pub entities: Vec<EntityDef>,
    #[serde(default, rename = "system")]
    pub systems: Vec<SystemDef>,
}

/// A prefab library file: `[prefab.<name>]` tables, and the other
/// libraries it includes, resolved against its own directory (ADR-0056).
/// No entities, systems or settings.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PrefabFileDef {
    #[serde(default)]
    pub prefab_files: Vec<String>,
    #[serde(default, rename = "prefab")]
    pub prefabs: BTreeMap<String, PrefabDef>,
}
