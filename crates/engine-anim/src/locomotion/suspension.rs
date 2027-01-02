//! Spring-damper chassis suspension solver: terrain-aligned height, pitch, and
//! roll, acceleration pitch, turn banking, landing compression, hit recoil,
//! asymmetric limp sag, and bit-identical idle settling.

use glam::{Vec2, Vec3};
use serde::{Deserialize, Serialize};

/// Suspension spring-damper & secondary motion tuning.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SuspensionConfig {
    /// Vertical ride spring stiffness (1/s²).
    pub height_stiffness: f32,
    /// Vertical damping ratio (1.0 = critically damped).
    pub height_damping: f32,
    /// Pitch/roll spring stiffness (1/s²).
    pub tilt_stiffness: f32,
    /// Pitch/roll damping ratio.
    pub tilt_damping: f32,
    /// Lateral hit-recoil spring stiffness (1/s²).
    pub sway_stiffness: f32,
    /// Lateral hit-recoil damping ratio.
    pub sway_damping: f32,
    /// How strongly the chassis aligns to the active foot support plane `[0, 1]`.
    pub terrain_align: f32,
    /// Maximum body pitch/roll tilt (radians).
    pub max_tilt: f32,
    /// Maximum vertical drop below rest height (metres, positive).
    pub max_drop: f32,
    /// Maximum vertical lift above rest height (metres, positive).
    pub max_lift: f32,
    /// Forward/back pitch lean per m/s² of horizontal acceleration (rad / (m/s²)).
    pub accel_pitch_gain: f32,
    /// Turn-banking roll per `(m/s * rad/s)` centripetal acceleration.
    pub turn_bank_gain: f32,
    /// Downward vertical spring impulse per m/s of landing fall speed.
    pub landing_compression: f32,
    /// Angular recoil impulse multiplier for hit torques (rad/s per N·m/kg).
    pub hit_torque_gain: f32,
    /// Maximum linear sway displacement from hit recoil (metres).
    pub max_sway: f32,
    /// Extra chassis pitch/roll sag toward a disabled leg's corner (radians).
    pub limp_sag_angle: f32,
    /// Extra chassis drop per fraction of disabled legs (metres).
    pub limp_sag_drop: f32,
}

impl Default for SuspensionConfig {
    fn default() -> Self {
        Self {
            height_stiffness: 140.0,
            height_damping: 0.85,
            tilt_stiffness: 95.0,
            tilt_damping: 0.85,
            sway_stiffness: 120.0,
            sway_damping: 0.8,
            terrain_align: 0.72,
            max_tilt: 0.42,
            max_drop: 0.45,
            max_lift: 0.30,
            accel_pitch_gain: 0.022,
            turn_bank_gain: 0.028,
            landing_compression: 0.35,
            hit_torque_gain: 1.6,
            max_sway: 0.22,
            limp_sag_angle: 0.16,
            limp_sag_drop: 0.14,
        }
    }
}

impl SuspensionConfig {
    pub fn validate(&self) -> Result<(), String> {
        for (name, v) in [
            ("height_stiffness", self.height_stiffness),
            ("height_damping", self.height_damping),
            ("tilt_stiffness", self.tilt_stiffness),
            ("tilt_damping", self.tilt_damping),
            ("sway_stiffness", self.sway_stiffness),
            ("sway_damping", self.sway_damping),
            ("max_tilt", self.max_tilt),
            ("max_drop", self.max_drop),
            ("max_lift", self.max_lift),
            ("accel_pitch_gain", self.accel_pitch_gain),
            ("turn_bank_gain", self.turn_bank_gain),
            ("landing_compression", self.landing_compression),
            ("hit_torque_gain", self.hit_torque_gain),
            ("max_sway", self.max_sway),
            ("limp_sag_angle", self.limp_sag_angle),
            ("limp_sag_drop", self.limp_sag_drop),
        ] {
            if !(v.is_finite() && v >= 0.0) {
                return Err(format!(
                    "SuspensionConfig {name} must be finite and non-negative (got {v})"
                ));
            }
        }
        if !(self.terrain_align.is_finite() && (0.0..=1.0).contains(&self.terrain_align)) {
            return Err(format!(
                "SuspensionConfig terrain_align must be in [0, 1] (got {})",
                self.terrain_align
            ));
        }
        Ok(())
    }
}

