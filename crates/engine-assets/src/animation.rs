use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::error::AssetError;
use crate::pose_codec::{
    length_exp, read_exp, read_rows, same_rotation, snap, within_a_step, write_rows, ROTATION_EXP,
    YAW_EXP,
};
use crate::skeleton::Skeleton;
use crate::vertex_codec::{seal, unseal, Reader, Writer};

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

/// The first bytes of a clip stored quantized (ADR-0097).
const MAGIC: &[u8; 8] = b"weftclp3";

/// The first bytes of a clip stored as plain `bincode` with its root
/// motion (ADR-0088). A clip stored before that is a `bincode` `{duration,
/// tracks}`, whose first four bytes are its duration: these, as an `f32`,
/// are 7.3·10^31 seconds.
const PLAIN_MAGIC: &[u8; 8] = b"weftclp2";

/// The clip as it was stored before root motion (ADR-0061).
#[derive(Deserialize)]
struct LegacyClip {
    duration: f32,
    tracks: Vec<JointTrack>,
}

/// The grids a clip's values are kept on. A track's lengths are on their
/// own largest one's, but no more than `LENGTH_FLOOR` finer than the
/// clip's: a bone's offset doesn't get coarser with how far the clip
/// walks, and one that is nothing but noise isn't kept as if it weren't.
struct Grids {
    length: i16,
    scale: i16,
}

/// How many powers of two a track's lengths may be finer than the clip's.
const LENGTH_FLOOR: i16 = 2;

impl Grids {
    fn of(clip: &AnimationClip) -> Self {
        let motion = clip.root_motion.iter().flat_map(|m| &m.keys.values);
        let tracks = &clip.tracks;
        Self {
            length: length_exp(
                tracks
                    .iter()
                    .filter_map(|t| t.translation.as_ref())
                    .flat_map(|k| k.values.iter().flatten().copied())
                    .chain(motion.flat_map(|v| [v[0], v[1]])),
            ),
            scale: length_exp(
                tracks
                    .iter()
                    .filter_map(|t| t.scale.as_ref())
                    .flat_map(|k| k.values.iter().flatten().copied()),
            ),
        }
    }

    fn translation(&self, keys: &Keyframes<[f32; 3]>) -> [i16; 3] {
        let own = length_exp(keys.values.iter().flatten().copied());
        [own.max(self.length - LENGTH_FLOOR); 3]
    }

    fn motion(&self, keys: &Keyframes<[f32; 3]>) -> [i16; 3] {
        let own = length_exp(keys.values.iter().flat_map(|v| [v[0], v[1]]));
        let length = own.max(self.length - LENGTH_FLOOR);
        [length, length, YAW_EXP]
    }
}

/// The distinct lists of key times in a clip: its tracks are nearly all
/// keyed at the same ones.
#[derive(Default)]
struct Timelines(Vec<Vec<f32>>);

impl Timelines {
    fn index(&mut self, times: &[f32]) -> u32 {
        let same = |t: &Vec<f32>| {
            t.len() == times.len() && t.iter().zip(times).all(|(a, b)| a.to_bits() == b.to_bits())
        };
        let found = self.0.iter().position(same);
        found.unwrap_or_else(|| {
            self.0.push(times.to_vec());
            self.0.len() - 1
        }) as u32
    }
}

fn write_keys<const N: usize>(
    w: &mut Writer,
    timelines: &mut Timelines,
    keys: &Keyframes<[f32; N]>,
    exps: [i16; N],
) -> Result<(), String> {
    if keys.times.is_empty() || keys.times.len() != keys.values.len() {
        return Err(format!(
            "a track has {} times and {} values",
            keys.times.len(),
            keys.values.len()
        ));
    }
    // A track that rounds to one value throughout holds it from one key.
    let snapped = |v: &[f32; N]| -> Result<Vec<i64>, String> {
        v.iter().zip(exps).map(|(c, e)| snap(*c, e)).collect()
    };
    let first = snapped(&keys.values[0])?;
    let mut still = true;
    for v in &keys.values {
        still &= snapped(v)? == first;
    }
    let n = if still { 1 } else { keys.times.len() };
    w.u32(timelines.index(&keys.times[..n]));
    write_rows(w, &keys.values[..n], exps)
}

fn read_keys<const N: usize>(
    r: &mut Reader,
    timelines: &[Vec<f32>],
    exps: [i16; N],
) -> Result<Keyframes<[f32; N]>, String> {
    let index = r.u32()? as usize;
    let times = timelines
        .get(index)
        .ok_or_else(|| format!("there is no timeline {index}"))?;
    let values = read_rows(r, times.len(), exps)?;
    Ok(Keyframes {
        times: times.clone(),
        values,
    })
}

/// A clip's stored bytes: quantized and compressed (ADR-0097).
pub fn encode(data: &AnimationClip) -> Result<Vec<u8>, AssetError> {
    write(data).map_err(AssetError::AnimationEncodeFailed)
}

