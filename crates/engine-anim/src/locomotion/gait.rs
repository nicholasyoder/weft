//! Data-driven N-legged gait definitions and built-in presets for 2, 4, 6, 8,
//! and arbitrary $N \ge 1$ legs.

use serde::{Deserialize, Serialize};

/// One gait mode in a rig's speed-indexed schedule (e.g. slow walk, diagonal
/// trot, rotary gallop, alternating tripod, wave crawl).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GaitDef {
    pub name: String,
    /// Effective ground speed band `[min, max]` (m/s) where this gait is active.
    pub speed_range: [f32; 2],
    /// Fraction of each gait cycle spent on the ground, in `(0.15, 0.95)`.
    /// Values `< 0.5` naturally produce aerial/flight phases (run, gallop).
    pub duty_factor: f32,
    /// Gait cycle frequency `[min, max]` (Hz) across `speed_range`.
    pub cycle_freq: [f32; 2],
    /// Normalized phase offsets in `[0, 1)`, one per leg (order matches
    /// `LeggedLocomotion.legs`). If shorter than `N`, remaining legs are
    /// auto-spaced evenly.
    pub phase_offsets: Vec<f32>,
    /// Peak swing clearance above the step baseline/obstacle midpoint (metres).
    #[serde(default = "default_step_height")]
    pub step_height: f32,
    /// Velocity lead multiplier for Raibert footstep placement (default `0.9`).
    #[serde(default = "default_lead_gain")]
    pub lead_gain: f32,
    /// Minimum healthy legs required on the ground before granting a scheduled
    /// liftoff (relaxed automatically when legs are disabled or in emergency).
    #[serde(default)]
    pub min_grounded: usize,
    /// Vertical chassis bob amplitude per step cycle (metres).
    #[serde(default = "default_body_bob")]
    pub body_bob: f32,
    /// Rhythmic forward/back chassis pitch oscillation (radians).
    #[serde(default)]
    pub body_pitch_amp: f32,
    /// Rhythmic side-to-side chassis roll oscillation (radians).
    #[serde(default)]
    pub body_roll_amp: f32,
}

fn default_step_height() -> f32 {
    0.16
}
fn default_lead_gain() -> f32 {
    0.9
}
fn default_body_bob() -> f32 {
    0.025
}

impl GaitDef {
    pub fn validate(&self) -> Result<(), String> {
        if self.name.is_empty() {
            return Err("gait name is empty".to_string());
        }
        let [s0, s1] = self.speed_range;
        if !(s0.is_finite() && s1.is_finite() && s0 >= 0.0 && s1 >= s0) {
            return Err(format!(
                "gait '{}' speed_range must satisfy 0 <= min <= max (got [{s0}, {s1}])",
                self.name
            ));
        }
        if !(self.duty_factor.is_finite() && self.duty_factor > 0.1 && self.duty_factor < 0.98) {
            return Err(format!(
                "gait '{}' duty_factor must be in (0.1, 0.98) (got {})",
                self.name, self.duty_factor
            ));
        }
        let [f0, f1] = self.cycle_freq;
        if !(f0.is_finite() && f1.is_finite() && f0 > 0.0 && f1 >= f0) {
            return Err(format!(
                "gait '{}' cycle_freq must satisfy 0 < min <= max (got [{f0}, {f1}])",
                self.name
            ));
        }
        if !(self.step_height.is_finite() && self.step_height >= 0.0) {
            return Err(format!(
                "gait '{}' step_height must be finite and non-negative",
                self.name
            ));
        }
        if !(self.lead_gain.is_finite() && self.lead_gain >= 0.0) {
            return Err(format!(
                "gait '{}' lead_gain must be finite and non-negative",
                self.name
            ));
        }
        for &p in &self.phase_offsets {
            if !p.is_finite() {
                return Err(format!(
                    "gait '{}' phase_offsets must be finite (got {p})",
                    self.name
                ));
            }
        }
        Ok(())
    }

    /// Returns the normalized `[0, 1)` phase offset for leg `index` of `n_legs`.
    pub fn phase_for(&self, index: usize, n_legs: usize) -> f32 {
        if let Some(&p) = self.phase_offsets.get(index) {
            p.rem_euclid(1.0)
        } else {
            (index as f32 / n_legs.max(1) as f32).rem_euclid(1.0)
        }
    }
}

