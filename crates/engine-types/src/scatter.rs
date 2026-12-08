//! Instanced scatter (ADR-0078): one entity's mesh placed many times, each
//! placement without an entity of its own, for foliage by the ten
//! thousand.

use std::sync::Arc;

use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

/// At most this many placements in one [`Scatter`].
pub const MAX_SCATTER_PLACEMENTS: usize = 1_000_000;

/// A scatter's cells' side, in metres, when it doesn't give one.
pub const DEFAULT_SCATTER_CELL: f32 = 64.0;

/// One copy of a scatter's mesh: where it stands, turned and scaled
/// uniformly. A placement written as a row turns only about +Y; settling
/// on the ground with `align` (ADR-0074) may tilt it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScatterPlacement {
    pub position: Vec3,
    pub rotation: Quat,
    pub scale: f32,
}

impl ScatterPlacement {
    /// The placement as a `Transform`, its scale on every axis.
    pub fn transform(&self) -> crate::Transform {
        crate::Transform {
            position: self.position,
            rotation: self.rotation,
            scale: Vec3::splat(self.scale),
        }
    }
}

/// Draws its entity's mesh at each of `placements` instead of once
/// (ADR-0078): placement `p` draws the `MeshRef` and `Material` at
/// `p · Transform`, so the entity's `Transform` is the mesh's pose inside
/// every placement (`{}` for none). The placements have no entities, so a
/// scatter costs the renderer per cell, not per placement: they're
/// grouped into square cells `cell` metres on a side, aligned to the world
/// grid on x and z, each culled as one and drawn as instances, choosing
/// each placement's level of detail.
///
/// In a scene file each placement is a row of 3 to 5 numbers, `[x, y, z]`,
/// `[x, y, z, yaw]` or `[x, y, z, yaw, scale]`: `yaw` in radians about +Y
/// (0 by default), `scale` uniform (1 by default). With `Grounded` on the
/// same entity each placement is settled on the terrain when the scene
/// loads, its feet in the placement's space.
///
/// A world dump shows a summary (`ScatterSummary`), not the placements:
/// their number, the box around their positions, and a digest of every
/// placement's bits, which a determinism diff compares.
///
/// Fails to load (`SCENE_COMPONENT_ERROR`) with no placements or more than
/// [`MAX_SCATTER_PLACEMENTS`], a row that isn't 3 to 5 finite numbers, a
/// scale that isn't positive, a `cell` outside 1 to 10,000 metres, or an
/// unknown key.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(try_from = "ScatterFields")]
pub struct Scatter {
    /// Shared, so copying the component (the renderer keeps one) never
    /// copies the placements; replaced whole, never written in place.
    pub placements: Arc<[ScatterPlacement]>,
    /// The cells' side, metres.
    pub cell: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScatterFields {
    placements: Vec<Vec<f32>>,
    #[serde(default = "default_cell")]
    cell: f32,
}

fn default_cell() -> f32 {
    DEFAULT_SCATTER_CELL
}

impl TryFrom<ScatterFields> for Scatter {
    type Error = String;