fn write(data: &AnimationClip) -> Result<Vec<u8>, String> {
    let grids = Grids::of(data);
    let mut timelines = Timelines::default();
    let mut body = Writer::default();
    body.u8(u8::from(data.root_motion.is_some()));
    if let Some(motion) = &data.root_motion {
        body.u32(u32::from(motion.joint));
        let exps = grids.motion(&motion.keys);
        body.i16(exps[0]);
        write_keys(&mut body, &mut timelines, &motion.keys, exps)?;
    }
    body.u32(data.tracks.len() as u32);
    for track in &data.tracks {
        body.u32(u32::from(track.joint));
        body.u8(u8::from(track.translation.is_some())
            | u8::from(track.rotation.is_some()) << 1
            | u8::from(track.scale.is_some()) << 2);
        if let Some(keys) = &track.translation {
            let exps = grids.translation(keys);
            body.i16(exps[0]);
            write_keys(&mut body, &mut timelines, keys, exps)?;
        }
        if let Some(keys) = &track.rotation {
            write_keys(&mut body, &mut timelines, keys, [ROTATION_EXP; 4])?;
        }
        if let Some(keys) = &track.scale {
            write_keys(&mut body, &mut timelines, keys, [grids.scale; 3])?;
        }
    }
    let mut w = Writer::default();
    w.f32(data.duration);
    w.i16(grids.scale);
    w.u32(timelines.0.len() as u32);
    for times in &timelines.0 {
        w.u32(times.len() as u32);
        times.iter().for_each(|t| w.f32(*t));
    }
    w.0.extend_from_slice(&body.0);
    seal(MAGIC, &w.0)
}

