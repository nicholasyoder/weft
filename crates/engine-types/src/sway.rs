//! Wind sway (ADR-0083): how a plant moves in the scene's wind.

use glam::{Mat3, Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::Transform;

/// A `Sway`'s frequencies are from this many hertz...
pub const MIN_SWAY_FREQUENCY: f32 = 0.05;
/// ...to this many.
pub const MAX_SWAY_FREQUENCY: f32 = 5.0;

/// Moves its entity's mesh in the scene's wind (`[environment.wind]`,
/// ADR-0083): every level of detail, its impostor, its shadow, and every
/// placement of a `Scatter`. Two motions, both at the wind's full strength
/// (1) and less in a lighter wind:
///
/// - **The bend.** The whole placement leans downwind about its base, as
///   one: a point `y` up the placement moves `bend · ((y − base) /
///   height)²` at most, nothing at or below `base` moves, and every point
///   of the placement (every part of a fir) shares one phase, so a trunk
///   stays a smooth curve. The lean comes and goes irregularly, in gusts,
///   by an amount and phase of the placement's own.
/// - **The detail.** Each separate piece of the mesh (a branch, a needle
///   card, a frond, a grass blade: what its triangles join up into) bobs
///   and flutters on a phase of its own, constant over the piece, by
///   `detail · (r / detail_reach)²` at most, where `r` is how far the
///   point is from what the piece hangs on (`pivot`): from the plant's
///   stem (its vertical axis through the mesh's origin) or from the
///   piece's own base. A trunk's `r` is about 0, a branch tip's its
///   length. 0 (none) by default.
///
/// The lengths are the placement's metres, scaled with its `Transform`.
///
/// The parts of one thing must sway alike, so a `Sway` belongs to a
/// placement, like `Scatter`: on a multi-part instance, or on the part
/// that places a kit's module, it reaches every entity the placement
/// spawns, and a part override can't set it. Heights are measured in the
/// placement, not in each part's mesh: a part that sits elsewhere in the
/// placement carries its `frame`, which the prefab expansion writes.
///
/// Fails to load (`SCENE_COMPONENT_ERROR`) with a `height` or
/// `detail_reach` that isn't positive, a `bend` or `detail` that's
/// negative or more than `height` or `detail_reach`, a non-finite `base`,
/// a frequency outside [`MIN_SWAY_FREQUENCY`]–[`MAX_SWAY_FREQUENCY`]
/// hertz, a `frame` that isn't finite with a positive scale, or an
/// unknown key; on a skinned mesh it fails to render
/// (`RENDER_INVALID_SWAY`).
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(try_from = "SwayFields")]
pub struct Sway {
    /// The height in the placement below which nothing bends. 0 by
    /// default: a kit module's origin is its base.
    pub base: f32,
    /// How far above `base` the bend reaches `bend`. Usually the
    /// thing's height.
    pub height: f32,
    /// How far the point `height` above `base` leans downwind at most, in
    /// the strongest wind.
    pub bend: f32,
    /// The bend's main frequency, in hertz: a tall fir slowly (~0.2), a
    /// fern quickly (~0.6). 0.4 by default. It's mixed with two others, so
    /// the motion doesn't repeat.
    pub frequency: f32,
    /// How far a piece's point `detail_reach` from its pivot moves at
    /// most, in the strongest wind. 0 (none) by default.
    pub detail: f32,
    /// The distance from a piece's pivot at which it moves `detail`: a
    /// fir's branch length, a frond's, a blade's. `height` by default.
    pub detail_reach: f32,
    /// The pieces' main frequency, in hertz. 1.2 by default.
    pub detail_frequency: f32,
    /// What each piece hangs on.
    pub pivot: SwayPivot,
    /// Where this entity's mesh sits in the placement the `Sway` was
    /// given to (its `Transform` within it), so every part's heights are
    /// the placement's. Identity by default; the prefab expansion writes
    /// it for a part placed elsewhere. Left out of the dump when identity.
    pub frame: Transform,
}

/// What each piece of a swaying mesh moves about (ADR-0083).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SwayPivot {
    /// The plant's stem, the mesh's vertical axis through its origin: a
    /// point moves by its distance out from it (branches, needles, a
    /// fern's fronds), and each piece's phase follows the direction and
    /// height it grows from, so a branch's needles go with it. The default.
    #[default]
    Stem,
    /// Each piece's own lowest point: a point moves by its height above
    /// it, so every blade or tuft of a grass patch bends about its root.
    Base,
}

