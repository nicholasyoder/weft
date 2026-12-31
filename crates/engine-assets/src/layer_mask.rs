//! A terrain layer's mask on the CPU (ADR-0101): how much of the layer is
//! laid at a point, read as the renderer's shader reads it, and how the
//! layers over a point share it.

use crate::error::AssetError;
use crate::store::AssetStore;
use crate::texture_import::decode_texture;

/// A mask's red channel, row 0 toward -Z.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayerMask {
    pub width: u32,
    pub height: u32,
    pub values: Vec<u8>,
}

impl LayerMask {
    /// The texture at `hash` as a mask.
    pub fn load(store: &AssetStore, hash: &str) -> Result<Self, AssetError> {
        let image = decode_texture(&store.get(hash)?, hash)?;
        Ok(Self {
            width: image.width(),
            height: image.height(),
            values: image.pixels().map(|p| p.0[0]).collect(),
        })
    }

    /// The mask at `(u, v)`, each 0 to 1 over the terrain from its -X, -Z
    /// corner: bilinear between texels' centres, the edge's past them.
    pub fn at(&self, u: f32, v: f32) -> f32 {
        let along = |t: f32, n: u32| {
            let x = (t * n as f32 - 0.5).clamp(0.0, (n - 1) as f32);
            let i = (x as u32).min(n.saturating_sub(2));
            (i, (i + 1).min(n - 1), x - i as f32)
        };
        let (x0, x1, fx) = along(u, self.width);
        let (y0, y1, fy) = along(v, self.height);
        let texel = |x: u32, y: u32| f32::from(self.values[(y * self.width + x) as usize]);
        let top = texel(x0, y0) * (1.0 - fx) + texel(x1, y0) * fx;
        let bottom = texel(x0, y1) * (1.0 - fx) + texel(x1, y1) * fx;
        (top * (1.0 - fy) + bottom * fy) / 255.0
    }
}

/// Each layer's share of a point, summing to 1: `over` is every later
/// layer's mask there and its `height_blend`. The same edge as the shader's
/// with the layers' heights level; what it does stone by stone is below what
/// a foot covers.
pub fn layer_weights(over: impl IntoIterator<Item = (f32, f32)>) -> Vec<f32> {
    let mut weights = vec![1.0];
    for (mask, height_blend) in over {
        let share = if mask <= 0.0 {
            0.0
        } else {
            let k = 8.0 * height_blend;
            let t = (mask * (1.0 + k) - k * 0.5).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };
        for weight in &mut weights {
            *weight *= 1.0 - share;
        }
        weights.push(share);
    }
    weights
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mask_is_read_between_its_texels_centres() {
        let mask = LayerMask {
            width: 2,
            height: 2,
            values: vec![0, 255, 0, 51],
        };
        // Texels' centres are at 0.25 and 0.75.
        for (u, v, want) in [
            (0.25, 0.25, 0.0),
            (0.75, 0.25, 1.0),
            (0.75, 0.75, 0.2),
            (0.5, 0.25, 0.5),
            (0.75, 0.5, 0.6),
            (1.0, 0.0, 1.0),
            (-3.0, 0.0, 0.0),
        ] {
            assert!((mask.at(u, v) - want).abs() < 1e-6, "{u}, {v}");
        }
        let one = LayerMask {
            width: 1,
            height: 1,
            values: vec![255],
        };
        assert_eq!(one.at(0.3, 0.9), 1.0);
    }

    #[test]
    fn layers_share_a_point_in_order() {
        assert_eq!(layer_weights([]), [1.0]);
        assert_eq!(layer_weights([(0.0, 0.5), (1.0, 0.0)]), [0.0, 0.0, 1.0]);
        // A later layer covers the ones before.
        let w = layer_weights([(1.0, 0.3), (0.5, 0.7)]);
        assert_eq!((w[0], w[1], w[2]), (0.0, 0.5, 0.5));
        for blend in [0.0, 0.5, 1.0] {
            let w = layer_weights([(0.3, blend), (0.6, blend), (0.2, blend)]);
            assert!((w.iter().sum::<f32>() - 1.0).abs() < 1e-6, "{w:?}");
        }
    }
}
