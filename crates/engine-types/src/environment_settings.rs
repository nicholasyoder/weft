/// Scene-wide environment lighting, carried as a `Resources` entry (see
/// `Resources`, ADR-0008's precedent). Populated from a scene file's
/// `[environment]` table by `engine_scene::load` (defaulting to a mild
/// cool-sky/warm-ground pair for scenes/scenarios that don't author one) —
/// lives here rather than in `engine-scene` or `engine-render` because it's
/// produced by scene-loading and consumed by `engine-render`, the same
/// producer/consumer relationship `AudioSettings` already has with
/// `engine-audio`.
///
/// Surfaces are lit by image-based lighting (ADR-0031) from one of two
/// environments. With a `map`, the map is both the visible sky (ADR-0025)
/// and the light: `map_intensity` scales both, and `map_lighting_clamp`
/// cuts its sun out of the lighting. Without one, the environment is the
/// hemisphere gradient from `ground_color` (straight down) to `sky_color`
/// (straight up), scaled by `intensity`. The two are exclusive: a scene
/// file that sets a map *and* a hemisphere field is rejected at load.
///
/// A second map, `map_b`, can be crossfaded in (ADR-0040): `map_blend`
/// goes from 0 (only `map`) to 1 (only `map_b`) and moves the sky, the
/// diffuse irradiance and the specular reflections together. Each map has
/// its own intensity, rotation and lighting clamp. Both are prefiltered
/// the first frame they appear, so changing `map_blend` every tick (a
/// day/dusk cycle) only updates a uniform.
///
/// The visible sky clamps each map's texels at its lighting clamp too,
/// so a photographed sun never shows (or shows twice, mid-crossfade).
/// The sun on screen is a disc drawn at the shadow-casting directional
/// `Light` instead, `sun_disc_size` across (ADR-0042).
///
/// A map with no ground in it (Poly Haven's "puresky") still has sky
/// below its horizon, which would light every surface from below.
/// `ground_albedo` stands a lit ground in for it in the lighting (ADR-0045):
/// below the horizon, image-based lighting sees a uniform ground of
/// radiance `ground_albedo × (E_sun + E_sky) / π`, the irradiance an open
/// horizontal plane gets from every directional `Light` and from the
/// environment above the horizon, re-derived every frame so it follows a
/// day cycle. The visible sky is unchanged.
///
/// `haze` is aerial perspective (ADR-0071): exponential height fog that
/// fades what's far toward the sky's color, off by default.
///
/// `engine inspect` dumps it whole, as the world's `environment` key
/// (ADR-0041), field names as in `[environment]`, `null` for an absent
/// map.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct EnvironmentSettings {
    /// Fallback environment radiance straight up (`+Y`), used when
    /// there's no `map`.
    pub sky_color: [f32; 3],
    /// Fallback environment radiance straight down (`-Y`).
    pub ground_color: [f32; 3],
    /// Multiplier on the fallback environment (unused with a `map`).
    pub intensity: f32,
    /// Content hash of an imported `.hdr`/`.exr` equirectangular
    /// environment map (`engine import sky.hdr`), drawn behind all
    /// geometry. `None` keeps the flat clear color.
    pub map: Option<String>,
    /// Radiance multiplier applied to `map` (linear, not stops).
    pub map_intensity: f32,
    /// Rotation of `map` around the world `+Y` axis, in degrees —
    /// positive turns the sky counter-clockwise seen from above. Used to
    /// line an HDRI's sun up with the scene's directional light.
    pub map_rotation: f32,
    /// Radiance above this is scaled down to it before `map` lights
    /// surfaces (the visible sky is never clamped). An HDRI's sun is many
    /// thousands, so this leaves it to the scene's directional `Light`,
    /// which casts shadows; image-based lighting can't. Raise it for a map
    /// whose bright spots aren't represented by a `Light`.
    pub map_lighting_clamp: f32,
    /// Content hash of a second environment map to crossfade toward
    /// (ADR-0040). Only valid alongside `map`.
    pub map_b: Option<String>,
    /// `map_b`'s radiance multiplier, like `map_intensity`.
    pub map_b_intensity: f32,
    /// `map_b`'s rotation around `+Y` in degrees, like `map_rotation`.
    pub map_b_rotation: f32,
    /// `map_b`'s lighting clamp, like `map_lighting_clamp`.
    pub map_b_lighting_clamp: f32,
    /// How far the environment has faded from `map` (0) to `map_b` (1).
    /// Must be finite and in `[0, 1]`, and above 0 only with a `map_b`.
    pub map_blend: f32,
    /// Angular diameter, in degrees, of the sun disc the sky draws at the
    /// shadow-casting directional `Light` (ADR-0042). The real sun is
    /// 0.53°. 0 draws none. Only drawn with a `map`, since that's what
    /// draws the sky; each map's own sun is clamped out of it.
    pub sun_disc_size: f32,
    /// Multiplier on the disc's radiance, which is otherwise the light's
    /// `color × intensity` spread over the disc's solid angle (so the
    /// disc delivers the light's own irradiance). Below 1 lets a dim
    /// sun's color show through the tone map.
    pub sun_disc_intensity: f32,
    /// Diffuse reflectance (linear RGB, each in `[0, 1]`) of a ground that
    /// replaces the environment below the horizon in the lighting
    /// (ADR-0045). `None` lights from the map's own lower half, as before.
    /// Only valid with a `map`, since the fallback environment already has
    /// its own `ground_color`.
    pub ground_albedo: Option<[f32; 3]>,
    /// Distance haze (ADR-0071), `[environment.haze]`. Off at its default
    /// (`density = 0`).
    pub haze: Haze,
}

