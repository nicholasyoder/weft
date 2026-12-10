use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::error::AssetError;
use crate::skeleton::Skeleton;

/// A sparse keyframe track: `times[i]` (seconds, strictly increasing) maps
/// to `values[i]`. Sampling holds the boundary value outside `[times[0],
/// times[last]]` and interpolates between the surrounding pair otherwise
/// ([`Keyframes::segment`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Keyframes<T> {
    pub times: Vec<f32>,
    pub values: Vec<T>,
}

impl<T> Keyframes<T> {
    /// The keyframe pair surrounding `time`: `(index_a, index_b, alpha)`.
    /// `index_b` is `None` when `time` is at or beyond either boundary — in
    /// that case the boundary keyframe's value is held, not extrapolated,
    /// matching how the rest of the engine treats out-of-range input
    /// (clamp, not extrapolate).
    pub fn segment(&self, time: f32) -> (usize, Option<usize>, f32) {
        let times = &self.times;
        let last = times.len() - 1;
        if time <= times[0] {
            return (0, None, 0.0);
        }
        if time >= times[last] {
            return (last, None, 0.0);
        }
        for i in 0..last {
            if time >= times[i] && time < times[i + 1] {
                let span = times[i + 1] - times[i];
                let alpha = if span > 0.0 {
                    (time - times[i]) / span
                } else {
                    0.0
                };
                return (i, Some(i + 1), alpha);
            }
        }
        (last, None, 0.0)
    }
}

impl Keyframes<[f32; 3]> {
    /// The value at `time`, lerped between the surrounding keys.
    pub fn sample(&self, time: f32) -> Vec3 {
        let (a, b, t) = self.segment(time);
        let va = Vec3::from(self.values[a]);
        match b {
            Some(bi) => va.lerp(Vec3::from(self.values[bi]), t),
            None => va,
        }
    }
}

impl Keyframes<[f32; 4]> {
    /// The rotation at `time`, nlerped between the surrounding keys.
    pub fn sample(&self, time: f32) -> Quat {
        let (a, b, t) = self.segment(time);
        let qa = Quat::from_array(self.values[a]).normalize();
        match b {
            Some(bi) => qa.lerp(Quat::from_array(self.values[bi]).normalize(), t),
            None => qa,
        }
    }
}

/// One joint's animated channels within a clip. Any of the three may be
/// absent (e.g. a joint that only rotates has no `translation`/`scale`
/// track) — an absent track means that component holds the joint's
/// `Skeleton`-authored rest value for the whole clip.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JointTrack {
    /// Index into the `Skeleton` this clip is meant to be sampled against.
    pub joint: u16,
    pub translation: Option<Keyframes<[f32; 3]>>,
    pub rotation: Option<Keyframes<[f32; 4]>>,
    pub scale: Option<Keyframes<[f32; 3]>>,
}

/// A single animation clip: a fixed `duration` (seconds), per-joint
/// keyframe tracks as authored, and the ground motion the clip carries
/// (ADR-0088). Deliberately one clip per asset, not a clip *set* — see
/// ADR-0015 on why `Skeleton`/`AnimationClip` are split.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnimationClip {
    pub duration: f32,
    pub tracks: Vec<JointTrack>,
    /// The root joint's ground motion, extracted at import (ADR-0088).
    /// `None` for a clip stored before root motion was.
    pub root_motion: Option<RootMotion>,
}

/// A motion over the ground: a turn of `yaw` radians about +Y (positive
/// turns +Z toward +X, counter-clockwise seen from above) followed by a
/// move of `(x, z)`. Maps a point `p` to `Ry(yaw)·p + (x, 0, z)`.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct GroundMotion {
    pub x: f32,
    pub z: f32,
    pub yaw: f32,
}

impl GroundMotion {
    pub const IDENTITY: Self = Self {
        x: 0.0,
        z: 0.0,
        yaw: 0.0,
    };

    /// `v` turned by `yaw` about +Y.
    fn turn(yaw: f32, x: f32, z: f32) -> (f32, f32) {
        let (sin, cos) = yaw.sin_cos();
        (x * cos + z * sin, z * cos - x * sin)
    }

    /// `self` after `then`: `then` applied first (a motion in `self`'s
    /// frame), the way matrices compose, `self · then`.
    pub fn then(self, then: Self) -> Self {
        let (x, z) = Self::turn(self.yaw, then.x, then.z);
        Self {
            x: self.x + x,
            z: self.z + z,
            yaw: self.yaw + then.yaw,
        }
    }

    pub fn inverse(self) -> Self {
        let (x, z) = Self::turn(-self.yaw, self.x, self.z);
        Self {
            x: -x,
            z: -z,
            yaw: -self.yaw,
        }
    }