/// Decodes a stored clip: the form `encode` writes, or an earlier one,
/// which loads as it was, one from before root motion with `root_motion:
/// None`.
pub fn decode(bytes: &[u8]) -> Result<AnimationClip, AssetError> {
    if let Some(payload) = unseal(MAGIC, bytes) {
        return payload
            .and_then(|p| read(&p))
            .map_err(AssetError::AnimationDecodeFailed);
    }
    let fail = |e: bincode::Error| AssetError::AnimationDecodeFailed(e.to_string());
    match bytes.strip_prefix(PLAIN_MAGIC) {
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

fn read(payload: &[u8]) -> Result<AnimationClip, String> {
    let mut r = Reader::new(payload);
    let duration = r.f32()?;
    let scale_exp = read_exp(&mut r)?;
    let joint = |r: &mut Reader| {
        let j = r.u32()?;
        u16::try_from(j).map_err(|_| format!("joint {j} is out of range"))
    };
    // Counts are checked against the bytes left before allocating.
    let count = r.u32()? as usize;
    r.expect(count.saturating_mul(4))?;
    let mut timelines = Vec::with_capacity(count);
    for _ in 0..count {
        let n = r.u32()? as usize;
        r.expect(n.saturating_mul(4))?;
        if n == 0 {
            return Err("a timeline has no keys".to_string());
        }
        timelines.push((0..n).map(|_| r.f32()).collect::<Result<Vec<_>, _>>()?);
    }
    let root_motion = match r.u8()? {
        0 => None,
        _ => {
            let joint = joint(&mut r)?;
            let length = read_exp(&mut r)?;
            let keys = read_keys(&mut r, &timelines, [length, length, YAW_EXP])?;
            Some(RootMotion { joint, keys })
        }
    };
    let count = r.u32()? as usize;
    r.expect(count.saturating_mul(5))?;
    let mut tracks = Vec::with_capacity(count);
    for _ in 0..count {
        let joint = joint(&mut r)?;
        let channels = r.u8()?;
        let translation = (channels & 1 != 0)
            .then(|| {
                let length = read_exp(&mut r)?;
                read_keys(&mut r, &timelines, [length; 3])
            })
            .transpose()?;
        let rotation = (channels & 2 != 0)
            .then(|| read_keys(&mut r, &timelines, [ROTATION_EXP; 4]))
            .transpose()?;
        let scale = (channels & 4 != 0)
            .then(|| read_keys(&mut r, &timelines, [scale_exp; 3]))
            .transpose()?;
        tracks.push(JointTrack {
            joint,
            translation,
            rotation,
            scale,
        });
    }
    r.finish()?;
    Ok(AnimationClip {
        duration,
        tracks,
        root_motion,
    })
}

/// How far apart, in seconds, two times can be and be the same key.
const SAME_TIME: f32 = 1e-5;

/// Whether `new`, as read from its source file, is `kept`, as decoded from
/// the store, give or take a grid step at every key (ADR-0097): the clip's
/// step for every length, since a small bone's offset drifts with the pose
/// it was worked out from, not with its own size.
pub(crate) fn matches(new: &AnimationClip, kept: &AnimationClip) -> bool {
    let grids = Grids::of(kept);
    let same_time = |a: f32, b: f32| (a - b).abs() <= SAME_TIME;
    // `kept`'s still tracks are one key long.
    fn keys<const N: usize>(
        new: Option<&Keyframes<[f32; N]>>,
        kept: Option<&Keyframes<[f32; N]>>,
        same: impl Fn([f32; N], [f32; N]) -> bool,
    ) -> bool {
        let (new, kept) = match (new, kept) {
            (None, None) => return true,
            (Some(n), Some(k)) => (n, k),
            _ => return false,
        };
        let still = kept.times.len() == 1;
        (still || new.times.len() == kept.times.len())
            && new
                .times
                .iter()
                .zip(&kept.times)
                .all(|(a, b)| (a - b).abs() <= SAME_TIME)
            && new
                .values
                .iter()
                .enumerate()
                .all(|(i, v)| same(*v, kept.values[if still { 0 } else { i }]))
    }
    let length = |n: [f32; 3], k: [f32; 3]| within_a_step(&n, &k, grids.length);
    let scale = |n: [f32; 3], k: [f32; 3]| within_a_step(&n, &k, grids.scale);
    let (nm, km) = (new.root_motion.as_ref(), kept.root_motion.as_ref());
    same_time(new.duration, kept.duration)
        && nm.map(|m| m.joint) == km.map(|m| m.joint)
        && keys(nm.map(|m| &m.keys), km.map(|m| &m.keys), |n, k| {
            within_a_step(&n[..2], &k[..2], grids.length)
                && within_a_step(&n[2..], &k[2..], YAW_EXP)
        })
        && new.tracks.len() == kept.tracks.len()
        && new.tracks.iter().zip(&kept.tracks).all(|(n, k)| {
            n.joint == k.joint
                && keys(n.translation.as_ref(), k.translation.as_ref(), length)
                && keys(n.rotation.as_ref(), k.rotation.as_ref(), same_rotation)
                && keys(n.scale.as_ref(), k.scale.as_ref(), scale)
        })
}

/// Whether `bytes` are a clip in the current form.
pub(crate) fn is_stored(bytes: &[u8]) -> bool {
    bytes.starts_with(MAGIC)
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
        let stored = decode(&a).unwrap();
        assert_eq!(encode(&stored).unwrap(), a, "rounding twice is once");
        // Exact where it's on the grid, a rounding off elsewhere.
        assert_eq!(stored.root_motion, data.root_motion);
        let (new, old) = (&stored.tracks[0].rotation, &data.tracks[0].rotation);
        let (new, old) = (new.as_ref().unwrap(), old.as_ref().unwrap());
        assert_eq!(new.times, old.times);
        assert_eq!(new.values[0], old.values[0]);
        for (n, o) in new.values[1].iter().zip(old.values[1]) {
            assert!((n - o).abs() <= 0.5 / 131_072.0, "{n} {o}");
        }
    }

    /// A track that doesn't move is stored as one key, and samples as it
    /// did.
    #[test]
    fn a_still_track_is_one_key() {
        let mut data = arm();
        data.tracks[0].translation = Some(Keyframes {
            times: vec![0.0, 0.5, 1.0],
            values: vec![[0.1, 0.0, 1.0], [0.100_000_01, 1e-7, 1.0], [0.1, 0.0, 1.0]],
        });
        let stored = decode(&encode(&data).unwrap()).unwrap();
        let track = stored.tracks[0].translation.as_ref().unwrap();
        assert_eq!(track.times, [0.0]);
        for t in [0.0, 0.3, 1.0] {
            let want = data.tracks[0].translation.as_ref().unwrap().sample(t);
            assert!(track.sample(t).abs_diff_eq(want, 1e-5));
        }
    }

    #[test]
    fn a_corrupt_clip_fails() {
        let good = encode(&arm()).unwrap();
        for n in 0..good.len() {
            assert!(decode(&good[..n]).is_err(), "{n} bytes");
        }
        // Counts far past the bytes there are.
        for counts in [vec![u32::MAX], vec![1, u32::MAX], vec![1, 0]] {
            let mut w = Writer::default();
            w.f32(1.0);
            w.i16(-16);
            counts.into_iter().for_each(|c| w.u32(c));
            assert!(decode(&seal(MAGIC, &w.0).unwrap()).is_err());
        }
    }

    #[test]
    fn a_clip_that_cant_be_stored_fails() {
        for bad in [
            Keyframes {
                times: vec![],
                values: vec![],
            },
            Keyframes {
                times: vec![0.0, 1.0],
                values: vec![[0.0; 4]],
            },
            Keyframes {
                times: vec![0.0],
                values: vec![[f32::NAN; 4]],
            },
        ] {
            let mut clip = arm();
            clip.tracks[0].rotation = Some(bad);
            assert_eq!(encode(&clip).unwrap_err().code(), "ASSET_ENCODE_ERROR");
        }
    }

    /// A clip stored before quantizing still loads, as it was.
    #[test]
    fn a_clip_stored_before_quantizing_loads_as_it_was() {
        let mut clip = arm();
        clip.root_motion = RootMotion::extract(&clip, &root_at([0.0; 3]));
        let mut bytes = PLAIN_MAGIC.to_vec();
        bincode::serialize_into(&mut bytes, &clip).unwrap();
        assert_eq!(decode(&bytes).unwrap(), clip);
        assert!(decode(b"weftclp2garbage").is_err());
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
                name: None,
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