/// Deterministic per-tick spring-damper suspension state (serialized in dumps).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SuspensionRuntime {
    pub height: f32,
    pub height_vel: f32,
    /// Pitch angle about chassis right axis (radians).
    pub pitch: f32,
    pub pitch_vel: f32,
    /// Roll angle about chassis forward axis (radians).
    pub roll: f32,
    pub roll_vel: f32,
    /// Horizontal recoil sway in model XZ (metres).
    pub sway: Vec2,
    pub sway_vel: Vec2,
}

impl SuspensionRuntime {
    /// Integrates one fixed step of the damped harmonic oscillator (semi-implicit
    /// Euler, clamped against numerical blow-up) and snaps tiny residuals to
    /// exact target for bit-identical idle poses.
    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        cfg: &SuspensionConfig,
        target_height: f32,
        target_pitch: f32,
        target_roll: f32,
        settled: bool,
        dt: f32,
    ) {
        let dt = dt.clamp(0.0, 0.05);
        if dt <= 0.0 {
            return;
        }
        step_spring(
            &mut self.height,
            &mut self.height_vel,
            target_height,
            cfg.height_stiffness,
            cfg.height_damping,
            dt,
        );
        self.height = self.height.clamp(-cfg.max_drop, cfg.max_lift);

        step_spring(
            &mut self.pitch,
            &mut self.pitch_vel,
            target_pitch.clamp(-cfg.max_tilt, cfg.max_tilt),
            cfg.tilt_stiffness,
            cfg.tilt_damping,
            dt,
        );
        self.pitch = self.pitch.clamp(-cfg.max_tilt, cfg.max_tilt);

        step_spring(
            &mut self.roll,
            &mut self.roll_vel,
            target_roll.clamp(-cfg.max_tilt, cfg.max_tilt),
            cfg.tilt_stiffness,
            cfg.tilt_damping,
            dt,
        );
        self.roll = self.roll.clamp(-cfg.max_tilt, cfg.max_tilt);

        step_spring(
            &mut self.sway.x,
            &mut self.sway_vel.x,
            0.0,
            cfg.sway_stiffness,
            cfg.sway_damping,
            dt,
        );
        step_spring(
            &mut self.sway.y,
            &mut self.sway_vel.y,
            0.0,
            cfg.sway_stiffness,
            cfg.sway_damping,
            dt,
        );
        let sway_len = self.sway.length();
        if sway_len > cfg.max_sway && cfg.max_sway > 0.0 {
            self.sway *= cfg.max_sway / sway_len;
        }

        if settled {
            snap_if_close(&mut self.height, &mut self.height_vel, target_height);
            snap_if_close(
                &mut self.pitch,
                &mut self.pitch_vel,
                target_pitch.clamp(-cfg.max_tilt, cfg.max_tilt),
            );
            snap_if_close(
                &mut self.roll,
                &mut self.roll_vel,
                target_roll.clamp(-cfg.max_tilt, cfg.max_tilt),
            );
            snap_if_close(&mut self.sway.x, &mut self.sway_vel.x, 0.0);
            snap_if_close(&mut self.sway.y, &mut self.sway_vel.y, 0.0);
        }
    }
}

fn step_spring(x: &mut f32, v: &mut f32, target: f32, stiffness: f32, damping_ratio: f32, dt: f32) {
    if stiffness <= 0.0 {
        *x = target;
        *v = 0.0;
        return;
    }
    let omega = stiffness.sqrt();
    let c = 2.0 * damping_ratio * omega;
    // Exact sub-stepping if dt * omega > 0.5 for unconditional stability.
    let substeps = ((dt * omega * 2.5).ceil() as u32).clamp(1, 8);
    let h = dt / substeps as f32;
    for _ in 0..substeps {
        let acc = -stiffness * (*x - target) - c * *v;
        *v += acc * h;
        *x += *v * h;
    }
}