    /// `self` composed `n` times (its inverse for negative `n`), in closed
    /// form, so a clock that wrapped many times in one step costs nothing.
    pub fn repeated(self, n: i64) -> Self {
        if n == 0 {
            return Self::IDENTITY;
        }
        let step = if n < 0 { self.inverse() } else { self };
        let n = n.unsigned_abs() as f64;
        let yaw = step.yaw as f64;
        // Σ_{k<n} Ry(k·yaw)·t, as complex numbers: t·(1 − e^{i n yaw}) /
        // (1 − e^{i yaw}), or n·t with no turn.
        let (x, z) = if yaw.abs() < 1e-9 {
            (step.x as f64 * n, step.z as f64 * n)
        } else {
            // Ry(θ) on (x, z) is multiplication by e^{-iθ} with x real
            // and z imaginary.
            let mul =
                |(ar, ai): (f64, f64), (br, bi): (f64, f64)| (ar * br - ai * bi, ar * bi + ai * br);
            let div = |(ar, ai): (f64, f64), (br, bi): (f64, f64)| {
                let d = br * br + bi * bi;
                ((ar * br + ai * bi) / d, (ai * br - ar * bi) / d)
            };
            let e = |a: f64| (a.cos(), -a.sin());
            let num = (1.0 - e(n * yaw).0, -e(n * yaw).1);
            let den = (1.0 - e(yaw).0, -e(yaw).1);
            mul((step.x as f64, step.z as f64), div(num, den))
        };
        Self {
            x: x as f32,
            z: z as f32,
            yaw: (yaw * n) as f32,
        }
    }

    /// Linear between `self` (at 0) and `other` (at 1), field by field:
    /// how a crossfade blends two clips' motions.
    pub fn lerp(self, other: Self, t: f32) -> Self {
        Self {
            x: self.x + (other.x - self.x) * t,
            z: self.z + (other.z - self.z) * t,
            yaw: self.yaw + (other.yaw - self.yaw) * t,
        }
    }

    pub fn rotation(self) -> Quat {
        Quat::from_rotation_y(self.yaw)
    }

    pub fn translation(self) -> Vec3 {
        Vec3::new(self.x, 0.0, self.z)
    }

    /// `p` moved by this motion.
    pub fn apply(self, p: Vec3) -> Vec3 {
        let (x, z) = Self::turn(self.yaw, p.x, p.z);
        Vec3::new(x + self.x, p.y, z + self.z)
    }

    pub fn to_mat4(self) -> glam::Mat4 {
        glam::Mat4::from_rotation_translation(self.rotation(), self.translation())
    }
}

/// A clip's ground motion (ADR-0088): where its root joint has gone over
/// the ground since the clip's start, as a [`GroundMotion`] per key, so
/// the motion from `a` to `b` seconds is `sample(a)⁻¹ · sample(b)`.
///
/// Extracted at import from the skeleton's first root joint (`joint`):
/// its translation along x and z, and its turn about +Y (the twist of its
/// rotation since the start), about the point under it. Height, tilt and
/// everything else stay in the pose. The clip's tracks are stored as
/// authored; the animation system takes the motion out of the root when
/// it applies it to the entity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RootMotion {
    pub joint: u16,
    /// `[x, z, yaw]` per time: the motion since the first key, its yaw
    /// unwrapped (a full turn is 2π, not 0).
    pub keys: Keyframes<[f32; 3]>,
}

impl RootMotion {
    /// The motion from the clip's start to `time` seconds into it.
    pub fn sample(&self, time: f32) -> GroundMotion {
        let v = self.keys.sample(time);
        GroundMotion {
            x: v.x,
            z: v.y,
            yaw: v.z,
        }
    }

    /// The whole clip's motion: start to end, what one loop covers.
    pub fn cycle(&self) -> GroundMotion {
        let v = self.keys.values[self.keys.values.len() - 1];
        GroundMotion {
            x: v[0],
            z: v[1],
            yaw: v[2],
        }
    }

