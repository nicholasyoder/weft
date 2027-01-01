//! Ribbons (ADR-0114): a strip drawn through where an entity has been.

use std::sync::Arc;

use glam::Vec3;
use serde::{Deserialize, Serialize, Serializer};

/// At most this many points in one ribbon: past it, the oldest go.
pub const MAX_RIBBON_POINTS: usize = 1024;

/// Leaves a strip behind its entity: a trail, a wake, a streak. The
/// `ribbons` system lays a point of it every `spacing` metres the entity
/// moves and ages them; what's drawn is a function of those points.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "RibbonFields")]
pub struct Ribbon {
    /// Seconds a point of it lasts.
    pub lifetime: f32,
    /// Metres across where it's laid, and at the end of its life.
    pub width_start: f32,
    pub width_end: f32,
    /// Metres between its points, at least.
    pub spacing: f32,
    /// Where on the entity it's laid from, in the `Transform`'s space.
    pub offset: [f32; 3],
    pub facing: RibbonFacing,
    /// Linear.
    pub color_start: [f32; 3],
    pub color_end: [f32; 3],
    /// 0 to 1.
    pub opacity_start: f32,
    pub opacity_end: f32,
    /// Whether it covers what's behind it or adds to it.
    pub blend: RibbonBlend,
    /// Whether its colors are what it reflects of the scene's light, or
    /// light of its own.
    pub lit: bool,
    pub pattern: RibbonPattern,
    /// Metres its pattern takes to come again.
    pub tile: f32,
    /// Metres a second its pattern runs back along it.
    pub scroll: f32,
    /// Metres over which it fades toward what's behind it.
    pub soft_distance: f32,
    /// It lays none while the entity is slower than this, m/s.
    pub min_speed: f32,
    /// Laid on the water its entity is in, where it stays on the surface
    /// and drifts with the current: a wake.
    pub on_water: bool,
    pub emitting: bool,
}

/// Which way a ribbon's broad side is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RibbonFacing {
    /// Toward whoever looks.
    #[default]
    Camera,
    /// Along the entity's own up, or the water's.
    Flat,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RibbonBlend {
    #[default]
    Alpha,
    Additive,
}

/// What a ribbon's opacity is across and along it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RibbonPattern {
    /// Most in the middle, none at the edges.
    #[default]
    Smooth,
    /// Long streaks.
    Streaks,
    /// Broken up like foam.
    Foam,
    /// Foam along both edges and little between: what a hull or a wader
    /// leaves.
    Wake,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, default)]
struct RibbonFields {
    lifetime: f32,
    width_start: f32,
    width_end: f32,
    spacing: f32,
    offset: [f32; 3],
    facing: RibbonFacing,
    color_start: [f32; 3],
    color_end: [f32; 3],
    opacity_start: f32,
    opacity_end: f32,
    blend: RibbonBlend,
    lit: bool,
    pattern: RibbonPattern,
    tile: f32,
    scroll: f32,
    soft_distance: f32,
    min_speed: f32,
    on_water: bool,
    emitting: bool,
}

impl Default for RibbonFields {
    fn default() -> Self {
        let r = Ribbon::default();
        Self {
            lifetime: r.lifetime,
            width_start: r.width_start,
            width_end: r.width_end,
            spacing: r.spacing,
            offset: r.offset,
            facing: r.facing,
            color_start: r.color_start,
            color_end: r.color_end,
            opacity_start: r.opacity_start,
            opacity_end: r.opacity_end,
            blend: r.blend,
            lit: r.lit,
            pattern: r.pattern,
            tile: r.tile,
            scroll: r.scroll,
            soft_distance: r.soft_distance,
            min_speed: r.min_speed,
            on_water: r.on_water,
            emitting: r.emitting,
        }
    }
}

impl TryFrom<RibbonFields> for Ribbon {
    type Error = String;

    fn try_from(f: RibbonFields) -> Result<Self, String> {
        let ribbon = Ribbon {
            lifetime: f.lifetime,
            width_start: f.width_start,
            width_end: f.width_end,
            spacing: f.spacing,
            offset: f.offset,
            facing: f.facing,
            color_start: f.color_start,
            color_end: f.color_end,
            opacity_start: f.opacity_start,
            opacity_end: f.opacity_end,
            blend: f.blend,
            lit: f.lit,
            pattern: f.pattern,
            tile: f.tile,
            scroll: f.scroll,
            soft_distance: f.soft_distance,
            min_speed: f.min_speed,
            on_water: f.on_water,
            emitting: f.emitting,
        };
        ribbon.validate()?;
        Ok(ribbon)
    }
}

