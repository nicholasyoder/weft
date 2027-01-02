//! Optical sights on first-person view models: collimated reflex/holographic
//! lenses (reticle projected at optical infinity) and magnified scopes
//! (Picture-in-Picture dual-render with optional single-pass FOV-zoom fallback,
//! eye-relief exit-pupil shadow, and FFP/SFP etched + illuminated reticles).

use std::f32::consts::FRAC_PI_2;

use serde::{Deserialize, Serialize};

/// Minimum and maximum offscreen resolution (square, in texels) for a
/// magnified Picture-in-Picture scope target.
pub const MIN_OPTIC_RESOLUTION: u32 = 64;
pub const MAX_OPTIC_RESOLUTION: u32 = 2048;

/// Maximum supported optical magnification scalar.
pub const MAX_OPTIC_MAGNIFICATION: f32 = 40.0;

/// Default PiP scope render target resolution (square).
pub const DEFAULT_OPTIC_RESOLUTION: u32 = 512;

/// Optical sight behavior on a `ViewModel` lens mesh (`Transform` + `MeshRef` +
/// `Material` + `ViewModel` + `Optic`).
///
/// The lens mesh is authored in its local XY plane centered at `(0, 0, 0)`,
/// facing `+Z` toward the eye and looking along `-Z` down the optical axis,
/// with clear aperture radius `lens_radius`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "OpticFields")]
pub struct Optic {
    pub kind: OpticKind,
    /// Clear aperture radius of the lens disc/window in local metres.
    pub lens_radius: f32,
    /// Reticle pattern drawn over the optical sight picture.
    #[serde(default)]
    pub reticle: ReticleKind,
    /// Optional RGBA reticle texture content hash in the asset store (used
    /// when `reticle == ReticleKind::Custom`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reticle_texture: Option<String>,
    /// Linear HDR emissive color of the illuminated reticle (values > 1.0
    /// bloom naturally in the HDR pipeline).
    #[serde(default = "default_reticle_color")]
    pub reticle_color: [f32; 3],
    /// Angular half-extent of the reticle pattern in radians (controls apparent
    /// dot / ring / mil-crosshair scale).
    #[serde(default = "default_reticle_angular_size")]
    pub reticle_angular_size: f32,
    /// Whether this optic's active rendering (PiP pass and reticle projection)
    /// is enabled this frame. Setting `false` when hipfiring or holstered
    /// guarantees 0.00 ms PiP GPU cost.
    #[serde(default = "default_true")]
    pub active: bool,
}

/// Which optical physics model an [`Optic`] uses.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum OpticKind {
    /// 1x collimated reflex / holographic sight: reticle is projected at
    /// optical infinity (parallax-free across the aperture) over tinted,
    /// reflective glass in the see-through view-model pass.
    Collimated {
        /// Subtle anti-reflective lens tint in linear RGB `[0, 1]`.
        #[serde(default = "default_glass_tint")]
        tint: [f32; 3],
        /// Opacity of the tinted glass film `[0, 1]`.
        #[serde(default = "default_glass_opacity")]
        tint_alpha: f32,
    },
    /// Magnified optical scope (fixed or variable magnification).
    Magnified {
        /// Current optical magnification (`1.0..=40.0`).
        magnification: f32,
        /// Picture-in-Picture dual-render (default) or single-pass FOV zoom.
        #[serde(default)]
        mode: OpticMode,
        /// Ideal distance from the camera eye to the ocular lens along `+Z`,
        /// in metres (e.g. `0.075`).
        eye_relief: f32,
        /// Exit-pupil edge softness / tolerance radius in metres.
        #[serde(default = "default_exit_pupil")]
        exit_pupil: f32,
        /// Axial eye-relief tolerance in metres before scope shadow closes.
        #[serde(default = "default_relief_tolerance")]
        relief_tolerance: f32,
        /// Subtle barrel distortion near the glass rim (`0.0` = flat).
        #[serde(default = "default_distortion")]
        distortion: f32,
        /// First Focal Plane (reticle scales with magnification) or Second
        /// Focal Plane (reticle keeps constant apparent size).
        #[serde(default)]
        focal_plane: FocalPlane,
        /// Reference magnification (`>= 1.0`) for FFP/SFP reticle calibration.
        #[serde(default = "default_one")]
        reticle_reference_zoom: f32,
        /// Square PiP render target resolution (`64..=2048`, default `512`).
        #[serde(default = "default_pip_resolution")]
        resolution: u32,
    },
}

/// How a magnified scope renders the zoomed world.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpticMode {
    /// Secondary zoomed camera rendered to an offscreen HDR target and sampled
    /// on the 3D ocular lens while the outer frame stays unzoomed.
    #[default]
    PictureInPicture,
    /// Single-pass fallback: lens draws reticle and scope shadow over the main
    /// camera (which gameplay zooms via `Camera.fov_y_degrees`), with zero
    /// extra world render passes.
    FovZoom,
}