    fn try_from(f: ScatterFields) -> Result<Self, String> {
        let placements = f
            .placements
            .iter()
            .enumerate()
            .map(|(i, row)| {
                if !(3..=5).contains(&row.len()) {
                    return Err(format!(
                        "Scatter placements[{i}] has {} numbers; a placement is [x, y, z], [x, y, z, yaw] or [x, y, z, yaw, scale]",
                        row.len()
                    ));
                }
                Ok(ScatterPlacement {
                    position: Vec3::new(row[0], row[1], row[2]),
                    rotation: Quat::from_rotation_y(row.get(3).copied().unwrap_or(0.0)),
                    scale: row.get(4).copied().unwrap_or(1.0),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        // A non-finite yaw makes a non-finite rotation, which `validate`
        // reports.
        if let Some(i) = f
            .placements
            .iter()
            .position(|row| !row.iter().all(|v| v.is_finite()))
        {
            return Err(format!(
                "Scatter placements[{i}] {:?} must be finite numbers",
                f.placements[i]
            ));
        }
        let scatter = Scatter {
            placements: placements.into(),
            cell: f.cell,
        };
        scatter.validate()?;
        Ok(scatter)
    }
}

impl Scatter {
    /// Whether this can be drawn: what loading a scene checks, and the
    /// renderer again for a scatter built in Rust. The error is a sentence
    /// naming the field.
    pub fn validate(&self) -> Result<(), String> {
        let n = self.placements.len();
        if n == 0 || n > MAX_SCATTER_PLACEMENTS {
            return Err(format!(
                "Scatter has {n} placements; it must have 1 to {MAX_SCATTER_PLACEMENTS}"
            ));
        }
        if !(self.cell.is_finite() && (1.0..=10_000.0).contains(&self.cell)) {
            return Err(format!(
                "Scatter cell {} must be from 1 to 10000 metres",
                self.cell
            ));
        }
        for (i, p) in self.placements.iter().enumerate() {
            if !(p.position.is_finite() && p.rotation.is_finite()) {
                return Err(format!(
                    "Scatter placements[{i}] must have a finite position and rotation"
                ));
            }
            if !(p.scale.is_finite() && p.scale > 0.0) {
                return Err(format!(
                    "Scatter placements[{i}] scale {} must be a positive number",
                    p.scale
                ));
            }
            if !p.rotation.is_normalized() {
                return Err(format!(
                    "Scatter placements[{i}] rotation {:?} must be a unit quaternion",
                    p.rotation.to_array()
                ));
            }
        }
        Ok(())
    }

    /// What a world dump shows of it (ADR-0078).
    pub fn summary(&self) -> ScatterSummary {
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        // FNV-1a, 64-bit, over every placement's bits in order: stable
        // across runs and platforms, and needs nothing.
        let mut digest: u64 = 0xcbf2_9ce4_8422_2325;
        let mut eat = |word: u32| {
            for byte in word.to_le_bytes() {
                digest ^= u64::from(byte);
                digest = digest.wrapping_mul(0x0000_0100_0000_01b3);
            }
        };
        for p in self.placements.iter() {
            min = min.min(p.position);
            max = max.max(p.position);
            let words = p
                .position
                .to_array()
                .into_iter()
                .chain(p.rotation.to_array());
            words.chain([p.scale]).for_each(|v| eat(v.to_bits()));
        }
        eat(self.cell.to_bits());
        ScatterSummary {
            placements: self.placements.len(),
            cell: self.cell,
            bounds: ScatterBounds {
                min: min.to_array(),
                max: max.to_array(),
            },
            digest: format!("{digest:016x}"),
        }
    }
}

/// A [`Scatter`] in a world dump: its placements' number, the box around
/// their positions, and a digest (FNV-1a, 64-bit, hex) of every
/// placement's bits and the cell size, so two dumps differ when any
/// placement does.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ScatterSummary {
    pub placements: usize,
    pub cell: f32,
    pub bounds: ScatterBounds,
    pub digest: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ScatterBounds {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl Serialize for Scatter {
    /// The summary: a scatter of ten thousand placements dumps as five
    /// keys, not ten thousand rows.
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.summary().serialize(serializer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(json: &str) -> Result<Scatter, String> {
        serde_json::from_str::<Scatter>(json).map_err(|e| e.to_string())
    }

    #[test]
    fn rows_default_to_no_turn_and_unit_scale() {
        let s =
            parse(r#"{"placements": [[1, 2, 3], [4, 5, 6, 1.5], [7, 8, 9, -0.5, 2]]}"#).unwrap();
        assert_eq!(s.cell, DEFAULT_SCATTER_CELL);
        assert_eq!(s.placements.len(), 3);
        assert_eq!(s.placements[0].position, Vec3::new(1.0, 2.0, 3.0));
        assert_eq!(s.placements[0].rotation, Quat::IDENTITY);
        assert_eq!(s.placements[0].scale, 1.0);
        assert_eq!(s.placements[1].rotation, Quat::from_rotation_y(1.5));
        assert_eq!(s.placements[2].rotation, Quat::from_rotation_y(-0.5));
        assert_eq!(s.placements[2].scale, 2.0);
        let s = parse(r#"{"placements": [[0, 0, 0]], "cell": 8}"#).unwrap();
        assert_eq!(s.cell, 8.0);
    }

    #[test]
    fn rejects_what_cant_be_drawn() {
        for (json, says) in [
            (r#"{"placements": []}"#, "1 to"),
            (r#"{"placements": [[1, 2]]}"#, "placements[0] has 2 numbers"),
            (
                r#"{"placements": [[0, 0, 0], [1, 2, 3, 4, 5, 6]]}"#,
                "placements[1] has 6",
            ),
            (r#"{"placements": [[0, 0, 0, 0, 0]]}"#, "positive"),
            (r#"{"placements": [[0, 0, 0, 0, -1]]}"#, "positive"),
            (r#"{"placements": [[0, 0, 0]], "cell": 0.5}"#, "cell"),
            (r#"{"placements": [[0, 0, 0]], "cells": 8}"#, "cells"),
            (r#"{"cell": 8}"#, "placements"),
        ] {
            let e = parse(json).unwrap_err();
            assert!(e.contains(says), "{json}: {e}");
        }
        let s = Scatter {
            placements: vec![ScatterPlacement {
                position: Vec3::new(0.0, f32::NAN, 0.0),
                rotation: Quat::IDENTITY,
                scale: 1.0,
            }]
            .into(),
            cell: 32.0,
        };
        assert!(s.validate().unwrap_err().contains("placements[0]"));
    }

    #[test]
    fn dumps_a_summary_whose_digest_follows_every_bit() {
        let s = parse(r#"{"placements": [[1, 2, 3], [-4, 5, 6, 1.5, 2]]}"#).unwrap();
        let json = serde_json::to_value(&s).unwrap();
        assert_eq!(json["placements"], 2);
        assert_eq!(json["cell"], 64.0);
        assert_eq!(json["bounds"]["min"], serde_json::json!([-4.0, 2.0, 3.0]));
        assert_eq!(json["bounds"]["max"], serde_json::json!([1.0, 5.0, 6.0]));
        let digest = json["digest"].as_str().unwrap().to_string();
        assert_eq!(digest.len(), 16);
        assert_eq!(s.summary().digest, digest, "stable");
        let moved = parse(r#"{"placements": [[1, 2, 3], [-4, 5, 6.0001, 1.5, 2]]}"#).unwrap();
        assert_ne!(moved.summary().digest, digest);
        let recelled =
            parse(r#"{"placements": [[1, 2, 3], [-4, 5, 6, 1.5, 2]], "cell": 16}"#).unwrap();
        assert_ne!(recelled.summary().digest, digest);
    }
}