impl Default for Ribbon {
    fn default() -> Self {
        Self {
            lifetime: 1.0,
            width_start: 0.1,
            width_end: 0.0,
            spacing: 0.1,
            offset: [0.0; 3],
            facing: RibbonFacing::Camera,
            color_start: [1.0; 3],
            color_end: [1.0; 3],
            opacity_start: 1.0,
            opacity_end: 0.0,
            blend: RibbonBlend::Alpha,
            lit: false,
            pattern: RibbonPattern::Smooth,
            tile: 1.0,
            scroll: 0.0,
            soft_distance: 0.0,
            min_speed: 0.0,
            on_water: false,
            emitting: true,
        }
    }
}

impl Ribbon {
    /// Whether it can be laid and drawn. The error is a sentence naming
    /// the field.
    pub fn validate(&self) -> Result<(), String> {
        for (name, v, lo, hi) in [
            ("lifetime", self.lifetime, 0.01, 600.0),
            ("width_start", self.width_start, 0.0, 1000.0),
            ("width_end", self.width_end, 0.0, 1000.0),
            ("spacing", self.spacing, 0.001, 1000.0),
            ("opacity_start", self.opacity_start, 0.0, 1.0),
            ("opacity_end", self.opacity_end, 0.0, 1.0),
            ("tile", self.tile, 0.001, 10_000.0),
            ("scroll", self.scroll, -1000.0, 1000.0),
            ("soft_distance", self.soft_distance, 0.0, 1000.0),
            ("min_speed", self.min_speed, 0.0, 1000.0),
        ] {
            if !(v.is_finite() && (lo..=hi).contains(&v)) {
                return Err(format!(
                    "Ribbon {name} must be a number from {lo} to {hi} (got {v})"
                ));
            }
        }
        for (name, v, least) in [
            ("offset", self.offset, f32::MIN),
            ("color_start", self.color_start, 0.0),
            ("color_end", self.color_end, 0.0),
        ] {
            if !v.iter().all(|c| c.is_finite() && *c >= least) {
                let what = match name {
                    "offset" => "finite",
                    _ => "finite and not negative",
                };
                return Err(format!(
                    "Ribbon {name} must be three numbers, {what} (got {v:?})"
                ));
            }
        }
        Ok(())
    }
}

/// Where an entity's [`Ribbon`] has been laid: the `ribbons` system's. The
/// dump shows a summary.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(from = "RibbonSummary")]
pub struct RibbonTrail {
    /// Oldest first.
    pub points: Arc<[RibbonPoint]>,
    /// Where it's being laid now, between its last point and the next;
    /// `None` while it isn't.
    pub head: Option<RibbonPoint>,
    /// Where its entity was, if it has been seen.
    pub was: Option<Vec3>,
}

/// One point of a strip.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RibbonPoint {
    pub position: Vec3,
    /// Out of a flat one.
    pub up: Vec3,
    /// Seconds since it was laid.
    pub age: f32,
    /// Metres along the strip.
    pub along: f32,
    /// Whether it starts a strip, apart from the point before.
    pub starts: bool,
}

/// What a world dump shows of a [`RibbonTrail`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RibbonSummary {
    pub points: usize,
    /// Metres, over all its strips.
    pub length: f32,
    /// A 64-bit FNV-1a, 16 hex digits, of every point.
    pub digest: String,
}

impl RibbonTrail {
    /// Its points and its head.
    pub fn all(&self) -> impl Iterator<Item = &RibbonPoint> {
        self.points.iter().chain(self.head.as_ref())
    }

    pub fn summary(&self) -> RibbonSummary {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        let (mut length, mut before) = (0.0, None::<Vec3>);
        for p in self.all() {
            let values = [p.position.to_array(), p.up.to_array()].concat();
            let rest = [p.age, p.along, f32::from(u8::from(p.starts))];
            for byte in values
                .iter()
                .chain(&rest)
                .flat_map(|v| v.to_bits().to_le_bytes())
            {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
            }
            if let Some(b) = before.filter(|_| !p.starts) {
                length += b.distance(p.position);
            }
            before = Some(p.position);
        }
        RibbonSummary {
            points: self.all().count(),
            length,
            digest: format!("{hash:016x}"),
        }
    }
}

impl Serialize for RibbonTrail {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.summary().serialize(serializer)
    }
}

/// A summary can't be read back into its points: it starts again.
impl From<RibbonSummary> for RibbonTrail {
    fn from(_: RibbonSummary) -> Self {
        Self::default()
    }
}