#[derive(Serialize)]
struct SwayDump {
    base: f32,
    height: f32,
    bend: f32,
    frequency: f32,
    detail: f32,
    detail_reach: f32,
    detail_frequency: f32,
    pivot: SwayPivot,
    #[serde(skip_serializing_if = "Option::is_none")]
    frame: Option<Transform>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SwayFields {
    #[serde(default)]
    base: f32,
    height: f32,
    bend: f32,
    #[serde(default = "default_frequency")]
    frequency: f32,
    #[serde(default)]
    detail: f32,
    #[serde(default)]
    detail_reach: Option<f32>,
    #[serde(default = "default_detail_frequency")]
    detail_frequency: f32,
    #[serde(default)]
    pivot: SwayPivot,
    #[serde(default)]
    frame: Transform,
}

fn default_frequency() -> f32 {
    0.4
}

fn default_detail_frequency() -> f32 {
    1.2
}

impl TryFrom<SwayFields> for Sway {
    type Error = String;

    fn try_from(f: SwayFields) -> Result<Self, String> {
        let sway = Sway {
            base: f.base,
            height: f.height,
            bend: f.bend,
            frequency: f.frequency,
            detail: f.detail,
            detail_reach: f.detail_reach.unwrap_or(f.height),
            detail_frequency: f.detail_frequency,
            pivot: f.pivot,
            frame: f.frame,
        };
        sway.validate()?;
        Ok(sway)
    }
}

impl Sway {
    /// A `Sway` with the given bend and every other field its default.
    pub fn new(height: f32, bend: f32) -> Self {
        Self {
            base: 0.0,
            height,
            bend,
            frequency: default_frequency(),
            detail: 0.0,
            detail_reach: height,
            detail_frequency: default_detail_frequency(),
            pivot: SwayPivot::Stem,
            frame: Transform::default(),
        }
    }

    /// Whether it can be drawn: what loading a scene checks, and the
    /// renderer again for a world built in Rust.
    pub fn validate(&self) -> Result<(), String> {
        if !self.base.is_finite() {
            return Err(format!("base {} must be finite", self.base));
        }
        for (name, value) in [("height", self.height), ("detail_reach", self.detail_reach)] {
            if !(value.is_finite() && value > 0.0) {
                return Err(format!("{name} {value} must be finite and positive"));
            }
        }
        for (name, value, limit, of) in [
            ("bend", self.bend, self.height, "height"),
            ("detail", self.detail, self.detail_reach, "detail_reach"),
        ] {
            if !(value.is_finite() && value >= 0.0 && value <= limit) {
                return Err(format!(
                    "{name} {value} must be from 0 to the {of} ({limit})"
                ));
            }
        }
        for (name, value) in [
            ("frequency", self.frequency),
            ("detail_frequency", self.detail_frequency),
        ] {
            if !(value.is_finite() && (MIN_SWAY_FREQUENCY..=MAX_SWAY_FREQUENCY).contains(&value)) {
                return Err(format!(
                    "{name} {value} must be from {MIN_SWAY_FREQUENCY} to {MAX_SWAY_FREQUENCY} hertz"
                ));
            }
        }
        let f = &self.frame;
        if !(f.position.is_finite()
            && f.rotation.is_finite()
            && f.rotation.length_squared() > 0.0
            && f.scale.is_finite()
            && f.scale.min_element() > 0.0)
        {
            return Err(
                "frame must be finite, with a non-zero rotation and a positive scale".to_string(),
            );
        }
        Ok(())
    }

    /// The frame's linear part, mesh to placement.
    fn frame_linear(&self) -> Mat3 {
        Mat3::from_quat(self.frame.rotation.normalize()) * Mat3::from_diagonal(self.frame.scale)
    }

    /// How many placement metres one of the mesh's is: the frame's scale
    /// (its geometric mean, for one that isn't uniform).
    pub fn frame_scale(&self) -> f32 {
        let s = self.frame.scale;
        (s.x * s.y * s.z).cbrt()
    }

    /// A mesh point's height in the placement, as `dot(up, p) + offset`:
    /// the frame's row that gives it.
    pub fn placement_height(&self) -> (Vec3, f32) {
        (self.frame_linear().row(1), self.frame.position.y)
    }

    /// The placement's origin in the mesh's space.
    pub fn placement_origin(&self) -> Vec3 {
        self.frame_linear().inverse() * -self.frame.position
    }

