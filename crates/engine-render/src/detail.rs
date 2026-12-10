//! The detail setting (ADR-XXXX): one factor on every screen size that
//! levels of detail are chosen by, like other engines' LOD bias.

use std::fmt;
use std::str::FromStr;

use crate::error::RenderError;

/// How much detail the camera's levels of detail keep (ADR-XXXX).
///
/// Every screen size the camera's views choose a level by (ADR-0068) is
/// multiplied by the factor before it's compared: a mesh's levels, its
/// impostor (ADR-0069), a terrain's chunks (ADR-0070) and a scatter's
/// cells (ADR-0078). Above 1 finer levels draw further out, below 1
/// coarser ones draw nearer. The sun's cascades still cast no level finer
/// than their texels resolve (ADR-0076), and light-probe captures choose
/// as they always did.
///
/// - `Scale(1.0)`, the default, is the importer's own budget: the levels
///   a 1,080-pixel-high screen wants, at any resolution.
/// - `Resolution` is `height / 1080` for the frame being drawn: the same
///   triangles per pixel at any resolution, so a 720p frame draws the
///   levels a 1080p one would at two thirds of the size.
///
/// A pure function of the frame's size, so `render` stays deterministic.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Detail {
    Scale(f32),
    Resolution,
}

impl Default for Detail {
    fn default() -> Self {
        Self::Scale(1.0)
    }
}

impl Detail {
    /// The factor on screen sizes for a frame `height` pixels high.
    pub fn factor(self, height: u32) -> f32 {
        match self {
            Self::Scale(scale) => scale,
            Self::Resolution => height as f32 / engine_assets::lod::REFERENCE_HEIGHT,
        }
    }

    /// `RENDER_INVALID_DETAIL` for a scale that isn't finite and positive.
    pub fn validate(self) -> Result<Self, RenderError> {
        match self {
            Self::Scale(scale) if !(scale.is_finite() && scale > 0.0) => {
                Err(RenderError::InvalidDetail(scale.to_string()))
            }
            _ => Ok(self),
        }
    }
}

impl FromStr for Detail {
    type Err = RenderError;

    /// A positive number, or `resolution`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "resolution" => Ok(Self::Resolution),
            number => number
                .parse::<f32>()
                .map_err(|_| RenderError::InvalidDetail(s.to_string()))
                .and_then(|scale| Self::Scale(scale).validate()),
        }
    }
}

impl fmt::Display for Detail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Scale(scale) => write!(f, "{scale}"),
            Self::Resolution => f.write_str("resolution"),
        }
    }
}

impl serde::Serialize for Detail {
    /// A number, or `"resolution"`.
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            // As it was written: 0.8, not 0.800000011920929.
            Self::Scale(scale) => {
                serializer.serialize_f64(scale.to_string().parse().unwrap_or(f64::NAN))
            }
            Self::Resolution => serializer.serialize_str("resolution"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_detail_is_a_positive_number_or_resolution() {
        assert_eq!("1".parse::<Detail>().unwrap(), Detail::Scale(1.0));
        assert_eq!("0.75".parse::<Detail>().unwrap(), Detail::Scale(0.75));
        assert_eq!("resolution".parse::<Detail>().unwrap(), Detail::Resolution);
        for bad in ["0", "-1", "inf", "NaN", "fast", ""] {
            let err = bad.parse::<Detail>().unwrap_err();
            assert_eq!(err.code(), "RENDER_INVALID_DETAIL", "{bad}");
        }
        assert_eq!(Detail::default().factor(720), 1.0);
        assert!((Detail::Resolution.factor(720) - 2.0 / 3.0).abs() < 1e-6);
        assert_eq!(Detail::Resolution.factor(1080), 1.0);
    }
}
