//! The HUD's layout (ADR-0123): where on the screen a thing goes, a flat
//! quad put there, and the size of the screen for what computes its own.

use glam::Vec2;
use serde::{Deserialize, Serialize};

/// The size in pixels of the picture being drawn, a resource systems can
/// read: the window in `play`, kept as it's resized, and the image in
/// `render`. What draws nothing (`run`, `test`, `inspect`, `mix`) has the
/// game's default render size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewportSize {
    pub width: u32,
    pub height: u32,
}

impl ViewportSize {
    pub fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    /// Width over height.
    pub fn aspect(self) -> f32 {
        self.width as f32 / self.height as f32
    }
}

/// The engine's default render size.
impl Default for ViewportSize {
    fn default() -> Self {
        Self::new(256, 256)
    }
}

/// Which point of the screen a HUD element hangs from, by the same point
/// of its own: `bottom_right` puts its bottom right corner in the
/// screen's, `center` its middle in the middle. Its `x` and `y` then move
/// it, always right and down.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Anchor {
    #[default]
    TopLeft,
    TopCenter,
    TopRight,
    CenterLeft,
    Center,
    CenterRight,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

impl Anchor {
    pub const ALL: [Self; 9] = [
        Self::TopLeft,
        Self::TopCenter,
        Self::TopRight,
        Self::CenterLeft,
        Self::Center,
        Self::CenterRight,
        Self::BottomLeft,
        Self::BottomCenter,
        Self::BottomRight,
    ];

    /// How far across and down it is, each 0, 0.5 or 1.
    pub fn fraction(self) -> Vec2 {
        let x = match self {
            Self::TopLeft | Self::CenterLeft | Self::BottomLeft => 0.0,
            Self::TopCenter | Self::Center | Self::BottomCenter => 0.5,
            Self::TopRight | Self::CenterRight | Self::BottomRight => 1.0,
        };
        let y = match self {
            Self::TopLeft | Self::TopCenter | Self::TopRight => 0.0,
            Self::CenterLeft | Self::Center | Self::CenterRight => 0.5,
            Self::BottomLeft | Self::BottomCenter | Self::BottomRight => 1.0,
        };
        Vec2::new(x, y)
    }

    /// The top left corner, in pixels from the screen's, of something
    /// `size` big and moved by `offset`. Before the offset it's on a whole
    /// pixel, so what's centred is as sharp as what's in a corner.
    pub fn place(self, viewport: ViewportSize, size: Vec2, offset: Vec2) -> Vec2 {
        let screen = Vec2::new(viewport.width as f32, viewport.height as f32);
        (self.fraction() * (screen - size)).floor() + offset
    }

    pub fn is_top_left(&self) -> bool {
        *self == Self::TopLeft
    }
}

/// A flat rectangle on the screen: a health bar, a crosshair's arm, a
/// panel behind text. It's drawn over the finished picture and under every
/// `Text`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "HudQuadFields")]
pub struct HudQuad {
    /// Pixels it's moved right and down from where `anchor` puts it.
    pub x: f32,
    pub y: f32,
    /// Pixels. With either 0 there's nothing to see.
    pub width: f32,
    pub height: f32,
    /// Linear, 0 to 1, as `Text`'s is.
    pub color: [f32; 3],
    /// 0 (not there) to 1 (hides what's behind it).
    pub alpha: f32,
    pub anchor: Anchor,
    /// Higher ones are over lower ones; in one layer, later entities are
    /// over earlier.
    pub layer: i32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HudQuadFields {
    #[serde(default)]
    x: f32,
    #[serde(default)]
    y: f32,
    width: f32,
    height: f32,
    #[serde(default = "white")]
    color: [f32; 3],
    #[serde(default = "opaque")]
    alpha: f32,
    #[serde(default)]
    anchor: Anchor,
    #[serde(default)]
    layer: i32,
}

fn white() -> [f32; 3] {
    [1.0; 3]
}

fn opaque() -> f32 {
    1.0
}

impl TryFrom<HudQuadFields> for HudQuad {
    type Error = String;

    fn try_from(f: HudQuadFields) -> Result<Self, String> {
        let quad = Self {
            x: f.x,
            y: f.y,
            width: f.width,
            height: f.height,
            color: f.color,
            alpha: f.alpha,
            anchor: f.anchor,
            layer: f.layer,
        };
        quad.validate()?;
        Ok(quad)
    }
}

/// White, opaque, in the top left corner and of no size.
impl Default for HudQuad {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
            color: white(),
            alpha: opaque(),
            anchor: Anchor::TopLeft,
            layer: 0,
        }
    }
}

impl HudQuad {
    /// Whether it can be drawn. The error is a sentence naming the field.
    pub fn validate(&self) -> Result<(), String> {
        for (name, v) in [("x", self.x), ("y", self.y)] {
            if !v.is_finite() {
                return Err(format!("{name} must be finite, not {v}"));
            }
        }
        for (name, v) in [("width", self.width), ("height", self.height)] {
            if !(v.is_finite() && v >= 0.0) {
                return Err(format!("{name} must be 0 or more pixels, not {v}"));
            }
        }
        for v in self.color {
            if !(0.0..=1.0).contains(&v) {
                return Err(format!("color must be from 0 to 1, not {v}"));
            }
        }
        if !(0.0..=1.0).contains(&self.alpha) {
            return Err(format!("alpha must be from 0 to 1, not {}", self.alpha));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_anchor_puts_the_same_point_of_both_together() {
        let size = Vec2::new(100.0, 20.0);
        for (width, height) in [(1280, 720), (1920, 1080), (641, 359)] {
            let viewport = ViewportSize::new(width, height);
            for anchor in Anchor::ALL {
                let f = anchor.fraction();
                let screen = Vec2::new(width as f32, height as f32);
                let at = anchor.place(viewport, size, Vec2::ZERO);
                let apart = f * screen - (at + f * size);
                assert!(
                    apart.cmpge(Vec2::ZERO).all() && apart.cmplt(Vec2::ONE).all(),
                    "{anchor:?} at {width}x{height}: {at}"
                );
                assert_eq!(at, at.floor(), "{anchor:?}: on a whole pixel");
                let moved = anchor.place(viewport, size, Vec2::new(-8.0, 3.0));
                assert_eq!(moved - at, Vec2::new(-8.0, 3.0));
            }
        }
    }

    #[test]
    fn a_quad_is_checked_as_its_read() {
        let quad: HudQuad = serde_json::from_value(json!({
            "width": 200, "height": 16, "anchor": "bottom_center", "y": -24
        }))
        .unwrap();
        assert_eq!(quad.anchor, Anchor::BottomCenter);
        assert_eq!((quad.color, quad.alpha, quad.layer), ([1.0; 3], 1.0, 0));
        let back = serde_json::to_value(quad).unwrap();
        assert_eq!(serde_json::from_value::<HudQuad>(back).unwrap(), quad);
        for (bad, says) in [
            (json!({ "width": -1, "height": 1 }), "width"),
            (json!({ "width": 1, "height": 1, "alpha": 1.5 }), "alpha"),
            (
                json!({ "width": 1, "height": 1, "color": [2, 0, 0] }),
                "color",
            ),
            (
                json!({ "width": 1, "height": 1, "anchor": "middle" }),
                "middle",
            ),
            (json!({ "width": 1, "height": 1, "colour": 1 }), "colour"),
            (json!({ "width": 1 }), "height"),
        ] {
            let err = serde_json::from_value::<HudQuad>(bad).unwrap_err();
            assert!(err.to_string().contains(says), "{err}");
        }
    }
}
