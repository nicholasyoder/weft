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
/// `wind` (ADR-0082) bends what has a `Sway` component, in gusts that
/// travel across the scene, off by default.
///
/// `ambient_occlusion` (ADR-0105) darkens the environment's light where
/// nearby surfaces hide the sky from each other, off by default.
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
    /// Wind (ADR-0082), `[environment.wind]`. Off at its default
    /// (`strength = 0`).
    pub wind: Wind,
    /// Screen-space ambient occlusion (ADR-0105),
    /// `[environment.ambient_occlusion]`. Off at its default
    /// (`strength = 0`).
    pub ambient_occlusion: AmbientOcclusion,
}

/// Screen-space ambient occlusion (ADR-0105),
/// `[environment.ambient_occlusion]`: the environment's light, diffuse and
/// reflected, darkened where the surfaces in view within `radius` of a
/// point hide the sky from it (a sleeve's folds, under a collar, where a
/// foot meets the ground). The lights' own light isn't changed: their
/// shadow maps do that.
///
/// A renderer's effect over what the camera sees, so a frame is still a
/// pure function of the world and the tick. Light probes are captured
/// without it.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AmbientOcclusion {
    /// 0 (off, the default: a frame is byte-identical to one without it)
    /// to 4. The share of the sky a point sees is raised to this power: 1
    /// is what's measured, 2 twice as dark, as a ratio.
    pub strength: f32,
    /// How far away, in metres, a surface can still hide the sky. 0.5 by
    /// default; 0.01 to 10.
    pub radius: f32,
    /// How many directions and distances it looks in per pixel.
    pub quality: AmbientOcclusionQuality,
}

/// How finely ambient occlusion is measured (ADR-0105): `"low"`,
/// `"medium"` (the default) or `"high"`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AmbientOcclusionQuality {
    /// 2 slices of 2 steps each way, 8 samples a pixel.
    Low,
    /// 3 slices of 3 steps each way, 18 samples a pixel.
    #[default]
    Medium,
    /// 6 slices of 4 steps each way, 48 samples a pixel.
    High,
}

impl AmbientOcclusion {
    /// None: what every scene has unless it sets a `strength`.
    pub const OFF: AmbientOcclusion = AmbientOcclusion {
        strength: 0.0,
        radius: 0.5,
        quality: AmbientOcclusionQuality::Medium,
    };

    /// Whether these settings can be drawn: what the renderer checks every
    /// frame, since a system can write them. The error names the field.
    pub fn validate(&self) -> Result<(), String> {
        if !(0.0..=4.0).contains(&self.strength) {
            return Err(format!(
                "ambient_occlusion.strength must be a number from 0 to 4 (got {})",
                self.strength
            ));
        }
        if !(0.01..=10.0).contains(&self.radius) {
            return Err(format!(
                "ambient_occlusion.radius must be from 0.01 to 10 metres (got {})",
                self.radius
            ));
        }
        Ok(())
    }
}

impl Default for AmbientOcclusion {
    fn default() -> Self {
        Self::OFF
    }
}

/// The wind (ADR-0082), `[environment.wind]`: what bends every mesh with a
/// `Sway`, and how hard.
///
/// It blows toward `direction` at `strength`, from 0 (still, the default:
/// nothing sways and a frame is byte-identical to one without wind) to 1,
/// the strongest wind a `Sway` describes (its `bend` and `detail` are
/// how far it moves at 1). Gusts come and go: a share `gust` of the
/// strength rises and falls in fronts `gust_size` metres apart that
/// travel downwind at `gust_speed`, so a gust is seen crossing the wood.
/// Each swaying thing also rocks at its own `Sway.frequency`, its phase
/// taken from where it stands.
///
/// The wind is part of the environment, so a system can write it (a
/// storm rising) and every world dump shows it. The motion follows the
/// sim's time, so a frame is a pure function of the world and the tick.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Wind {
    /// From 0 (off, the default) to 1, the strongest wind a `Sway` is
    /// tuned for. A gentle breeze is ~0.3.
    pub strength: f32,
    /// The horizontal direction it blows toward, `[x, z]` in the world;
    /// any length but zero. `[1, 0]` (toward +X) by default.
    pub direction: [f32; 2],
    /// How much of the strength comes and goes in gusts, from 0 (steady)
    /// to 1 (calm between gusts). 0.5 by default.
    pub gust: f32,
    /// How far apart gust fronts are, in metres. 40 by default; 1 to
    /// 10,000.
    pub gust_size: f32,
    /// How fast gusts travel downwind, in metres per second. 6 by
    /// default; finite and non-negative.
    pub gust_speed: f32,
}

impl Wind {
    /// No wind: what every scene has unless it sets a `strength`.
    pub const OFF: Wind = Wind {
        strength: 0.0,
        direction: [1.0, 0.0],
        gust: 0.5,
        gust_size: 40.0,
        gust_speed: 6.0,
    };

