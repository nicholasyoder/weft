//! Wind sway (ADR-0082): how a mesh bends in the scene's wind.

use serde::{Deserialize, Serialize};

/// A `Sway`'s `frequency` is from this many hertz...
pub const MIN_SWAY_FREQUENCY: f32 = 0.05;
/// ...to this many.
pub const MAX_SWAY_FREQUENCY: f32 = 5.0;

/// Bends its entity's mesh in the scene's wind (`[environment.wind]`,
/// ADR-0082): every level of detail, its impostor, its shadow, and every
/// placement of a `Scatter`.
///
/// A vertex `y` metres up the mesh's own space is moved downwind by
/// `bend · ((y − base) / height)²` at the wind's full strength: nothing
/// at or below `base` moves (a trunk stays rooted), and the point
/// `height` above it moves `bend`, the rest along a smooth curve, so a
/// fir's tip moves most and its needles go with their branches. On top,
/// `flutter` shakes each vertex a little, faster and each on its own
/// phase, growing with its height: needles and fronds. All in the mesh's
/// metres, scaled with its `Transform`.
///
/// The parts of one thing must sway alike, so a `Sway` belongs to a
/// placement, like `Scatter`: on a multi-part instance, or on the part
/// that places a kit's module, it reaches every entity the placement
/// spawns, and a part override can't set it. Put it where only meshes
/// are spawned (a collider-only part can't have one).
///
/// Fails to load (`SCENE_COMPONENT_ERROR`) with a `height` that isn't
/// positive, a `bend` or `flutter` that's negative or more than
/// `height`, a non-finite `base`, a `frequency` outside
/// [`MIN_SWAY_FREQUENCY`]–[`MAX_SWAY_FREQUENCY`] hertz, or an unknown key;
/// on a skinned mesh it fails to render (`RENDER_INVALID_SWAY`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "SwayFields")]
pub struct Sway {
    /// The height, in the mesh's own space, below which nothing moves.
    /// 0 by default: a kit module's origin is its base.
    pub base: f32,
    /// How far above `base`, in the mesh's metres, the lean reaches
    /// `bend`. Usually the thing's height.
    pub height: f32,
    /// How far the point `height` above `base` leans downwind in the
    /// strongest wind (strength 1), in the mesh's metres.
    pub bend: f32,
    /// How far a vertex `height` above `base` flutters in the strongest
    /// wind, in the mesh's metres; a vertex halfway up, half as far. 0
    /// (none) by default.
    pub flutter: f32,
    /// How fast it rocks, in hertz: a tall fir slowly (~0.25), a fern
    /// quickly (~0.8). 0.4 by default. Its flutter is five times faster.
    pub frequency: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SwayFields {
    #[serde(default)]
    base: f32,
    height: f32,
    bend: f32,
    #[serde(default)]
    flutter: f32,
    #[serde(default = "default_frequency")]
    frequency: f32,
}

fn default_frequency() -> f32 {
    0.4
}

impl TryFrom<SwayFields> for Sway {
    type Error = String;

    fn try_from(f: SwayFields) -> Result<Self, String> {
        let sway = Sway {
            base: f.base,
            height: f.height,
            bend: f.bend,
            flutter: f.flutter,
            frequency: f.frequency,
        };
        sway.validate()?;
        Ok(sway)
    }
}

impl Sway {
    /// Whether it can be drawn: what loading a scene checks, and the
    /// renderer again for a world built in Rust.
    pub fn validate(&self) -> Result<(), String> {
        if !self.base.is_finite() {
            return Err(format!("base {} must be finite", self.base));
        }
        if !(self.height.is_finite() && self.height > 0.0) {
            return Err(format!(
                "height {} must be finite and positive",
                self.height
            ));
        }
        for (name, value) in [("bend", self.bend), ("flutter", self.flutter)] {
            if !(value.is_finite() && value >= 0.0 && value <= self.height) {
                return Err(format!(
                    "{name} {value} must be from 0 to the height ({})",
                    self.height
                ));
            }
        }
        if !(self.frequency.is_finite()
            && (MIN_SWAY_FREQUENCY..=MAX_SWAY_FREQUENCY).contains(&self.frequency))
        {
            return Err(format!(
                "frequency {} must be from {MIN_SWAY_FREQUENCY} to {MAX_SWAY_FREQUENCY} hertz",
                self.frequency
            ));
        }
        Ok(())
    }

    /// The most any vertex up to `top` (the mesh's highest point, in its
    /// own space) moves, in the mesh's metres, in the strongest wind: what
    /// its bounds are padded by, so a view never culls it while it leans
    /// out of them. A bound on the shader's displacement (`sway` in
    /// `draw_bindings.wgsl`): the lean and its cross-wind rock at most
    /// `1.02 · bend · h²`, the flutter at most `1.5 · flutter · h`, and
    /// the drop that keeps a stem's length at most half the lean.
    pub fn reach(&self, top: f32) -> f32 {
        let h = (top - self.base).max(0.0) / self.height;
        1.05 * self.bend * h * h + 1.5 * self.flutter * h
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sway_needs_a_height_and_a_bend_and_refuses_bad_values() {
        let sway: Sway = serde_json::from_str(r#"{"height": 18.0, "bend": 0.3}"#).unwrap();
        assert_eq!(
            sway,
            Sway {
                base: 0.0,
                height: 18.0,
                bend: 0.3,
                flutter: 0.0,
                frequency: 0.4,
            }
        );
        for bad in [
            r#"{"height": 18.0}"#,
            r#"{"bend": 0.3}"#,
            r#"{"height": 0.0, "bend": 0.0}"#,
            r#"{"height": 1.0, "bend": -0.1}"#,
            r#"{"height": 1.0, "bend": 1.5}"#,
            r#"{"height": 1.0, "bend": 0.1, "flutter": 2.0}"#,
            r#"{"height": 1.0, "bend": 0.1, "frequency": 0.0}"#,
            r#"{"height": 1.0, "bend": 0.1, "frequency": 9.0}"#,
            r#"{"height": 1.0, "bend": 0.1, "bnd": 0.1}"#,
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
    fn its_reach_grows_with_height_and_is_nothing_below_its_base() {
        let sway = Sway {
            base: 1.0,
            height: 10.0,
            bend: 0.5,
            flutter: 0.1,
            frequency: 0.3,
        };
        assert_eq!(sway.reach(0.5), 0.0);
        assert!((sway.reach(11.0) - (1.05 * 0.5 + 1.5 * 0.1)).abs() < 1e-6);
        assert!(sway.reach(21.0) > 4.0 * 1.05 * 0.5);
    }
}
