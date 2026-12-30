//! Alternate viewpoints for `render` (ADR-0093, hiker P22): render a world
//! from a named `Camera` entity or an explicit viewpoint without editing the
//! scene file or mutating the world.

use std::str::FromStr;

use glam::Vec3;
use serde::ser::SerializeMap;

use crate::error::RenderError;

/// The entity label used in `RENDER_INVALID_CAMERA` when an override camera
/// (not a world entity) fails validation.
pub const CAMERA_OVERRIDE_LABEL: &str = "<camera>";

/// An alternate viewpoint for rendering a world (ADR-0093).
///
/// - [`RenderCamera::Named`] selects one `Camera` entity in the world by its
///   `SceneName`, even when the scene holds multiple cameras.
/// - [`RenderCamera::View`] renders from an explicit `position` looking at
///   `target`, inheriting optical and post-processing settings (`exposure`,
///   `tonemap`, `msaa`, `bloom`, `near`, `far`, `shadow_distance`, and
///   `fov_y_degrees` unless overridden) from the scene's camera (or standard
///   `Camera` defaults — 45° FOV, 0.1..100 m, AgX, 4× MSAA — if the scene has
///   none). If `relative_to` names a
///   scene entity with a `Transform`, `position` and `target` are world-space
///   offsets added to that entity's final `Transform.position` (world-aligned
///   rather than entity-rotated, so turns remain visible).
#[derive(Debug, Clone, PartialEq)]
pub enum RenderCamera {
    Named(String),
    View {
        position: Vec3,
        target: Vec3,
        relative_to: Option<String>,
        fov_y_degrees: Option<f32>,
    },
}

impl RenderCamera {
    /// Checks the override's own fields (`RENDER_INVALID_CAMERA`), before any
    /// world lookup.
    pub fn validate(&self) -> Result<(), RenderError> {
        let invalid = |reason: String| RenderError::InvalidCamera {
            entity: CAMERA_OVERRIDE_LABEL.to_string(),
            reason,
        };
        match self {
            Self::Named(name) => {
                if name.trim().is_empty() {
                    return Err(invalid("camera name must not be empty".to_string()));
                }
            }
            Self::View {
                position,
                target,
                relative_to,
                fov_y_degrees,
            } => {
                if !(position.is_finite() && target.is_finite()) {
                    return Err(invalid("position and target must be finite".to_string()));
                }
                if position == target {
                    return Err(invalid(format!(
                        "target {target} is its position: it must look somewhere"
                    )));
                }
                if let Some(anchor) = relative_to {
                    if anchor.trim().is_empty() {
                        return Err(invalid("relative_to must not be empty".to_string()));
                    }
                }
                if let Some(fov) = fov_y_degrees {
                    if !(*fov > 0.0 && *fov < 180.0) {
                        return Err(invalid(format!(
                            "fov_y_degrees = {fov} — it must be above 0 and below 180"
                        )));
                    }
                }
            }
        }
        Ok(())
    }
}

impl FromStr for RenderCamera {
    type Err = RenderError;

    /// Parses either a named camera (`"side_cam"`) or the CLI shorthand
    /// `[entity:]px,py,pz@tx,ty,tz[@fov]`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let invalid = |reason: String| RenderError::InvalidCamera {
            entity: CAMERA_OVERRIDE_LABEL.to_string(),
            reason,
        };
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return Err(invalid("camera must not be empty".to_string()));
        }
        if !trimmed.contains('@') {
            return Ok(Self::Named(trimmed.to_string()));
        }
        let parts: Vec<&str> = trimmed.split('@').collect();
        if parts.len() < 2 || parts.len() > 3 {
            return Err(invalid(format!(
                "invalid camera '{s}': expected '[entity:]px,py,pz@tx,ty,tz[@fov]'"
            )));
        }
        let (relative_to, pos_str) = match parts[0].split_once(':') {
            Some((anchor, coords)) => {
                let anchor = anchor.trim();
                if anchor.is_empty() {
                    return Err(invalid(format!(
                        "invalid camera '{s}': entity name before ':' must not be empty"
                    )));
                }
                (Some(anchor.to_string()), coords)
            }
            None => (None, parts[0]),
        };
        let position = parse_vec3(pos_str, "position", s)?;
        let target = parse_vec3(parts[1], "target", s)?;
        let fov_y_degrees = match parts.get(2) {
            Some(fov_str) => {
                let fov = fov_str.trim().parse::<f32>().map_err(|_| {
                    invalid(format!(
                        "invalid camera '{s}': fov '{fov_str}' is not a number"
                    ))
                })?;
                Some(fov)
            }
            None => None,
        };
        let camera = Self::View {
            position,
            target,
            relative_to,
            fov_y_degrees,
        };
        camera.validate()?;
        Ok(camera)
    }
}

