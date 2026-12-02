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
            }
        );
    }
}