/// Built-in gait schedule presets for common leg morphologies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GaitPreset {
    /// Automatically chooses based on leg count (2→Biped, 4→QuadrupedSpot,
    /// 6→Hexapod, 8→Arachnid, other→even alternating wave).
    Auto,
    /// 2-leg biped/mech: alternating walk → brisk run.
    Biped,
    /// 4-leg Spot-style tactical quadruped (legs ordered `[fl, fr, bl, br]`):
    /// lateral-sequence slow walk → diagonal trot → fast bound/gallop.
    QuadrupedSpot,
    /// 4-leg heavy armored quadruped (`[fl, fr, bl, br]`):
    /// deliberate high-stability walk → heavy trot.
    QuadrupedHeavy,
    /// 6-leg hexapod (`[fl, fr, ml, mr, bl, br]`):
    /// 6-beat wave crawl → fast alternating tripod.
    Hexapod,
    /// 8-leg arachnid (`[l0, r0, l1, r1, l2, r2, l3, r3]`):
    /// slow wave → fast alternating tetrapod.
    Arachnid,
}

/// Either a built-in [`GaitPreset`] or an explicit list of custom [`GaitDef`]s.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum GaitSchedule {
    Preset(GaitPreset),
    Custom {
        gaits: Vec<GaitDef>,
        #[serde(default = "default_hysteresis")]
        transition_hysteresis: f32,
        #[serde(default = "default_blend_time")]
        blend_time: f32,
    },
}

fn default_hysteresis() -> f32 {
    0.25
}
fn default_blend_time() -> f32 {
    0.28
}

impl Default for GaitSchedule {
    fn default() -> Self {
        GaitSchedule::Preset(GaitPreset::Auto)
    }
}

impl GaitSchedule {
    pub fn validate(&self) -> Result<(), String> {
        if let GaitSchedule::Custom {
            gaits,
            transition_hysteresis,
            blend_time,
        } = self
        {
            if gaits.is_empty() {
                return Err("custom gait schedule must define at least one gait".to_string());
            }
            if !(transition_hysteresis.is_finite() && *transition_hysteresis >= 0.0) {
                return Err("transition_hysteresis must be finite and non-negative".to_string());
            }
            if !(blend_time.is_finite() && *blend_time >= 0.0) {
                return Err("blend_time must be finite and non-negative".to_string());
            }
            for g in gaits {
                g.validate()?;
            }
        }
        Ok(())
    }