/// Reticle focal plane for variable-magnification scopes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FocalPlane {
    /// Reticle subtensions scale proportionally with magnification.
    #[default]
    First,
    /// Reticle maintains fixed apparent size across magnification changes.
    Second,
}

/// Built-in analytical SDF reticle patterns or a custom texture asset.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReticleKind {
    /// Crisp 2-MOA red dot (reflex / micro RMR).
    #[default]
    Dot,
    /// 65-MOA segmented ring with 1-MOA center dot (holographic style).
    CircleDot,
    /// Illuminated aiming chevron with BDC drop stadia (3x/4x prism/ACOG).
    ChevronBdc,
    /// Fine etched crosshair with mil hash marks and illuminated center (LPVO).
    MilCrosshair,
    /// Samples `Optic::reticle_texture`.
    Custom,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OpticFields {
    kind: OpticKind,
    lens_radius: f32,
    #[serde(default)]
    reticle: ReticleKind,
    #[serde(default)]
    reticle_texture: Option<String>,
    #[serde(default = "default_reticle_color")]
    reticle_color: [f32; 3],
    #[serde(default = "default_reticle_angular_size")]
    reticle_angular_size: f32,
    #[serde(default = "default_true")]
    active: bool,
}

impl TryFrom<OpticFields> for Optic {
    type Error = String;

    fn try_from(f: OpticFields) -> Result<Self, String> {
        let optic = Self {
            kind: f.kind,
            lens_radius: f.lens_radius,
            reticle: f.reticle,
            reticle_texture: f.reticle_texture,
            reticle_color: f.reticle_color,
            reticle_angular_size: f.reticle_angular_size,
            active: f.active,
        };
        optic.validate()?;
        Ok(optic)
    }
}

impl Optic {
    /// Checks every field for finiteness and physical bounds.
    pub fn validate(&self) -> Result<(), String> {
        if !(self.lens_radius.is_finite() && self.lens_radius > 0.0) {
            return Err(format!(
                "lens_radius must be finite and positive (got {})",
                self.lens_radius
            ));
        }
        if !self
            .reticle_color
            .iter()
            .all(|c| c.is_finite() && *c >= 0.0)
        {
            return Err(format!(
                "reticle_color must be three finite, non-negative numbers (got {:?})",
                self.reticle_color
            ));
        }
        if !(self.reticle_angular_size.is_finite()
            && self.reticle_angular_size > 0.0
            && self.reticle_angular_size < FRAC_PI_2)
        {
            return Err(format!(
                "reticle_angular_size must be finite and in (0, pi/2) radians (got {})",
                self.reticle_angular_size
            ));
        }
        if self.reticle == ReticleKind::Custom && self.reticle_texture.is_none() {
            return Err(
                "reticle = \"custom\" requires reticle_texture to name an imported texture hash"
                    .to_string(),
            );
        }
        match &self.kind {
            OpticKind::Collimated { tint, tint_alpha } => {
                if !tint
                    .iter()
                    .all(|c| c.is_finite() && (0.0..=1.0).contains(c))
                {
                    return Err(format!(
                        "collimated tint must be three finite numbers in [0, 1] (got {tint:?})"
                    ));
                }
                if !(tint_alpha.is_finite() && (0.0..=1.0).contains(tint_alpha)) {
                    return Err(format!(
                        "collimated tint_alpha must be finite and in [0, 1] (got {tint_alpha})"
                    ));
                }
            }
            OpticKind::Magnified {
                magnification,
                eye_relief,
                exit_pupil,
                relief_tolerance,
                distortion,
                reticle_reference_zoom,
                resolution,
                ..
            } => {
                if !(magnification.is_finite()
                    && (1.0..=MAX_OPTIC_MAGNIFICATION).contains(magnification))
                {
                    return Err(format!(
                        "magnification must be finite and in [1, {MAX_OPTIC_MAGNIFICATION}] (got {magnification})"
                    ));
                }
                if !(eye_relief.is_finite() && *eye_relief > 0.0) {
                    return Err(format!(
                        "eye_relief must be finite and positive (got {eye_relief})"
                    ));
                }
                if !(exit_pupil.is_finite() && *exit_pupil > 0.0) {
                    return Err(format!(
                        "exit_pupil must be finite and positive (got {exit_pupil})"
                    ));
                }
                if !(relief_tolerance.is_finite() && *relief_tolerance > 0.0) {
                    return Err(format!(
                        "relief_tolerance must be finite and positive (got {relief_tolerance})"
                    ));
                }
                if !(distortion.is_finite() && (-0.5..=0.5).contains(distortion)) {
                    return Err(format!(
                        "distortion must be finite and in [-0.5, 0.5] (got {distortion})"
                    ));
                }
                if !(reticle_reference_zoom.is_finite() && *reticle_reference_zoom >= 1.0) {
                    return Err(format!(
                        "reticle_reference_zoom must be finite and >= 1.0 (got {reticle_reference_zoom})"
                    ));
                }
                if !(MIN_OPTIC_RESOLUTION..=MAX_OPTIC_RESOLUTION).contains(resolution) {
                    return Err(format!(
                        "resolution must be in {MIN_OPTIC_RESOLUTION}..={MAX_OPTIC_RESOLUTION} (got {resolution})"
                    ));
                }
            }
        }
        Ok(())
    }