/// Aerial perspective (ADR-0071): exponential height fog between the
/// camera and every surface, `[environment.haze]`.
///
/// The fog's extinction at height `y` is `density · exp(−height_falloff ·
/// (y − base_height))` per metre. Along the view ray to a surface, past
/// `start_distance`, it's integrated exactly, giving a transmittance `T`, and the surface is drawn
/// as `T · surface + (1 − T) · inscatter`. The inscattered light is the
/// sky's own color in the view direction (`color = "sky"`: the
/// environment above the horizon, blurred, so a far ridge fades into the
/// sky behind it) or a fixed linear radiance, plus, with `sun_scatter`,
/// the shadow-casting sun's light scattered toward the eye (a
/// Henyey-Greenstein lobe of `sun_anisotropy`). The sky itself is never
/// hazed: it's already the view through the whole atmosphere.
///
/// Every field is optional in a scene. `density = 0` (the default) turns
/// it off, and the frame is then byte-identical to one without haze.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Haze {
    /// Extinction per metre at `base_height`. `T = exp(−density · d)`
    /// over a level distance `d` (without falloff): 0.002 fades 50% at
    /// 350 m. Finite and non-negative; 0 is off.
    pub density: f32,
    /// How fast the haze thins with height, per metre: it's `1/e` as
    /// dense `1 / height_falloff` metres above `base_height`. 0 (the
    /// default) is uniform. Finite and non-negative.
    pub height_falloff: f32,
    /// The height, in world metres, at which the extinction is `density`.
    pub base_height: f32,
    /// How far from the camera, in metres, the haze begins: the first
    /// `start_distance` of every view ray is clear. 0 by default. A start
    /// keeps an exaggerated haze, thick enough for a few hundred metres
    /// to recede, from veiling the shadows at the player's feet. Finite
    /// and non-negative.
    pub start_distance: f32,
    /// The inscattered light: `"sky"` (the default) or a linear radiance
    /// `[r, g, b]`.
    pub color: HazeColor,
    /// How much of the shadow-casting directional `Light` the haze
    /// scatters toward the eye, from 0 (none, the default) to 1 (all of
    /// its extinction is scattering of that sun). Finite and non-negative.
    pub sun_scatter: f32,
    /// The sun's scattering lobe, Henyey-Greenstein's `g`: 0 scatters
    /// evenly, toward 1 a tighter glow around the sun. 0.7 by default.
    /// Strictly between −1 and 1.
    pub sun_anisotropy: f32,
}