fn snap_if_close(x: &mut f32, v: &mut f32, target: f32) {
    if (*x - target).abs() < 5e-4 && v.abs() < 5e-3 {
        *x = target;
        *v = 0.0;
    }
}

/// Fits a support plane `y(r, f) = a * r + b * f + c` in chassis `(right,
/// forward)` coordinates over grounded foot positions and returns `(pitch,
/// roll)` radians:
/// - `pitch` about `right` tilts `forward` upward when `b > 0` (uphill)
/// - `roll` about `forward` tilts `right` upward when `a > 0` (right side higher)
///
/// Works cleanly for $N \ge 3$ (least-squares normal equations) and $N = 2$
/// (projects along the segment between the two feet).
pub(crate) fn fit_support_plane_tilt(points_rfy: &[(f32, f32, f32)]) -> (f32, f32) {
    let n = points_rfy.len();
    if n < 2 {
        return (0.0, 0.0);
    }
    if n == 2 {
        let (r0, f0, y0) = points_rfy[0];
        let (r1, f1, y1) = points_rfy[1];
        let dr = r1 - r0;
        let df = f1 - f0;
        let dy = y1 - y0;
        let d2 = dr * dr + df * df;
        if d2 <= 1e-5 {
            return (0.0, 0.0);
        }
        // Minimum-norm slope matching the height difference between the 2 feet.
        let slope_r = dy * dr / d2;
        let slope_f = dy * df / d2;
        return (slope_f.atan(), (-slope_r).atan());
    }

    // Center points around their centroid so the 3x3 normal equations decouple
    // into a simple 2x2 system for (slope_r, slope_f).
    let inv_n = 1.0 / n as f32;
    let (mut mr, mut mf, mut my) = (0.0, 0.0, 0.0);
    for &(r, f, y) in points_rfy {
        mr += r;
        mf += f;
        my += y;
    }
    mr *= inv_n;
    mf *= inv_n;
    my *= inv_n;

    let (mut srr, mut srf, mut sff, mut sry, mut sfy) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for &(r, f, y) in points_rfy {
        let dr = r - mr;
        let df = f - mf;
        let dy = y - my;
        srr += dr * dr;
        srf += dr * df;
        sff += df * df;
        sry += dr * dy;
        sfy += df * dy;
    }

    // Tikhonov regularization handles nearly collinear feet (e.g. narrow stance
    // or disabled legs on one side) gracefully without NaNs.
    let reg = 1e-3;
    let a = srr + reg;
    let b = srf;
    let d = sff + reg;
    let det = a * d - b * b;
    if det.abs() <= 1e-9 {
        return (0.0, 0.0);
    }
    let slope_r = (d * sry - b * sfy) / det;
    let slope_f = (a * sfy - b * sry) / det;

    // Sign check in right-handed (right, up, -forward) / (right, forward, up):
    // Remember right x up = -forward when forward = -Z, OR right x up = -forward when forward = +Z (right = -X):
    // Wait: let's check both!
    // If forward = -Z, right = +X, up = +Y:
    //   Rotating forward (-Z) by +theta around right (+X):
    //     +X x (-Z) = +Y! So +pitch raises the nose (+forward goes UP)!
    //   Rotating right (+X) by +phi around forward (-Z):
    //     (-Z) x (+X) = -Y! So +roll lowers +right (raises left); thus to raise +right by slope_r > 0, roll = -atan(slope_r)!
    // If forward = +Z, right = -X, up = +Y:
    //   right x forward = (-X) x (+Z) = +Y (still right-handed (right, forward, up) wait: (-X)x(+Z) = +Y; (+X)x(-Z) = +Y!)
    //   Verify: for forward = +Z, right = -X:
    //     right x (-Z?) wait: rotating +Z by +theta around -X: (-X) x (+Z) = +Y! Still raises nose!
    //     rotating -X by +phi around +Z: (+Z) x (-X) = -Y! Still lowers +right!
    // Identical right-handed relation for BOTH ModelForward conventions!
    (slope_f.atan(), (-slope_r).atan())
}