    /// Extracts `clip`'s root motion against `skeleton` (ADR-0088), keyed at
    /// the union of its first root joint's translation and rotation keys.
    /// `None` for a skeleton with no joints.
    pub fn extract(clip: &AnimationClip, skeleton: &Skeleton) -> Option<RootMotion> {
        let rest = &skeleton.joints.first()?.local_rest_transform;
        let joint = 0u16;
        let track = clip.tracks.iter().find(|t| t.joint == joint);
        let translation = track.and_then(|t| t.translation.as_ref());
        let rotation = track.and_then(|t| t.rotation.as_ref());
        let mut times: Vec<f32> = translation
            .iter()
            .map(|k| &k.times)
            .chain(rotation.iter().map(|k| &k.times))
            .flatten()
            .copied()
            .filter(|t| t.is_finite())
            .collect();
        times.sort_by(f32::total_cmp);
        times.dedup();
        if times.is_empty() {
            times.push(0.0);
        }
        let at = |t: f32| {
            let p = translation.map_or(Vec3::from(rest.translation), |k| k.sample(t));
            let q = rotation.map_or(Quat::from_array(rest.rotation), |k| k.sample(t));
            (p, q)
        };
        let (p0, q0) = at(times[0]);
        let q0_inverse = q0.inverse();
        let mut values = Vec::with_capacity(times.len());
        let mut previous = 0.0f32;
        for &t in &times {
            let (p, q) = at(t);
            // The twist about +Y of the turn since the start.
            let r = q * q0_inverse;
            let mut yaw = 2.0 * r.y.atan2(r.w);
            // Unwrapped: within half a turn of the key before.
            let tau = std::f32::consts::TAU;
            yaw += ((previous - yaw) / tau).round() * tau;
            previous = yaw;
            // R = T(c) · Ry(yaw) · T(-c0), with c the point under the root.
            let (cx, cz) = GroundMotion::turn(yaw, p0.x, p0.z);
            values.push([p.x - cx, p.z - cz, yaw]);
        }
        Some(RootMotion {
            joint,
            keys: Keyframes { times, values },
        })
    }
}

/// The first bytes of a clip stored with its root motion (ADR-0088). A
/// clip stored before it is a `bincode` `{duration, tracks}`, whose first
/// four bytes are its duration: these, as an `f32`, are 7.3·10^31 seconds.
const MAGIC: &[u8; 8] = b"weftclp2";

/// The clip as it was stored before root motion (ADR-0061).
#[derive(Deserialize)]
struct LegacyClip {
    duration: f32,
    tracks: Vec<JointTrack>,
}

pub fn encode(data: &AnimationClip) -> Result<Vec<u8>, AssetError> {
    let mut out = MAGIC.to_vec();
    bincode::serialize_into(&mut out, data)
        .map_err(|e| AssetError::AnimationEncodeFailed(e.to_string()))?;
    Ok(out)
}