    /// Whether these settings can be drawn: what the renderer checks every
    /// frame, since a system can write them. The error names the field.
    pub fn validate(&self) -> Result<(), String> {
        let unit = |v: f32| v.is_finite() && (0.0..=1.0).contains(&v);
        if !unit(self.strength) {
            return Err(format!(
                "wind.strength must be a number from 0 to 1 (got {})",
                self.strength
            ));
        }
        let [x, z] = self.direction;
        if !(x.is_finite() && z.is_finite() && (x != 0.0 || z != 0.0)) {
            return Err(format!(
                "wind.direction must be two finite numbers, not both 0 (got {:?})",
                self.direction
            ));
        }
        if !unit(self.gust) {
            return Err(format!(
                "wind.gust must be a number from 0 to 1 (got {})",
                self.gust
            ));
        }
        if !(self.gust_size.is_finite() && (1.0..=10_000.0).contains(&self.gust_size)) {
            return Err(format!(
                "wind.gust_size must be from 1 to 10000 metres (got {})",
                self.gust_size
            ));
        }
        if !(self.gust_speed.is_finite() && self.gust_speed >= 0.0) {
            return Err(format!(
                "wind.gust_speed must be a finite, non-negative speed (got {})",
                self.gust_speed
            ));
        }
        Ok(())
    }
}

impl Default for Wind {
    fn default() -> Self {
        Self::OFF
    }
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
            wind: Wind::OFF,
            ambient_occlusion: AmbientOcclusion::OFF,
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
                wind: Wind {
                    strength: 0.0,
                    direction: [1.0, 0.0],
                    gust: 0.5,
                    gust_size: 40.0,
                    gust_speed: 6.0,
                },
                ambient_occlusion: AmbientOcclusion {
                    strength: 0.0,
                    radius: 0.5,
                    quality: AmbientOcclusionQuality::Medium,
                },
            }
        );
    }

    #[test]
    fn ambient_occlusion_defaults_off_and_refuses_unknown_keys_and_bad_values() {
        let parse = serde_json::from_str::<AmbientOcclusion>;
        let ao = parse(r#"{"strength": 1.5, "quality": "high"}"#).unwrap();
        assert_eq!(
            ao,
            AmbientOcclusion {
                strength: 1.5,
                radius: 0.5,
                quality: AmbientOcclusionQuality::High,
            }
        );
        assert!(ao.validate().is_ok() && AmbientOcclusion::OFF.validate().is_ok());
        assert_eq!(serde_json::to_value(&ao).unwrap()["quality"], "high");
        assert!(parse(r#"{"intensity": 1.0}"#).is_err());
        let error = parse(r#"{"quality": "ultra"}"#).unwrap_err().to_string();
        assert!(error.contains("medium"), "{error}");
        for (strength, radius, field) in [
            (-0.1, 0.5, "ambient_occlusion.strength"),
            (4.1, 0.5, "ambient_occlusion.strength"),
            (f32::NAN, 0.5, "ambient_occlusion.strength"),
            (1.0, 0.0, "ambient_occlusion.radius"),
            (1.0, 11.0, "ambient_occlusion.radius"),
            (1.0, f32::INFINITY, "ambient_occlusion.radius"),
            // Checked even when it's off.
            (0.0, f32::NAN, "ambient_occlusion.radius"),
        ] {
            let bad = AmbientOcclusion {
                strength,
                radius,
                ..AmbientOcclusion::OFF
            };
            let error = bad.validate().unwrap_err();
            assert!(error.starts_with(field), "{error}");
        }
    }

    #[test]
    fn wind_defaults_off_and_refuses_unknown_keys_and_bad_values() {
        let wind: Wind = serde_json::from_str(r#"{"strength": 0.3}"#).unwrap();
        assert_eq!(
            wind,
            Wind {
                strength: 0.3,
                ..Wind::OFF
            }
        );
        assert!(wind.validate().is_ok());
        assert!(serde_json::from_str::<Wind>(r#"{"strenght": 0.3}"#).is_err());
        for (bad, field) in [
            (
                Wind {
                    strength: 1.5,
                    ..Wind::OFF
                },
                "wind.strength",
            ),
            (
                Wind {
                    strength: f32::NAN,
                    ..Wind::OFF
                },
                "wind.strength",
            ),
            (
                Wind {
                    direction: [0.0, 0.0],
                    ..Wind::OFF
                },
                "wind.direction",
            ),
            (
                Wind {
                    direction: [f32::INFINITY, 0.0],
                    ..Wind::OFF
                },
                "wind.direction",
            ),
            (
                Wind {
                    gust: -0.1,
                    ..Wind::OFF
                },
                "wind.gust",
            ),
            (
                Wind {
                    gust_size: 0.5,
                    ..Wind::OFF
                },
                "wind.gust_size",
            ),
            (
                Wind {
                    gust_speed: -1.0,
                    ..Wind::OFF
                },
                "wind.gust_speed",
            ),
        ] {
            let error = bad.validate().unwrap_err();
            assert!(error.starts_with(field), "{error}");
        }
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