/// Computes the chassis-local `(pitch_sag, roll_sag)` toward missing/disabled
/// legs so crippled robots visibly list toward their unsupported corner.
pub(crate) fn compute_limp_sag(
    disabled_homes_rf: &[(f32, f32)],
    total_legs: usize,
    sag_angle: f32,
) -> (f32, f32) {
    if disabled_homes_rf.is_empty() || total_legs == 0 || sag_angle <= 0.0 {
        return (0.0, 0.0);
    }
    let mut sum_r = 0.0_f32;
    let mut sum_f = 0.0_f32;
    for &(r, f) in disabled_homes_rf {
        let len = r.hypot(f).max(1e-4);
        sum_r += r / len;
        sum_f += f / len;
    }
    // Missing leg at +forward causes nose to droop (-pitch).
    // Missing leg at +right causes right side to droop (+roll).
    let scale = sag_angle / (disabled_homes_rf.len() as f32).sqrt();
    let pitch = (-sum_f * scale).clamp(-sag_angle * 1.5, sag_angle * 1.5);
    let roll = (sum_r * scale).clamp(-sag_angle * 1.5, sag_angle * 1.5);
    (pitch, roll)
}

/// Converts a world-space hit impulse applied at `local_offset` (chassis local)
/// into `(sway_vel_model_xz, pitch_vel, roll_vel)`.
pub(crate) fn impulse_to_suspension_vel(
    local_impulse: Vec3,
    local_offset: Vec3,
    right_axis: Vec3,
    forward_axis: Vec3,
    torque_gain: f32,
) -> (Vec2, f32, f32) {
    let sway_vel = Vec2::new(local_impulse.x, local_impulse.z);
    // Torque = r x F in chassis space; add a default vertical lever arm (+0.25 m)
    // when local_offset is zero so center-mass hits still rock the body naturally.
    let lever = if local_offset.length_squared() < 1e-6 {
        Vec3::new(0.0, 0.25, 0.0)
    } else {
        local_offset
    };
    let torque = lever.cross(local_impulse);
    let pitch_vel = torque.dot(right_axis) * torque_gain;
    let roll_vel = torque.dot(forward_axis) * torque_gain;
    (sway_vel, pitch_vel, roll_vel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn support_plane_fits_uphill_and_side_slopes_accurately() {
        // 20-degree uphill slope along forward: y = tan(20 deg) * f
        let angle = 20.0_f32.to_radians();
        let s = angle.tan();
        let pts = [
            (-0.25, 0.4, s * 0.4),
            (0.25, 0.4, s * 0.4),
            (-0.25, -0.4, -s * 0.4),
            (0.25, -0.4, -s * 0.4),
        ];
        let (pitch, roll) = fit_support_plane_tilt(&pts);
        assert!((pitch - angle).abs() < 1e-2, "pitch={pitch} vs {angle}");
        assert!(roll.abs() < 1e-3, "roll={roll}");

        // 15-degree side slope higher on right (+r): roll should be -15 deg.
        let side = 15.0_f32.to_radians();
        let sr = side.tan();
        let pts_side = [
            (-0.3, 0.4, -sr * 0.3),
            (0.3, 0.4, sr * 0.3),
            (-0.3, -0.4, -sr * 0.3),
            (0.3, -0.4, sr * 0.3),
        ];
        let (p2, r2) = fit_support_plane_tilt(&pts_side);
        assert!(p2.abs() < 1e-3, "p2={p2}");
        assert!((r2 + side).abs() < 1e-2, "r2={r2} vs -{side}");
    }
}
