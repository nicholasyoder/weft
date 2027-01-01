//! Water and other liquids moved on the GPU. A [`LiveWater`] beside a
//! `FluidVolume` has its water, and what runs into it, move by the
//! shallow-water equations (ADR-0116); a [`LiquidBox`] is a small box of any
//! fluid in three dimensions (ADR-0117). Only drawn: bodies float on the
//! volume and the `Stream`s.

use serde::{Deserialize, Serialize};

/// The most springs one has.
pub const MAX_SPRINGS: usize = 4;
/// The most blocks a [`LiquidBox`] has.
pub const MAX_BLOCKS: usize = 64;

/// Where water comes up.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spring {
    /// `[x, z]`, world metres.
    pub at: [f32; 2],
    pub radius: f32,
    /// m³/s.
    pub flow: f32,
}

/// How a stream's water goes over its last fall.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Falls {
    /// As the `Stream`'s own sheet.
    Sheet,
    /// As parcels that fall and land on the lake.
    Parcels,
    /// The same, into a box of liquid in three dimensions at its foot,
    /// which the lake runs on from.
    #[default]
    Volume,
}

/// Water simulated on grids nested round the camera, each twice as coarse
/// and as wide as the one in it, over the scene's terrain and the meshes
/// of the entities named in `solids`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "LiveWaterFields")]
pub struct LiveWater {
    pub springs: Vec<Spring>,
    /// What the names of the entities that stand in it start with.
    pub solids: Vec<String>,
    /// Manning's n of the bed.
    pub roughness: f32,
    /// How hard the turbulence too small for the grid stirs it, 0 to 2.
    pub stirring: f32,
    /// Metres a cell of the finest grid: 0.0625, 0.125, 0.25 or 0.5.
    pub cell: f32,
    /// How many grids, 1 to 4.
    pub levels: u32,
    pub falls: Falls,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, default)]
struct LiveWaterFields {
    springs: Vec<Spring>,
    solids: Vec<String>,
    roughness: f32,
    stirring: f32,
    cell: f32,
    levels: u32,
    falls: Falls,
}

impl Default for LiveWaterFields {
    fn default() -> Self {
        Self {
            springs: Vec::new(),
            solids: Vec::new(),
            roughness: 0.06,
            stirring: 1.0,
            cell: 0.0625,
            levels: 4,
            falls: Falls::default(),
        }
    }
}

impl TryFrom<LiveWaterFields> for LiveWater {
    type Error = String;

    fn try_from(f: LiveWaterFields) -> Result<Self, String> {
        let live = Self {
            springs: f.springs,
            solids: f.solids,
            roughness: f.roughness,
            stirring: f.stirring,
            cell: f.cell,
            levels: f.levels,
            falls: f.falls,
        };
        live.validate()?;
        Ok(live)
    }
}

impl LiveWater {
    /// Which of the four cell sizes the finest grid has.
    pub fn finest(&self) -> Option<u32> {
        (0..4).find(|&k| self.cell == 0.0625 * (1 << k) as f32)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.springs.len() > MAX_SPRINGS {
            return Err(format!("at most {MAX_SPRINGS} springs"));
        }
        for s in &self.springs {
            let fine = s.at.iter().all(|v| v.is_finite())
                && (0.1..=20.0).contains(&s.radius)
                && (0.0..=50.0).contains(&s.flow);
            if !fine {
                return Err(format!(
                    "a spring needs a finite `at`, a `radius` of 0.1-20 and a `flow` of 0-50 (got {s:?})"
                ));
            }
        }
        if self.solids.iter().any(String::is_empty) {
            return Err("`solids` can't have an empty name, which starts every one".to_string());
        }
        if !(0.005..=0.3).contains(&self.roughness) {
            return Err("`roughness` must be 0.005 to 0.3".to_string());
        }
        if !(0.0..=2.0).contains(&self.stirring) {
            return Err("`stirring` must be 0 to 2".to_string());
        }
        let Some(finest) = self.finest() else {
            return Err("`cell` must be 0.0625, 0.125, 0.25 or 0.5".to_string());
        };
        if self.levels == 0 || finest + self.levels > 4 {
            return Err("`levels` must be at least 1, its coarsest cells 0.5 m".to_string());
        }
        Ok(())
    }
}