impl Haze {
    /// No haze: what every scene has unless it sets a `density`.
    pub const OFF: Haze = Haze {
        density: 0.0,
        height_falloff: 0.0,
        base_height: 0.0,
        start_distance: 0.0,
        color: HazeColor::Sky,
        sun_scatter: 0.0,
        sun_anisotropy: 0.7,
    };
}

impl Default for Haze {
    fn default() -> Self {
        Self::OFF
    }
}

/// What the haze scatters toward the eye, besides the sun (ADR-0071).
/// Written `"sky"` or `[r, g, b]`, and dumped the same way.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HazeColor {
    /// The environment's radiance above the horizon in the view
    /// direction (the horizon's, looking down), blurred over ~10°.
    Sky,
    /// A fixed linear radiance.
    Linear([f32; 3]),
}

impl serde::Serialize for HazeColor {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            HazeColor::Sky => serializer.serialize_str("sky"),
            HazeColor::Linear(rgb) => rgb.serialize(serializer),
        }
    }
}

impl<'de> serde::Deserialize<'de> for HazeColor {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Name(String),
            Linear([f32; 3]),
        }
        let bad = || {
            serde::de::Error::custom("haze `color` must be \"sky\" or a linear radiance [r, g, b]")
        };
        match Raw::deserialize(deserializer).map_err(|_: D::Error| bad())? {
            Raw::Name(name) if name == "sky" => Ok(HazeColor::Sky),
            Raw::Name(_) => Err(bad()),
            Raw::Linear(rgb) => Ok(HazeColor::Linear(rgb)),
        }
    }
}

impl Default for EnvironmentSettings {
    fn default() -> Self {
        Self {
            sky_color: [0.35, 0.45, 0.6],
            ground_color: [0.25, 0.22, 0.18],
            intensity: 0.35,
            map: None,
            map_intensity: 1.0,
            map_rotation: 0.0,
            map_lighting_clamp: 16.0,
            map_b: None,
            map_b_intensity: 1.0,
            map_b_rotation: 0.0,
            map_b_lighting_clamp: 16.0,
            map_blend: 0.0,
            sun_disc_size: 0.53,
            sun_disc_intensity: 1.0,
            ground_albedo: None,
            haze: Haze::OFF,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_a_mild_cool_sky_warm_ground_pair() {
        assert_eq!(
            EnvironmentSettings::default(),
            EnvironmentSettings {
                sky_color: [0.35, 0.45, 0.6],
                ground_color: [0.25, 0.22, 0.18],
                intensity: 0.35,
                map: None,
                map_intensity: 1.0,
                map_rotation: 0.0,
                map_lighting_clamp: 16.0,
                map_b: None,
                map_b_intensity: 1.0,
                map_b_rotation: 0.0,
                map_b_lighting_clamp: 16.0,
                map_blend: 0.0,
                sun_disc_size: 0.53,
                sun_disc_intensity: 1.0,
                ground_albedo: None,
                haze: Haze {
                    density: 0.0,
                    height_falloff: 0.0,
                    base_height: 0.0,
                    start_distance: 0.0,
                    color: HazeColor::Sky,
                    sun_scatter: 0.0,
                    sun_anisotropy: 0.7,
                },
            }
        );
    }

    #[test]
    fn haze_color_is_sky_or_a_linear_radiance_both_ways() {
        let sky: Haze = serde_json::from_str(r#"{"density": 0.002}"#).unwrap();
        assert_eq!(sky.color, HazeColor::Sky);
        assert_eq!(serde_json::to_value(sky.color).unwrap(), "sky");
        let rgb: Haze = serde_json::from_str(r#"{"color": [0.5, 0.6, 0.7]}"#).unwrap();
        assert_eq!(rgb.color, HazeColor::Linear([0.5, 0.6, 0.7]));
        assert_eq!(
            serde_json::to_value(rgb.color).unwrap(),
            serde_json::json!([0.5f32, 0.6f32, 0.7f32])
        );
        for bad in [
            r#"{"color": "fog"}"#,
            r#"{"color": [1, 2]}"#,
            r#"{"colour": "sky"}"#,
        ] {
            assert!(serde_json::from_str::<Haze>(bad).is_err(), "{bad}");
        }
    }
}
