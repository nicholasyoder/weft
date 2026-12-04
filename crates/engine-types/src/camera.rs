//! The scene's camera: what `engine-render` draws from and what
//! `engine-audio` hears from (ADR-0062). It lives here, not in
//! `engine-render`, so the audio crate can read the listener's pose
//! without depending on the renderer; `engine-render` re-exports it, so
//! `engine_render::Camera` is unchanged.

use glam::Vec3;
use serde::{Deserialize, Serialize};

/// A camera looks from its entity's `Transform.position` toward `target`.
/// Using an explicit look-at point rather than `Transform.rotation` is far
/// easier to hand-author in a scene text file than a rotation quaternion —
/// the camera entity's `Transform.rotation` is simply unused.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Camera {
    pub target: Vec3,
    #[serde(default = "default_fov_y_degrees")]
    pub fov_y_degrees: f32,
    #[serde(default = "default_near")]
    pub near: f32,
    #[serde(default = "default_far")]
    pub far: f32,
    /// Exposure compensation in photographic stops (EV): scene radiance is
    /// multiplied by `2^exposure` before tone mapping. `0.0` (the default)
    /// leaves radiance unscaled; `+1.0` doubles brightness, `-1.0` halves
    /// it. Must be finite — see `engine_render::RenderError::InvalidExposure`.
    #[serde(default)]
    pub exposure: f32,
    /// The operator that maps HDR radiance into the output's displayable
    /// range — see `Tonemap`.
    #[serde(default)]
    pub tonemap: Tonemap,
    /// Multisample anti-aliasing: samples per pixel in the HDR main pass,
    /// resolved before tone mapping (ADR-0032). `4` (the default) is the
    /// one multisampled count every adapter supports for the HDR and depth
    /// formats; `1` turns MSAA off. `2`, `8`, and `16` work only where the
    /// adapter supports them — otherwise rendering fails with
    /// `RenderError::MsaaUnsupported`, never a silent fallback. Any other
    /// value is `RenderError::InvalidMsaa`.
    #[serde(default = "default_msaa")]
    pub msaa: u32,
    /// Bloom strength (ADR-0038): the fraction of the frame's HDR radiance
    /// that's replaced by a wide, soft blur of itself before tone mapping,
    /// so emissive surfaces and bright highlights glow into their
    /// surroundings. Energy-conserving — a mix, not an add — so nothing
    /// gets brighter overall; only what's much brighter than its
    /// neighbourhood visibly spreads. `0.0` (the default) turns it off and
    /// skips the passes entirely; around `0.04`–`0.1` reads as a lens
    /// glow, and `1.0` is the blur alone. Must be finite and in `[0, 1]`,
    /// or rendering fails with `RenderError::InvalidBloom`. Re-read every
    /// frame, so a system or script can change it live.
    #[serde(default)]
    pub bloom: f32,
    /// How far from the camera, in meters along its view direction, the
    /// shadow-casting directional light's shadows reach (ADR-0052). Its
    /// cascaded shadow maps split this distance (or the camera's `far`,
    /// if that's nearer) into `SHADOW_CASCADES` slices, finer near the
    /// camera, and the last cascade fades out over its final tenth, so
    /// shadows end softly, not at a line. Shorter means sharper shadows
    /// close up. Must be finite and beyond `near`, or rendering fails
    /// with `RenderError::InvalidShadowDistance`. Re-read every frame.
    #[serde(default = "default_shadow_distance")]
    pub shadow_distance: f32,
}

/// `Camera.shadow_distance`'s default, in meters (ADR-0052): the default
/// `far`, so by default the sun's shadows reach as far as the camera sees.
pub const DEFAULT_SHADOW_DISTANCE: f32 = 100.0;

fn default_shadow_distance() -> f32 {
    DEFAULT_SHADOW_DISTANCE
}

/// `Camera.msaa`'s default (ADR-0032).
pub const DEFAULT_MSAA: u32 = 4;

fn default_msaa() -> u32 {
    DEFAULT_MSAA
}

/// Tone-mapping operator applied after the HDR main pass (see the
/// rendering design doc, step 1). Lowercase in scene files
/// (`tonemap = "aces"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tonemap {
    /// Troy Sobotka's AgX (Benjamin Wrensch's polynomial fit): desaturates
    /// very bright highlights toward white instead of skewing their hue,
    /// which reads more naturally for photoreal content.
    #[default]
    Agx,
    /// Stephen Hill's fitted ACES RRT+ODT: punchier contrast and
    /// saturation, but bright saturated colors shift hue.
    Aces,
    /// No curve — exposure-scaled radiance is clamped to `[0, 1]`. Values
    /// above 1.0 clip to flat white, the pre-HDR look. For debugging and
    /// comparison, not content.
    None,
}

fn default_fov_y_degrees() -> f32 {
    45.0
}

fn default_near() -> f32 {
    0.1
}

fn default_far() -> f32 {
    100.0
}