    /// Convenience constructor for a 1x collimated reflex sight.
    pub fn collimated(lens_radius: f32, reticle: ReticleKind) -> Self {
        Self {
            kind: OpticKind::Collimated {
                tint: default_glass_tint(),
                tint_alpha: default_glass_opacity(),
            },
            lens_radius,
            reticle,
            reticle_texture: None,
            reticle_color: default_reticle_color(),
            reticle_angular_size: default_reticle_angular_size(),
            active: true,
        }
    }

    /// Convenience constructor for a Picture-in-Picture magnified scope.
    pub fn magnified(
        lens_radius: f32,
        magnification: f32,
        eye_relief: f32,
        reticle: ReticleKind,
    ) -> Self {
        Self {
            kind: OpticKind::Magnified {
                magnification,
                mode: OpticMode::PictureInPicture,
                eye_relief,
                exit_pupil: default_exit_pupil(),
                relief_tolerance: default_relief_tolerance(),
                distortion: default_distortion(),
                focal_plane: FocalPlane::First,
                reticle_reference_zoom: 1.0,
                resolution: DEFAULT_OPTIC_RESOLUTION,
            },
            lens_radius,
            reticle,
            reticle_texture: None,
            reticle_color: default_reticle_color(),
            reticle_angular_size: default_reticle_angular_size(),
            active: true,
        }
    }
}

fn default_reticle_color() -> [f32; 3] {
    [6.0, 0.25, 0.08]
}

fn default_reticle_angular_size() -> f32 {
    0.045
}

fn default_true() -> bool {
    true
}

fn default_glass_tint() -> [f32; 3] {
    [0.08, 0.16, 0.14]
}

fn default_glass_opacity() -> f32 {
    0.10
}

fn default_exit_pupil() -> f32 {
    0.0055
}

fn default_relief_tolerance() -> f32 {
    0.045
}

fn default_distortion() -> f32 {
    0.05
}

fn default_one() -> f32 {
    1.0
}

fn default_pip_resolution() -> u32 {
    DEFAULT_OPTIC_RESOLUTION
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optic_round_trips_for_collimated_and_magnified() {
        let reflex = Optic::collimated(0.014, ReticleKind::CircleDot);
        let json = serde_json::to_value(&reflex).unwrap();
        assert_eq!(json["kind"]["type"], "collimated");
        assert_eq!(json["reticle"], "circle_dot");
        assert!(json.get("reticle_texture").is_none());
        let back: Optic = serde_json::from_value(json).unwrap();
        assert_eq!(back, reflex);

        let scope = Optic::magnified(0.017, 4.0, 0.08, ReticleKind::MilCrosshair);
        let json = serde_json::to_value(&scope).unwrap();
        assert_eq!(json["kind"]["type"], "magnified");
        assert_eq!(json["kind"]["mode"], "picture_in_picture");
        assert_eq!(json["kind"]["focal_plane"], "first");
        let back: Optic = serde_json::from_value(json).unwrap();
        assert_eq!(back, scope);
    }

    #[test]
    fn optic_rejects_invalid_fields() {
        for bad in [
            serde_json::json!({
                "kind": { "type": "collimated" },
                "lens_radius": 0.0
            }),
            serde_json::json!({
                "kind": { "type": "magnified", "magnification": 0.5, "eye_relief": 0.08 },
                "lens_radius": 0.015
            }),
            serde_json::json!({
                "kind": { "type": "magnified", "magnification": 4.0, "eye_relief": 0.08, "resolution": 16 },
                "lens_radius": 0.015
            }),
            serde_json::json!({
                "kind": { "type": "collimated" },
                "lens_radius": 0.015,
                "reticle": "custom"
            }),
            serde_json::json!({
                "kind": { "type": "collimated", "unknown": 1 },
                "lens_radius": 0.015
            }),
        ] {
            assert!(
                serde_json::from_value::<Optic>(bad.clone()).is_err(),
                "{bad}"
            );
        }
    }
}