    /// Expands this schedule into concrete gaits, hysteresis, and blend time
    /// for a rig with `n_legs` legs.
    pub fn resolve(&self, n_legs: usize) -> (Vec<GaitDef>, f32, f32) {
        match self {
            GaitSchedule::Custom {
                gaits,
                transition_hysteresis,
                blend_time,
            } => (gaits.clone(), *transition_hysteresis, *blend_time),
            GaitSchedule::Preset(preset) => {
                let effective = match preset {
                    GaitPreset::Auto => match n_legs {
                        2 => GaitPreset::Biped,
                        4 => GaitPreset::QuadrupedSpot,
                        6 => GaitPreset::Hexapod,
                        8 => GaitPreset::Arachnid,
                        _ => GaitPreset::Auto,
                    },
                    other => *other,
                };
                let gaits = match effective {
                    GaitPreset::Biped => vec![
                        GaitDef {
                            name: "walk".into(),
                            speed_range: [0.0, 2.6],
                            duty_factor: 0.62,
                            cycle_freq: [0.95, 1.55],
                            phase_offsets: vec![0.0, 0.5],
                            step_height: 0.16,
                            lead_gain: 0.9,
                            min_grounded: 1,
                            body_bob: 0.03,
                            body_pitch_amp: 0.02,
                            body_roll_amp: 0.035,
                        },
                        GaitDef {
                            name: "run".into(),
                            speed_range: [2.6, 7.0],
                            duty_factor: 0.42,
                            cycle_freq: [1.55, 2.4],
                            phase_offsets: vec![0.0, 0.5],
                            step_height: 0.24,
                            lead_gain: 1.0,
                            min_grounded: 0,
                            body_bob: 0.05,
                            body_pitch_amp: 0.04,
                            body_roll_amp: 0.04,
                        },
                    ],
                    GaitPreset::QuadrupedSpot => vec![
                        GaitDef {
                            name: "walk".into(),
                            speed_range: [0.0, 2.0],
                            duty_factor: 0.74,
                            cycle_freq: [1.05, 1.65],
                            // Lateral sequence: FL -> BR -> FR -> BL
                            phase_offsets: vec![0.0, 0.5, 0.75, 0.25],
                            step_height: 0.14,
                            lead_gain: 0.78,
                            min_grounded: 3,
                            body_bob: 0.018,
                            body_pitch_amp: 0.015,
                            body_roll_amp: 0.02,
                        },
                        GaitDef {
                            name: "trot".into(),
                            speed_range: [2.0, 4.6],
                            duty_factor: 0.54,
                            cycle_freq: [1.75, 2.55],
                            // Diagonal pairs: (FL + BR), (FR + BL)
                            phase_offsets: vec![0.0, 0.5, 0.5, 0.0],
                            step_height: 0.18,
                            lead_gain: 0.82,
                            min_grounded: 2,
                            body_bob: 0.032,
                            body_pitch_amp: 0.025,
                            body_roll_amp: 0.015,
                        },
                        GaitDef {
                            name: "gallop".into(),
                            speed_range: [4.6, 9.0],
                            duty_factor: 0.38,
                            cycle_freq: [2.4, 3.3],
                            // Rotary gallop / bound: FL, FR, BR, BL
                            phase_offsets: vec![0.0, 0.14, 0.64, 0.50],
                            step_height: 0.22,
                            lead_gain: 0.85,
                            min_grounded: 0,
                            body_bob: 0.055,
                            body_pitch_amp: 0.09,
                            body_roll_amp: 0.02,
                        },
                    ],
                    GaitPreset::QuadrupedHeavy => vec![
                        GaitDef {
                            name: "walk".into(),
                            speed_range: [0.0, 2.2],
                            duty_factor: 0.78,
                            cycle_freq: [0.85, 1.35],
                            phase_offsets: vec![0.0, 0.5, 0.75, 0.25],
                            step_height: 0.13,
                            lead_gain: 0.85,
                            min_grounded: 3,
                            body_bob: 0.022,
                            body_pitch_amp: 0.018,
                            body_roll_amp: 0.025,
                        },
                        GaitDef {
                            name: "charge".into(),
                            speed_range: [2.2, 5.5],
                            duty_factor: 0.56,
                            cycle_freq: [1.35, 2.1],
                            phase_offsets: vec![0.0, 0.5, 0.5, 0.0],
                            step_height: 0.17,
                            lead_gain: 0.95,
                            min_grounded: 2,
                            body_bob: 0.038,
                            body_pitch_amp: 0.035,
                            body_roll_amp: 0.022,
                        },
                    ],
                    GaitPreset::Hexapod => vec![
                        GaitDef {
                            name: "wave".into(),
                            speed_range: [0.0, 1.4],
                            duty_factor: 0.82,
                            cycle_freq: [1.0, 1.5],
                            // 6-beat wave across [fl, fr, ml, mr, bl, br]
                            phase_offsets: vec![0.0, 0.5, 0.33, 0.83, 0.67, 0.17],
                            step_height: 0.13,
                            lead_gain: 0.85,
                            min_grounded: 5,
                            body_bob: 0.012,
                            body_pitch_amp: 0.01,
                            body_roll_amp: 0.015,
                        },
                        GaitDef {
                            name: "tripod".into(),
                            speed_range: [1.4, 5.5],
                            duty_factor: 0.54,
                            cycle_freq: [1.6, 2.8],
                            // Alternating tripods: (FL + MR + BL) vs (FR + ML + BR)
                            phase_offsets: vec![0.0, 0.5, 0.5, 0.0, 0.0, 0.5],
                            step_height: 0.17,
                            lead_gain: 0.95,
                            min_grounded: 3,
                            body_bob: 0.022,
                            body_pitch_amp: 0.015,
                            body_roll_amp: 0.018,
                        },
                    ],
                    GaitPreset::Arachnid => vec![
                        GaitDef {
                            name: "wave".into(),
                            speed_range: [0.0, 1.2],
                            duty_factor: 0.84,
                            cycle_freq: [1.0, 1.5],
                            phase_offsets: vec![0.0, 0.5, 0.25, 0.75, 0.5, 0.0, 0.75, 0.25],
                            step_height: 0.12,
                            lead_gain: 0.85,
                            min_grounded: 6,
                            body_bob: 0.01,
                            body_pitch_amp: 0.01,
                            body_roll_amp: 0.012,
                        },
                        GaitDef {
                            name: "tetrapod".into(),
                            speed_range: [1.2, 5.0],
                            duty_factor: 0.55,
                            cycle_freq: [1.6, 2.7],
                            // Alternating 4-leg tetrapods
                            phase_offsets: vec![0.0, 0.5, 0.5, 0.0, 0.0, 0.5, 0.5, 0.0],
                            step_height: 0.16,
                            lead_gain: 0.95,
                            min_grounded: 4,
                            body_bob: 0.018,
                            body_pitch_amp: 0.012,
                            body_roll_amp: 0.015,
                        },
                    ],
                    GaitPreset::Auto => {
                        // General N-leg fallback (works for N = 1, 3, 5, 7, 10, ...):
                        // alternating parity groups for fast, even wave for slow.
                        let n = n_legs.max(1);
                        let slow_phases: Vec<f32> = (0..n).map(|i| i as f32 / n as f32).collect();
                        let fast_phases: Vec<f32> =
                            (0..n).map(|i| if i % 2 == 0 { 0.0 } else { 0.5 }).collect();
                        vec![
                            GaitDef {
                                name: "wave".into(),
                                speed_range: [0.0, 1.8],
                                duty_factor: (1.0 - 1.0 / n.max(2) as f32).clamp(0.55, 0.88),
                                cycle_freq: [1.0, 1.7],
                                phase_offsets: slow_phases,
                                step_height: 0.14,
                                lead_gain: 0.9,
                                min_grounded: n.saturating_sub(1),
                                body_bob: 0.018,
                                body_pitch_amp: 0.012,
                                body_roll_amp: 0.015,
                            },
                            GaitDef {
                                name: "alternating".into(),
                                speed_range: [1.8, 6.0],
                                duty_factor: 0.54,
                                cycle_freq: [1.7, 2.6],
                                phase_offsets: fast_phases,
                                step_height: 0.18,
                                lead_gain: 0.95,
                                min_grounded: n / 2,
                                body_bob: 0.025,
                                body_pitch_amp: 0.02,
                                body_roll_amp: 0.018,
                            },
                        ]
                    }
                };
                (gaits, default_hysteresis(), default_blend_time())
            }
        }
    }
}