fn parse_vec3(s: &str, field: &str, whole: &str) -> Result<Vec3, RenderError> {
    let invalid = |reason: String| RenderError::InvalidCamera {
        entity: CAMERA_OVERRIDE_LABEL.to_string(),
        reason,
    };
    let nums: Vec<&str> = s.split(',').collect();
    if nums.len() != 3 {
        return Err(invalid(format!(
            "invalid camera '{whole}': {field} '{s}' must be three comma-separated numbers"
        )));
    }
    let mut out = [0.0f32; 3];
    for (slot, part) in out.iter_mut().zip(nums) {
        *slot = part.trim().parse::<f32>().map_err(|_| {
            invalid(format!(
                "invalid camera '{whole}': {field} component '{part}' is not a number"
            ))
        })?;
    }
    Ok(Vec3::from_array(out))
}

fn clean_f32(v: f32) -> f64 {
    v.to_string().parse().unwrap_or(f64::NAN)
}

impl serde::Serialize for RenderCamera {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Named(name) => serializer.serialize_str(name),
            Self::View {
                position,
                target,
                relative_to,
                fov_y_degrees,
            } => {
                let len =
                    2 + usize::from(relative_to.is_some()) + usize::from(fov_y_degrees.is_some());
                let mut map = serializer.serialize_map(Some(len))?;
                map.serialize_entry(
                    "position",
                    &[
                        clean_f32(position.x),
                        clean_f32(position.y),
                        clean_f32(position.z),
                    ],
                )?;
                map.serialize_entry(
                    "target",
                    &[
                        clean_f32(target.x),
                        clean_f32(target.y),
                        clean_f32(target.z),
                    ],
                )?;
                if let Some(anchor) = relative_to {
                    map.serialize_entry("relative_to", anchor)?;
                }
                if let Some(fov) = fov_y_degrees {
                    map.serialize_entry("fov_y_degrees", &clean_f32(*fov))?;
                }
                map.end()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_named_world_and_relative_cameras() {
        assert_eq!(
            "side_cam".parse::<RenderCamera>().unwrap(),
            RenderCamera::Named("side_cam".into())
        );
        assert_eq!(
            "3,1.5,185@0.45,1,185.05".parse::<RenderCamera>().unwrap(),
            RenderCamera::View {
                position: Vec3::new(3.0, 1.5, 185.0),
                target: Vec3::new(0.45, 1.0, 185.05),
                relative_to: None,
                fov_y_degrees: None,
            }
        );
        assert_eq!(
            "hiker/body:-2.8,1.2,0@0,0.9,0@45"
                .parse::<RenderCamera>()
                .unwrap(),
            RenderCamera::View {
                position: Vec3::new(-2.8, 1.2, 0.0),
                target: Vec3::new(0.0, 0.9, 0.0),
                relative_to: Some("hiker/body".into()),
                fov_y_degrees: Some(45.0),
            }
        );
    }

    #[test]
    fn rejects_invalid_camera_specs() {
        for bad in [
            "",
            "   ",
            "1,2@0,0,0",
            "1,2,3@0,0",
            "1,2,3@1,2,3",
            "1,2,3@0,0,0@0",
            "1,2,3@0,0,0@180",
            "1,2,3@0,0,0@abc",
            "1,2,3@0,0,0@50@extra",
            ":1,2,3@0,0,0",
            "NaN,0,0@0,0,0",
        ] {
            let err = bad.parse::<RenderCamera>().unwrap_err();
            assert_eq!(err.code(), "RENDER_INVALID_CAMERA", "{bad}: {err}");
        }
    }
}
