//! Heightmap terrain (ADR-0070): ground drawn from a heightmap in the asset
//! store and painted with blended ground materials. It lives here, not in
//! `engine-render`, because physics reads it too: a `Collider` with
//! `kind = "terrain"` is the same heightmap as a heightfield.

use serde::{Deserialize, Serialize};

/// At most this many layers in a [`Terrain`].
pub const MAX_TERRAIN_LAYERS: usize = 8;

/// Ground drawn from a heightmap (ADR-0070).
///
/// The heightmap is a 16-bit grayscale image in the store (`engine import
/// --heightmap`). Its samples lie on a regular grid covering `size` metres
/// along x and z, centred on the entity's `Transform.position`: the first
/// column at `-size[0] / 2`, the last at `+size[0] / 2`, the first row at
/// `-size[1] / 2` (toward -Z). A sample of 0 is `height_range[0]` metres
/// above the position, 65535 is `height_range[1]`. The `Transform` places
/// and turns the terrain; its scale must be 1 (`size` and `height_range`
/// are the extent).
///
/// `layers` paint it, bottom first. The first covers everything; each
/// later one is laid over the ones below where its `mask` says (0 none,
/// 1 all), its edge broken up by its height texture (`height_blend`).
///
/// A `Collider` with `shape = { kind = "terrain" }` on the same entity (and
/// a fixed `RigidBody`) makes it solid, triangulated exactly as it's drawn
/// at its finest level.
///
/// Fails to load (`SCENE_COMPONENT_ERROR`) on a non-positive or non-finite
/// size, a non-finite or inverted height range, no layers or more than
/// [`MAX_TERRAIN_LAYERS`], a mask on the first layer or none on a later
/// one, or a layer value out of range. Unknown keys are rejected.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "TerrainFields")]
pub struct Terrain {
    /// The heightmap's content hash.
    pub heightmap: String,
    /// Metres along x and z the heightmap covers, corner sample to corner
    /// sample.
    pub size: [f32; 2],
    /// Metres above the entity's position of the heightmap's 0 and 65535.
    pub height_range: [f32; 2],
    pub layers: Vec<TerrainLayer>,
    /// How much a slow, large-scale brightness and color variation breaks
    /// up the layers' tiling, from 0 (none) to 1. 0.3 by default.
    pub macro_variation: f32,
    /// Whether it casts shadows. `true` by default.
    pub casts_shadow: bool,
    /// Whether light probes see it. `true` by default.
    pub in_light_probes: bool,
    /// Whether it's drawn at all. `true` by default; hidden terrain still
    /// collides.
    pub visible: bool,
}

/// One ground material of a [`Terrain`] (ADR-0070), tiled across it in
/// world space.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerrainLayer {
    /// A tint multiplying `texture` (linear RGB). White by default.
    #[serde(default = "white")]
    pub color: [f32; 3],
    /// Base color, sRGB.
    #[serde(default)]
    pub texture: Option<String>,
    /// Tangent-space normal map (OpenGL convention, as glTF's), its u
    /// along +X and v along +Z.
    #[serde(default)]
    pub normal_texture: Option<String>,
    /// Packed occlusion (R), roughness (G) and metallic (B), as Poly Haven
    /// ships its "arm" maps and glTF reads `occlusionTexture` and
    /// `metallicRoughnessTexture`.
    #[serde(default)]
    pub arm_texture: Option<String>,
    /// The surface's relief (R, brighter is higher), which decides where
    /// the layer shows first along a mask's edge. Without one, the
    /// occlusion in `arm_texture` stands in (crevices are low), and
    /// without that the layer is flat.
    #[serde(default)]
    pub height_texture: Option<String>,
    /// Multiplies the roughness. 1 by default.
    #[serde(default = "one")]
    pub roughness: f32,
    /// Scales the normal map's tilt, like `Material.normal_scale`.
    #[serde(default = "one")]
    pub normal_scale: f32,
    /// Metres one repeat of the textures covers.
    #[serde(default = "default_tile")]
    pub tile: f32,
    /// Where the layer is laid over the ones below: a grayscale texture
    /// (R) stretched over the whole terrain, its pixels covering equal
    /// cells, 0 none and 1 all. Every layer but the first has one; the
    /// first has none.
    #[serde(default)]
    pub mask: Option<String>,
    /// From 0 (the mask alone sets the edge, a plain crossfade) to 1 (the
    /// layers' heights do: the higher shows through, so stones poke out of
    /// leaves and leaves settle into the stones' gaps). 0.5 by default.
    #[serde(default = "half")]
    pub height_blend: f32,
    /// What it is underfoot (`"gravel"`), for `engine_physics::ground_at`
    /// (ADR-0101): a name of the scene's own, that its `Footsteps` or a
    /// game's systems know. Layers can share one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<String>,
}