    /// The most a point moves, in the placement's metres, in the
    /// strongest wind, when it's at most `top` up the placement and its
    /// pieces' points at most `reach` (placement metres) from their pivots:
    /// what a mesh's bounds are padded by, so a view never culls it while
    /// it leans out of them. A bound on the shader's displacement (`sway`
    /// in `draw_bindings.wgsl`) along any one axis: the bend and its
    /// cross-wind rock at most `1.05 · bend · h²` (the drop that keeps a
    /// stem's length at most half that), the pieces' at most
    /// `detail · (reach / detail_reach)²`.
    pub fn pad(&self, top: f32, reach: f32) -> f32 {
        let h = (top - self.base).max(0.0) / self.height;
        let r = reach.max(0.0) / self.detail_reach;
        1.05 * self.bend * h * h + 1.05 * self.detail * r * r
    }
}

impl Serialize for Sway {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let identity = self.frame.position == Vec3::ZERO
            && self.frame.rotation == Quat::IDENTITY
            && self.frame.scale == Vec3::ONE;
        SwayDump {
            base: self.base,
            height: self.height,
            bend: self.bend,
            frequency: self.frequency,
            detail: self.detail,
            detail_reach: self.detail_reach,
            detail_frequency: self.detail_frequency,
            pivot: self.pivot,
            frame: (!identity).then_some(self.frame),
        }
        .serialize(serializer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sway_needs_a_height_and_a_bend_and_refuses_bad_values() {
        let sway: Sway = serde_json::from_str(r#"{"height": 18.0, "bend": 0.3}"#).unwrap();
        assert_eq!(sway, Sway::new(18.0, 0.3));
        assert_eq!(sway.detail_reach, 18.0);
        assert_eq!(sway.pivot, SwayPivot::Stem);
        let full: Sway = serde_json::from_str(
            r#"{"height": 1.0, "bend": 0.1, "detail": 0.05, "detail_reach": 0.3,
                "detail_frequency": 2.0, "pivot": "base",
                "frame": {"position": [0.0, 1.0, 0.0]}}"#,
        )
        .unwrap();
        assert_eq!(full.pivot, SwayPivot::Base);
        assert_eq!(full.detail_reach, 0.3);
        assert_eq!(full.frame.position, Vec3::Y);
        for bad in [
            r#"{"height": 18.0}"#,
            r#"{"bend": 0.3}"#,
            r#"{"height": 0.0, "bend": 0.0}"#,
            r#"{"height": 1.0, "bend": -0.1}"#,
            r#"{"height": 1.0, "bend": 1.5}"#,
            r#"{"height": 1.0, "bend": 0.1, "detail": 2.0}"#,
            r#"{"height": 1.0, "bend": 0.1, "detail": 0.1, "detail_reach": 0.05}"#,
            r#"{"height": 1.0, "bend": 0.1, "detail_reach": 0.0}"#,
            r#"{"height": 1.0, "bend": 0.1, "frequency": 0.0}"#,
            r#"{"height": 1.0, "bend": 0.1, "frequency": 9.0}"#,
            r#"{"height": 1.0, "bend": 0.1, "detail_frequency": 9.0}"#,
            r#"{"height": 1.0, "bend": 0.1, "pivot": "tip"}"#,
            r#"{"height": 1.0, "bend": 0.1, "frame": {"scale": [0.0, 1.0, 1.0]}}"#,
            r#"{"height": 1.0, "bend": 0.1, "flutter": 0.1}"#,
        ] {
            assert!(serde_json::from_str::<Sway>(bad).is_err(), "{bad}");
        }
        let nan = Sway {
            base: f32::NAN,
            ..sway
        };
        assert!(nan.validate().unwrap_err().starts_with("base"));
    }

    #[test]
    fn it_dumps_every_field_but_an_identity_frame_and_reads_back() {
        let sway = Sway {
            detail: 0.02,
            pivot: SwayPivot::Base,
            ..Sway::new(0.5, 0.1)
        };
        let json = serde_json::to_value(sway).unwrap();
        assert_eq!(json["pivot"], "base");
        assert!(json.get("frame").is_none(), "{json}");
        assert_eq!(serde_json::from_value::<Sway>(json).unwrap(), sway);
        let framed = Sway {
            frame: Transform::from_position(Vec3::new(0.0, 1.0, 0.0)),
            ..sway
        };
        let json = serde_json::to_value(framed).unwrap();
        assert_eq!(serde_json::from_value::<Sway>(json).unwrap(), framed);
    }

    #[test]
    fn its_pad_grows_with_height_and_reach_and_is_nothing_below_its_base() {
        let sway = Sway {
            base: 1.0,
            detail: 0.1,
            detail_reach: 2.0,
            ..Sway::new(10.0, 0.5)
        };
        assert_eq!(sway.pad(0.5, 0.0), 0.0);
        assert!((sway.pad(11.0, 2.0) - 1.05 * (0.5 + 0.1)).abs() < 1e-6);
        assert!((sway.pad(21.0, 0.0) - 4.0 * 1.05 * 0.5).abs() < 1e-5);
    }

    #[test]
    fn a_frame_gives_a_mesh_points_height_and_the_placements_origin() {
        let sway = Sway {
            frame: Transform {
                position: Vec3::new(1.0, 2.0, 0.0),
                rotation: Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
                scale: Vec3::splat(2.0),
            },
            ..Sway::new(1.0, 0.1)
        };
        // The mesh's +x is the placement's +y, twice as long.
        let (up, offset) = sway.placement_height();
        assert!((up.dot(Vec3::X) * 1.0 + offset - 4.0).abs() < 1e-5, "{up}");
        let origin = sway.placement_origin();
        let back = sway.frame.to_matrix().transform_point3(origin);
        assert!(back.length() < 1e-5, "{back}");
        assert_eq!(sway.frame_scale(), 2.0);
    }
}