/// Decodes a stored clip: the form `encode` writes, or one stored before
/// root motion, which loads as it was with `root_motion: None`.
pub fn decode(bytes: &[u8]) -> Result<AnimationClip, AssetError> {
    let fail = |e: bincode::Error| AssetError::AnimationDecodeFailed(e.to_string());
    match bytes.strip_prefix(MAGIC) {
        Some(payload) => bincode::deserialize(payload).map_err(fail),
        None => {
            let legacy: LegacyClip = bincode::deserialize(bytes).map_err(fail)?;
            Ok(AnimationClip {
                duration: legacy.duration,
                tracks: legacy.tracks,
                root_motion: None,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skeleton::{Joint, Trs};

    fn arm() -> AnimationClip {
        AnimationClip {
            duration: 1.0,
            tracks: vec![JointTrack {
                joint: 1,
                translation: None,
                rotation: Some(Keyframes {
                    times: vec![0.0, 0.5, 1.0],
                    values: vec![
                        [0.0, 0.0, 0.0, 1.0],
                        [0.0, 0.0, 0.38, 0.92],
                        [0.0, 0.0, 0.0, 1.0],
                    ],
                }),
                scale: None,
            }],
            root_motion: None,
        }
    }

    #[test]
    fn round_trips_and_is_deterministic() {
        let mut data = arm();
        data.root_motion = Some(RootMotion {
            joint: 0,
            keys: Keyframes {
                times: vec![0.0, 1.0],
                values: vec![[0.0; 3], [0.0, 1.5, 0.0]],
            },
        });
        let a = encode(&data).unwrap();
        let b = encode(&data).unwrap();
        assert_eq!(a, b);
        assert!(a.starts_with(MAGIC));
        assert_eq!(decode(&a).unwrap(), data);
    }

    /// A clip stored before root motion still loads, without it.
    #[test]
    fn a_clip_stored_before_root_motion_loads_without_it() {
        #[derive(Serialize)]
        struct Old<'a> {
            duration: f32,
            tracks: &'a [JointTrack],
        }
        let clip = arm();
        let bytes = bincode::serialize(&Old {
            duration: clip.duration,
            tracks: &clip.tracks,
        })
        .unwrap();
        assert_eq!(decode(&bytes).unwrap(), clip);
        assert!(decode(b"weftclp2garbage").is_err());
    }

    fn close(a: GroundMotion, b: GroundMotion) -> bool {
        (a.x - b.x).abs() < 1e-5 && (a.z - b.z).abs() < 1e-5 && (a.yaw - b.yaw).abs() < 1e-5
    }

    #[test]
    fn motions_compose_invert_and_repeat() {
        let a = GroundMotion {
            x: 1.0,
            z: 2.0,
            yaw: 0.7,
        };
        assert!(close(a.then(a.inverse()), GroundMotion::IDENTITY));
        assert!(close(a.inverse().then(a), GroundMotion::IDENTITY));
        let p = Vec3::new(0.3, 5.0, -1.2);
        assert!(a.then(a).apply(p).abs_diff_eq(a.apply(a.apply(p)), 1e-5));
        assert!(a
            .to_mat4()
            .transform_point3(p)
            .abs_diff_eq(a.apply(p), 1e-5));
        // A quarter turn takes +Z to +X.
        let q = GroundMotion {
            yaw: std::f32::consts::FRAC_PI_2,
            ..GroundMotion::IDENTITY
        };
        assert!(q.apply(Vec3::Z).abs_diff_eq(Vec3::X, 1e-6));
        for n in [-3i64, -1, 0, 1, 2, 5] {
            let mut want = GroundMotion::IDENTITY;
            for _ in 0..n.unsigned_abs() {
                want = want.then(if n < 0 { a.inverse() } else { a });
            }
            assert!(
                close(a.repeated(n), want),
                "{n}: {:?} {want:?}",
                a.repeated(n)
            );
        }
        let straight = GroundMotion {
            x: 0.0,
            z: 1.5,
            yaw: 0.0,
        };
        assert!(close(
            straight.repeated(4),
            GroundMotion {
                z: 6.0,
                ..GroundMotion::IDENTITY
            }
        ));
    }

    fn root_at(translation: [f32; 3]) -> Skeleton {
        Skeleton {
            joints: vec![Joint {
                parent: None,
                inverse_bind_matrix: glam::Mat4::IDENTITY.to_cols_array_2d(),
                local_rest_transform: Trs {
                    translation,
                    rotation: [0.0, 0.0, 0.0, 1.0],
                    scale: [1.0; 3],
                },
            }],
        }
    }

    /// A hip that walks 2 m along +Z while bobbing, and turns a half turn
    /// about itself: the motion is its ground track and its yaw, about the
    /// point under it; the bob stays in the pose.
    #[test]
    fn the_root_joints_ground_track_and_turn_are_extracted() {
        let half = Quat::from_rotation_y(std::f32::consts::PI * 0.999);
        let clip = AnimationClip {
            duration: 1.0,
            tracks: vec![JointTrack {
                joint: 0,
                translation: Some(Keyframes {
                    times: vec![0.0, 0.5, 1.0],
                    values: vec![[0.5, 1.0, 0.0], [0.5, 1.1, 1.0], [0.5, 1.0, 2.0]],
                }),
                rotation: Some(Keyframes {
                    times: vec![0.0, 1.0],
                    values: vec![[0.0, 0.0, 0.0, 1.0], half.to_array()],
                }),
                scale: None,
            }],
            root_motion: None,
        };
        let motion = RootMotion::extract(&clip, &root_at([0.0; 3])).unwrap();
        assert_eq!(motion.keys.times, [0.0, 0.5, 1.0]);
        assert!(close(motion.sample(0.0), GroundMotion::IDENTITY));
        let end = motion.cycle();
        assert!(
            (end.yaw - std::f32::consts::PI * 0.999).abs() < 1e-4,
            "{end:?}"
        );
        // The point under the hip at the start, (0.5, 0), ends where the
        // hip does, (0.5, 2).
        let under = end.apply(Vec3::new(0.5, 0.0, 0.0));
        assert!(under.abs_diff_eq(Vec3::new(0.5, 0.0, 2.0), 1e-4), "{under}");
        // Turning on through a half turn keeps counting: no wrap to -π.
        let spin = AnimationClip {
            duration: 1.0,
            tracks: vec![JointTrack {
                joint: 0,
                translation: None,
                rotation: Some(Keyframes {
                    times: vec![0.0, 0.5, 1.0],
                    values: vec![
                        [0.0, 0.0, 0.0, 1.0],
                        Quat::from_rotation_y(2.0).to_array(),
                        Quat::from_rotation_y(4.0).to_array(),
                    ],
                }),
                scale: None,
            }],
            root_motion: None,
        };
        let spun = RootMotion::extract(&spin, &root_at([0.0; 3])).unwrap();
        assert!((spun.cycle().yaw - 4.0).abs() < 1e-4, "{:?}", spun.cycle());
        // No root track: no motion, one key.
        let still = RootMotion::extract(&arm(), &root_at([1.0, 2.0, 3.0])).unwrap();
        assert_eq!(still.keys.times, [0.0]);
        assert!(close(still.cycle(), GroundMotion::IDENTITY));
    }
}