/// Something solid in a [`LiquidBox`]: a box from `low` to `high`, metres
/// from the `LiquidBox`'s own low corner.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Block {
    pub low: [f32; 3],
    pub high: [f32; 3],
}

/// Where a [`LiquidBox`]'s fluid comes in.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pour {
    /// Metres from its low corner.
    pub at: [f32; 3],
    pub radius: f32,
    /// m/s.
    pub velocity: [f32; 3],
    /// Seconds into the sim it stops at.
    pub until: f32,
}

/// A small box of any fluid, moved on the GPU in three dimensions and
/// only drawn. Its `Transform` is its low corner.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "LiquidBoxFields")]
pub struct LiquidBox {
    pub fluid: String,
    /// Metres along x, y and z.
    pub size: [f32; 3],
    /// Metres a cell.
    pub cell: f32,
    pub pour: Pour,
    pub blocks: Vec<Block>,
    /// How far it's strained before it flows, 0 for what always does.
    pub stiff: f32,
    /// The most particles it holds.
    pub particles: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LiquidBoxFields {
    fluid: String,
    size: [f32; 3],
    cell: f32,
    pour: Pour,
    #[serde(default)]
    blocks: Vec<Block>,
    #[serde(default)]
    stiff: f32,
    #[serde(default = "most_particles")]
    particles: u32,
}

fn most_particles() -> u32 {
    65_536
}

impl TryFrom<LiquidBoxFields> for LiquidBox {
    type Error = String;

    fn try_from(f: LiquidBoxFields) -> Result<Self, String> {
        let it = Self {
            fluid: f.fluid,
            size: f.size,
            cell: f.cell,
            pour: f.pour,
            blocks: f.blocks,
            stiff: f.stiff,
            particles: f.particles,
        };
        it.validate()?;
        Ok(it)
    }
}

impl LiquidBox {
    pub fn validate(&self) -> Result<(), String> {
        if !(0.001..=1.0).contains(&self.cell) {
            return Err("`cell` must be 0.001 to 1".to_string());
        }
        let cells = self.size.map(|s| s / self.cell);
        if !cells.iter().all(|c| (4.0..=120.0).contains(c)) {
            return Err("`size` must be 4 to 120 of its `cell` along each axis".to_string());
        }
        if !(0.0..=0.4).contains(&self.stiff) {
            return Err("`stiff` must be 0 to 0.4".to_string());
        }
        if !(1..=262_144).contains(&self.particles) {
            return Err("`particles` must be 1 to 262,144".to_string());
        }
        if self.blocks.len() > MAX_BLOCKS {
            return Err(format!("at most {MAX_BLOCKS} `blocks`"));
        }
        for b in &self.blocks {
            let finite = b.low.iter().chain(&b.high).all(|v| v.is_finite());
            if !(finite && b.low.iter().zip(&b.high).all(|(low, high)| low < high)) {
                return Err(format!(
                    "a block's `low` must be finite and under its `high` along each axis (got {b:?})"
                ));
            }
        }
        let p = &self.pour;
        if !p
            .at
            .iter()
            .zip(&self.size)
            .all(|(at, s)| (0.0..=*s).contains(at))
        {
            return Err("`pour.at` must be in the box".to_string());
        }
        let longest = self.size.into_iter().fold(0.0, f32::max);
        if !(p.radius > 0.0 && p.radius <= longest) {
            return Err("`pour.radius` must be over 0 and no more than the box".to_string());
        }
        let speed = p.velocity.iter().map(|v| v * v).sum::<f32>().sqrt();
        if !(speed > 0.0 && speed <= 20.0) {
            return Err("`pour.velocity` must be over 0 and at most 20 m/s".to_string());
        }
        if !(p.until.is_finite() && p.until >= 0.0) {
            return Err("`pour.until` must be finite and not negative".to_string());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a_box(more: &str) -> Result<LiquidBox, serde_json::Error> {
        serde_json::from_str(&format!(
            r#"{{"fluid": "blood", "size": [0.4, 0.3, 0.3], "cell": 0.01,
            "pour": {{"at": [0.1, 0.2, 0.1], "radius": 0.02, "velocity": [0, -1, 0], "until": 1}}{more}}}"#
        ))
    }