/// Shortest signed circular difference from `from` to `to` in `[-0.5, 0.5]`.
pub(crate) fn circular_phase_delta(from: f32, to: f32) -> f32 {
    (to - from + 0.5).rem_euclid(1.0) - 0.5
}

/// Selects the target gait index for `speed` with hysteresis around `current`.
pub(crate) fn select_gait(
    gaits: &[GaitDef],
    current: usize,
    speed: f32,
    hysteresis: f32,
    override_name: Option<&str>,
) -> usize {
    if let Some(name) = override_name {
        if let Some(idx) = gaits.iter().position(|g| g.name == name) {
            return idx;
        }
    }
    if gaits.len() <= 1 {
        return 0;
    }
    let cur = current.min(gaits.len() - 1);
    let [lo, hi] = gaits[cur].speed_range;
    // Stay in current gait if within [lo - hysteresis, hi + hysteresis].
    if speed >= (lo - hysteresis).max(0.0) && speed <= hi + hysteresis {
        return cur;
    }
    // Otherwise choose the gait whose band contains `speed` (or nearest endpoint).
    for (i, g) in gaits.iter().enumerate() {
        if speed >= g.speed_range[0] && speed <= g.speed_range[1] {
            return i;
        }
    }
    if speed < gaits[0].speed_range[0] {
        0
    } else {
        gaits.len() - 1
    }
}