fn white() -> [f32; 3] {
    [1.0; 3]
}

fn one() -> f32 {
    1.0
}

fn half() -> f32 {
    0.5
}

fn default_tile() -> f32 {
    2.0
}

fn yes() -> bool {
    true
}

fn default_macro_variation() -> f32 {
    0.3
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TerrainFields {
    heightmap: String,
    size: [f32; 2],
    height_range: [f32; 2],
    layers: Vec<TerrainLayer>,
    #[serde(default = "default_macro_variation")]
    macro_variation: f32,
    #[serde(default = "yes")]
    casts_shadow: bool,
    #[serde(default = "yes")]
    in_light_probes: bool,
    #[serde(default = "yes")]
    visible: bool,
}

impl TryFrom<TerrainFields> for Terrain {
    type Error = String;

    fn try_from(f: TerrainFields) -> Result<Self, String> {
        let terrain = Terrain {
            heightmap: f.heightmap,
            size: f.size,
            height_range: f.height_range,
            layers: f.layers,
            macro_variation: f.macro_variation,
            casts_shadow: f.casts_shadow,
            in_light_probes: f.in_light_probes,
            visible: f.visible,
        };
        terrain.validate()?;
        Ok(terrain)
    }
}

impl Terrain {
    /// Whether this terrain can be drawn and collided with: what loading
    /// a scene checks, and the renderer and physics again for a world
    /// built in Rust. The error is a sentence naming the field.
    pub fn validate(&self) -> Result<(), String> {
        if self.heightmap.is_empty() {
            return Err("terrain heightmap must be a content hash".to_string());
        }
        if !self.size.iter().all(|s| s.is_finite() && *s > 0.0) {
            return Err(format!(
                "terrain size {:?} must be two finite, positive numbers of metres",
                self.size
            ));
        }
        let [lo, hi] = self.height_range;
        if !(lo.is_finite() && hi.is_finite() && lo <= hi) {
            return Err(format!(
                "terrain height_range {:?} must be two finite numbers of metres, the first no higher than the second",
                self.height_range
            ));
        }
        if !(self.macro_variation.is_finite() && (0.0..=1.0).contains(&self.macro_variation)) {
            return Err(format!(
                "terrain macro_variation {} must be in [0, 1]",
                self.macro_variation
            ));
        }
        if self.layers.is_empty() || self.layers.len() > MAX_TERRAIN_LAYERS {
            return Err(format!(
                "terrain has {} layers; it must have 1 to {MAX_TERRAIN_LAYERS}",
                self.layers.len()
            ));
        }
        for (i, layer) in self.layers.iter().enumerate() {
            let field = |name: &str| format!("terrain layers[{i}].{name}");
            match (i, &layer.mask) {
                (0, Some(_)) => {
                    return Err(format!(
                        "{} must be left out: the first layer covers the whole terrain",
                        field("mask")
                    ))
                }
                (1.., None) => {
                    return Err(format!(
                        "{} is missing: every layer but the first is laid on by a mask",
                        field("mask")
                    ))
                }
                _ => {}
            }
            if !layer.color.iter().all(|c| c.is_finite() && *c >= 0.0) {
                return Err(format!(
                    "{} {:?} must be finite and non-negative",
                    field("color"),
                    layer.color
                ));
            }
            if layer.surface.as_deref() == Some("") {
                return Err(format!(
                    "{} is empty: leave it out instead",
                    field("surface")
                ));
            }
            if !(layer.tile.is_finite() && layer.tile > 0.0) {
                return Err(format!(
                    "{} {} must be a finite, positive number of metres",
                    field("tile"),
                    layer.tile
                ));
            }
            for (name, value) in [
                ("roughness", layer.roughness),
                ("height_blend", layer.height_blend),
            ] {
                if !(value.is_finite() && (0.0..=1.0).contains(&value)) {
                    return Err(format!("{} {value} must be in [0, 1]", field(name)));
                }
            }
            if !layer.normal_scale.is_finite() {
                return Err(format!(
                    "{} {} must be finite",
                    field("normal_scale"),
                    layer.normal_scale
                ));
            }
        }
        Ok(())
    }

    /// The height in metres above the entity's position of a heightmap
    /// sample.
    pub fn sample_height(&self, sample: u16) -> f32 {
        let [lo, hi] = self.height_range;
        lo + (hi - lo) * (f32::from(sample) / 65535.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(json: serde_json::Value) -> Result<Terrain, String> {
        serde_json::from_value(json).map_err(|e| e.to_string())
    }

    fn base() -> serde_json::Value {
        serde_json::json!({
            "heightmap": "abc",
            "size": [100.0, 80.0],
            "height_range": [-2.0, 30.0],
            "layers": [{ "texture": "leaves", "tile": 1.5 }],
        })
    }

    #[test]
    fn a_terrain_gets_its_defaults_and_round_trips() {
        let terrain = parse(base()).unwrap();
        assert_eq!(terrain.macro_variation, 0.3);
        assert!(terrain.casts_shadow && terrain.in_light_probes && terrain.visible);
        let layer = &terrain.layers[0];
        assert_eq!(layer.color, [1.0; 3]);
        assert_eq!((layer.roughness, layer.normal_scale), (1.0, 1.0));
        assert_eq!((layer.tile, layer.height_blend), (1.5, 0.5));
        let back = parse(serde_json::to_value(&terrain).unwrap()).unwrap();
        assert_eq!(back, terrain);
        assert_eq!(terrain.sample_height(0), -2.0);
        assert_eq!(terrain.sample_height(65535), 30.0);
    }

    #[test]
    fn invalid_terrains_fail_naming_the_field() {
        let cases = [
            (serde_json::json!({ "size": [0.0, 10.0] }), "size"),
            (
                serde_json::json!({ "height_range": [5.0, 1.0] }),
                "height_range",
            ),
            (
                serde_json::json!({ "macro_variation": 2.0 }),
                "macro_variation",
            ),
            (serde_json::json!({ "layers": [] }), "layers"),
            (
                serde_json::json!({ "layers": [{ "mask": "m" }] }),
                "layers[0].mask",
            ),
            (
                serde_json::json!({ "layers": [{}, { "tile": 2.0 }] }),
                "layers[1].mask",
            ),
            (
                serde_json::json!({ "layers": [{ "tile": -1.0 }] }),
                "layers[0].tile",
            ),
            (
                serde_json::json!({ "layers": [{ "height_blend": 1.5 }] }),
                "height_blend",
            ),
            (
                serde_json::json!({ "layers": [{ "color": [1.0, -1.0, 1.0] }] }),
                "color",
            ),
            (serde_json::json!({ "layers": [{ "tilee": 1.0 }] }), "tilee"),
            (serde_json::json!({ "heightmapp": "x" }), "heightmapp"),
        ];
        for (patch, field) in cases {
            let mut json = base();
            json.as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            let err = parse(json).unwrap_err();
            assert!(err.contains(field), "{patch}: {err}");
        }
        let nine = serde_json::json!([{}, {"mask": "a"}, {"mask": "a"}, {"mask": "a"},
            {"mask": "a"}, {"mask": "a"}, {"mask": "a"}, {"mask": "a"}, {"mask": "a"}]);
        let mut json = base();
        json["layers"] = nine;
        assert!(parse(json).unwrap_err().contains("1 to 8"));
    }
}