    #[test]
    fn a_box_of_liquid_is_checked_as_it_loads() {
        let it = a_box("").unwrap();
        assert_eq!((it.stiff, it.particles), (0.0, 65_536));
        for bad in [r#""stiff": 0.9"#, r#""particles": 0"#, r#""thick": 1"#] {
            assert!(a_box(&format!(", {bad}")).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_box_says_which_of_its_numbers_is_wrong() {
        let good = a_box("").unwrap();
        let wrong = |change: &dyn Fn(&mut LiquidBox)| {
            let mut it = good.clone();
            change(&mut it);
            it.validate().unwrap_err()
        };
        let block = |low, high| vec![Block { low, high }];
        for (said, name) in [
            (wrong(&|b| b.cell = 0.0), "`cell`"),
            (wrong(&|b| b.cell = f32::NAN), "`cell`"),
            (wrong(&|b| b.size[1] = 9.0), "`size`"),
            (wrong(&|b| b.stiff = -0.1), "`stiff`"),
            (wrong(&|b| b.pour.at[0] = 0.5), "`pour.at`"),
            (wrong(&|b| b.pour.at[2] = f32::NAN), "`pour.at`"),
            (wrong(&|b| b.pour.radius = 0.0), "`pour.radius`"),
            (wrong(&|b| b.pour.velocity = [0.0; 3]), "`pour.velocity`"),
            (
                wrong(&|b| b.pour.velocity[0] = f32::INFINITY),
                "`pour.velocity`",
            ),
            (wrong(&|b| b.pour.until = -1.0), "`pour.until`"),
            (
                wrong(&|b| b.blocks = block([0.0; 3], [0.1, 0.0, 0.1])),
                "a block",
            ),
            (
                wrong(&|b| b.blocks = block([f32::NAN; 3], [0.1; 3])),
                "a block",
            ),
            (
                wrong(&|b| {
                    b.blocks = vec![
                        Block {
                            low: [0.0; 3],
                            high: [0.1; 3]
                        };
                        65
                    ]
                }),
                "`blocks`",
            ),
        ] {
            assert!(said.contains(name), "{name}: {said}");
        }
    }

    #[test]
    fn live_water_is_checked_as_it_loads() {
        let load = |text: &str| serde_json::from_str::<LiveWater>(text);
        let it = load(r#"{"springs": [{"at": [1, 2], "radius": 1, "flow": 0.5}]}"#).unwrap();
        assert_eq!((it.cell, it.levels, it.finest()), (0.0625, 4, Some(0)));
        for (bad, name) in [
            (r#"{"cell": 0.1}"#, "`cell`"),
            (r#"{"cell": 0.25, "levels": 3}"#, "`levels`"),
            (r#"{"levels": 0}"#, "`levels`"),
            (r#"{"roughness": 0}"#, "`roughness`"),
            (r#"{"stirring": 3}"#, "`stirring`"),
            (r#"{"solids": [""]}"#, "`solids`"),
            (
                r#"{"springs": [{"at": [1, 2], "radius": 0, "flow": 1}]}"#,
                "`radius`",
            ),
            (
                r#"{"springs": [{"at": [1, 2], "radius": 1, "flow": -1}]}"#,
                "`flow`",
            ),
            (r#"{"waves": 1}"#, "unknown field"),
        ] {
            let said = load(bad).unwrap_err().to_string();
            assert!(said.contains(name), "{bad}: {said}");
        }
        let five = vec![it.springs[0]; 5];
        assert!(LiveWater {
            springs: five,
            ..it
        }
        .validate()
        .is_err());
    }

    #[test]
    fn what_falls_is_a_volume_unless_it_says() {
        let falls = |text| serde_json::from_str::<LiveWater>(text).map(|w| w.falls);
        assert_eq!(falls("{}").unwrap(), Falls::Volume);
        assert_eq!(falls(r#"{"falls": "parcels"}"#).unwrap(), Falls::Parcels);
        assert_eq!(falls(r#"{"falls": "sheet"}"#).unwrap(), Falls::Sheet);
        assert!(falls(r#"{"falls": "ice"}"#).is_err());
    }
}
