//! Placing things on terrain from a scene (ADR-0075): a `Grounded`
//! placement is settled onto the scene's `Terrain` when the scene loads, so
//! a tree's roots reach the ground wherever the ground is, whatever the
//! slope and however the tree is turned.

use serde::{Deserialize, Serialize};

use crate::Transform;

/// At most this many feet in a [`Grounded`].
pub const MAX_GROUNDED_FEET: usize = 64;

/// Settles a placement onto the scene's terrain when the scene loads
/// (ADR-0075).
///
/// `feet` are points in the placement's own space (its `Transform` scales
/// and turns them), the parts of the thing that must reach the ground: the
/// underside of a root plate, the ends of a log, the rim of a stump. The
/// placement's height is replaced by the one at which every foot is at or
/// below the ground under it, and the one that would float most is
/// exactly `sink` below it. Its x, z, turn and scale are kept. Without
/// `feet`, the one foot is the origin.
///
/// `align`, from 0 (the default: upright) to 1, tilts the placement's up
/// toward the ground's normal, the mean of the triangles' under its feet,
/// before it's settled: 1 lays a log or a rock along the slope.
///
/// Written on a prefab instance or a part placing one, it settles the
/// whole placement as one: every entity it spawns moves together.
/// Settling reads each `Terrain`'s heightmap from the asset store, after
/// loading and before the first tick; a foot is grounded on the highest
/// terrain under it. It consumes the component: the world has the settled
/// `Transform` only.
///
/// Fails to load (`SCENE_COMPONENT_ERROR`) on no feet or more than
/// [`MAX_GROUNDED_FEET`], a non-finite foot or `sink`, or an `align`
/// outside [0, 1]. Unknown keys are rejected.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "GroundedFields")]
pub struct Grounded {
    /// The points that must reach the ground, in the placement's space.
    pub feet: Vec<[f32; 3]>,
    /// Metres below the ground the foot that would float most ends up. 0
    /// by default; negative lifts it.
    pub sink: f32,
    /// How far, 0 to 1, the placement tilts toward the ground's normal.
    pub align: f32,
}

impl Default for Grounded {
    fn default() -> Self {
        Self {
            feet: vec![[0.0; 3]],
            sink: 0.0,
            align: 0.0,
        }
    }
}

/// Where a [`Grounded`] placement was before it was settled: the composed
/// `Transform` of the prefab instance or part that set it, which every
/// entity it spawned moves with. The scene loader sets it on a prefab's
/// entities; an entity without one settles its own `Transform`. Not a
/// scene component, and gone once the placement is settled.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GroundAnchor(pub Transform);

fn origin() -> Vec<[f32; 3]> {
    vec![[0.0; 3]]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GroundedFields {
    #[serde(default = "origin")]
    feet: Vec<[f32; 3]>,
    #[serde(default)]
    sink: f32,
    #[serde(default)]
    align: f32,
}

impl TryFrom<GroundedFields> for Grounded {
    type Error = String;

    fn try_from(f: GroundedFields) -> Result<Self, String> {
        let grounded = Grounded {
            feet: f.feet,
            sink: f.sink,
            align: f.align,
        };
        grounded.validate()?;
        Ok(grounded)
    }
}

impl Grounded {
    /// Whether this can be settled: what loading a scene checks. The
    /// error is a sentence naming the field.
    pub fn validate(&self) -> Result<(), String> {
        if self.feet.is_empty() || self.feet.len() > MAX_GROUNDED_FEET {
            return Err(format!(
                "Grounded has {} feet; it must have 1 to {MAX_GROUNDED_FEET}",
                self.feet.len()
            ));
        }
        if let Some(i) = self
            .feet
            .iter()
            .position(|f| !f.iter().all(|v| v.is_finite()))
        {
            return Err(format!(
                "Grounded feet[{i}] {:?} must be three finite numbers",
                self.feet[i]
            ));
        }
        if !self.sink.is_finite() {
            return Err(format!(
                "Grounded sink {} must be a finite number of metres",
                self.sink
            ));
        }
        if !(self.align.is_finite() && (0.0..=1.0).contains(&self.align)) {
            return Err(format!("Grounded align {} must be in [0, 1]", self.align));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(json: &str) -> Result<Grounded, String> {
        serde_json::from_str::<Grounded>(json).map_err(|e| e.to_string())
    }

    #[test]
    fn defaults_to_the_origin_upright_on_the_ground() {
        assert_eq!(parse("{}").unwrap(), Grounded::default());
        let g = parse(r#"{"feet": [[0.5, 0.1, 0.0]], "sink": 0.05, "align": 1.0}"#).unwrap();
        assert_eq!(g.feet, vec![[0.5, 0.1, 0.0]]);
        assert_eq!((g.sink, g.align), (0.05, 1.0));
    }

    #[test]
    fn rejects_what_cant_be_settled() {
        for (json, field) in [
            (r#"{"feet": []}"#, "feet"),
            (r#"{"align": 1.5}"#, "align"),
            (r#"{"align": -0.1}"#, "align"),
            (r#"{"sinks": 0.1}"#, "sinks"),
        ] {
            let e = parse(json).unwrap_err();
            assert!(e.contains(field), "{json}: {e}");
        }
        let many = format!(r#"{{"feet": [{}]}}"#, vec!["[0,0,0]"; 65].join(","));
        assert!(parse(&many).unwrap_err().contains("1 to 64"));
        let g = Grounded {
            sink: f32::NAN,
            ..Default::default()
        };
        assert!(g.validate().unwrap_err().contains("sink"));
        let g = Grounded {
            feet: vec![[0.0, f32::INFINITY, 0.0]],
            ..Default::default()
        };
        assert!(g.validate().unwrap_err().contains("feet[0]"));
    }
}
