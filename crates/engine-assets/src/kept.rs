//! Keeping a stored skeleton or clip across a re-import (ADR-0097).
//!
//! Rounding alone can't make the bytes the same wherever a file is
//! converted: among a clip's hundreds of thousands of values some lie
//! beside the middle of a grid step, and there the last bit of a float
//! picks the side. So an import can be given the blobs of an earlier one,
//! and stores those again for whatever is the same within a step.

use std::path::Path;

use crate::animation::{self, AnimationClip};
use crate::error::AssetError;
use crate::skeleton::{self, Skeleton};
use crate::store::read_file;

/// The skeletons and clips of a store, to keep where an import's are the
/// same.
#[derive(Default)]
pub struct KeptPoses {
    skeletons: Vec<(Vec<u8>, Skeleton)>,
    clips: Vec<(Vec<u8>, AnimationClip)>,
}

impl KeptPoses {
    /// Reads every quantized skeleton and clip in the store at `root`, in
    /// the order of their hashes. A `root` that can't be read is an error;
    /// other kinds of asset in it are passed over.
    pub fn load(root: &Path) -> Result<Self, AssetError> {
        let list = |dir: &Path| -> Result<Vec<std::path::PathBuf>, AssetError> {
            let io = |source| AssetError::Io {
                path: dir.display().to_string(),
                source,
            };
            let mut paths = std::fs::read_dir(dir)
                .map_err(io)?
                .map(|entry| entry.map(|e| e.path()))
                .collect::<Result<Vec<_>, _>>()
                .map_err(io)?;
            paths.sort();
            Ok(paths)
        };
        let mut kept = Self::default();
        for shard in list(root)?.iter().filter(|p| p.is_dir()) {
            for path in list(shard)?.iter().filter(|p| p.is_file()) {
                let bytes = read_file(path)?;
                if skeleton::is_stored(&bytes) {
                    let decoded = skeleton::decode(&bytes)?;
                    kept.skeletons.push((bytes, decoded));
                } else if animation::is_stored(&bytes) {
                    let decoded = animation::decode(&bytes)?;
                    kept.clips.push((bytes, decoded));
                }
            }
        }
        Ok(kept)
    }

    /// The bytes to store `new` as: the kept skeleton's it is within a
    /// step of, else its own.
    pub fn skeleton(&self, new: &Skeleton) -> Result<Vec<u8>, AssetError> {
        match self.skeletons.iter().find(|k| skeleton::matches(new, &k.1)) {
            Some((bytes, _)) => Ok(bytes.clone()),
            None => skeleton::encode(new),
        }
    }

    /// [`KeptPoses::skeleton`], for a clip.
    pub fn clip(&self, new: &AnimationClip) -> Result<Vec<u8>, AssetError> {
        match self.clips.iter().find(|k| animation::matches(new, &k.1)) {
            Some((bytes, _)) => Ok(bytes.clone()),
            None => animation::encode(new),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::animation::{JointTrack, Keyframes, RootMotion};
    use crate::skeleton::{Joint, Trs};
    use glam::{EulerRot, Mat4, Quat, Vec3};

    const JOINTS: usize = 40;
    const KEYS: usize = 90;

    /// How far a nudge goes: units in the last place, or this much
    /// whatever the value.
    #[derive(Clone, Copy)]
    enum Nudge {
        LastPlaces(i32),
        UpTo(f32),
    }

    struct Rng(u64, Nudge);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0 >> 33
        }
        /// `v` moved either way.
        fn nudge(&mut self, v: f32) -> f32 {
            let most = match self.1 {
                Nudge::LastPlaces(n) => n,
                Nudge::UpTo(most) => {
                    return v + most * ((self.next() % 2001) as f32 / 1000.0 - 1.0)
                }
            };
            let by = (self.next() % (2 * most as u64 + 1)) as i32 - most;
            match by {
                0 => v,
                _ if v == 0.0 => by as f32 * f32::EPSILON,
                _ => f32::from_bits(v.to_bits().wrapping_add_signed(by)),
            }
        }
        fn nudge_all<const N: usize>(&mut self, row: &mut [f32; N]) {
            row.iter_mut().for_each(|v| *v = self.nudge(*v));
        }
    }

    /// A chain of joints that bends, sways and walks off, none of it on a
    /// grid.
    fn rig() -> (Skeleton, AnimationClip) {
        let mut world = Mat4::IDENTITY;
        let joints = (0..JOINTS)
            .map(|j| {
                let f = j as f32;
                let rotation =
                    Quat::from_euler(EulerRot::XYZ, 0.13 * f.sin(), 0.07 * f, 0.21 * f.cos());
                // The first is the hip, up where a figure's is.
                let up = if j == 0 { 0.93 } else { 0.0479 };
                let translation = Vec3::new(0.013 * f.cos(), up, 0.009 * f.sin());
                world *= Mat4::from_rotation_translation(rotation, translation);
                Joint {
                    name: None,
                    parent: (j > 0).then(|| j as u16 - 1),
                    inverse_bind_matrix: world.inverse().to_cols_array_2d(),
                    local_rest_transform: Trs {
                        translation: translation.to_array(),
                        rotation: rotation.to_array(),
                        scale: [1.0; 3],
                    },
                }
            })
            .collect::<Vec<_>>();
        let times: Vec<f32> = (0..KEYS).map(|k| k as f32 / 30.0).collect();
        let tracks = joints
            .iter()
            .enumerate()
            .map(|(j, joint)| {
                let rest = joint.local_rest_transform;
                let f = j as f32;
                let turn = |t: f32| {
                    Quat::from_array(rest.rotation)
                        * Quat::from_euler(
                            EulerRot::XYZ,
                            0.4 * (2.1 * t + f).sin(),
                            0.2 * (1.3 * t - f).cos(),
                            0.3 * (3.7 * t).sin(),
                        )
                };
                let place = |t: f32| match j {
                    0 => [0.03 * (5.0 * t).sin(), rest.translation[1], 1.41 * t],
                    _ => rest.translation,
                };
                JointTrack {
                    joint: j as u16,
                    translation: Some(Keyframes {
                        times: times.clone(),
                        values: times.iter().map(|t| place(*t)).collect(),
                    }),
                    rotation: Some(Keyframes {
                        times: times.clone(),
                        values: times.iter().map(|t| turn(*t).to_array()).collect(),
                    }),
                    scale: Some(Keyframes {
                        times: times.clone(),
                        values: vec![[1.0; 3]; KEYS],
                    }),
                }
            })
            .collect();
        let skeleton = Skeleton { joints };
        let mut clip = AnimationClip {
            duration: times[KEYS - 1],
            tracks,
            root_motion: None,
        };
        clip.root_motion = RootMotion::extract(&clip, &skeleton);
        (skeleton, clip)
    }

    /// The rig as another build of the converter might write it.
    fn nudged(
        skeleton: &Skeleton,
        clip: &AnimationClip,
        mut rng: Rng,
    ) -> (Skeleton, AnimationClip) {
        let (mut skeleton, mut clip) = (skeleton.clone(), clip.clone());
        for joint in &mut skeleton.joints {
            // The bottom row is exact in any build.
            for column in &mut joint.inverse_bind_matrix {
                column[..3].iter_mut().for_each(|v| *v = rng.nudge(*v));
            }
            let rest = &mut joint.local_rest_transform;
            rng.nudge_all(&mut rest.translation);
            rng.nudge_all(&mut rest.rotation);
            rng.nudge_all(&mut rest.scale);
        }
        for track in &mut clip.tracks {
            let keys = track.translation.as_mut().unwrap();
            keys.values.iter_mut().for_each(|v| rng.nudge_all(v));
            let keys = track.rotation.as_mut().unwrap();
            keys.values.iter_mut().for_each(|v| rng.nudge_all(v));
            let keys = track.scale.as_mut().unwrap();
            keys.values.iter_mut().for_each(|v| rng.nudge_all(v));
        }
        clip.root_motion = RootMotion::extract(&clip, &skeleton);
        (skeleton, clip)
    }

    fn keep(skeleton: &Skeleton, clip: &AnimationClip) -> (KeptPoses, Vec<u8>, Vec<u8>) {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("weft-kept-{}-{n}", std::process::id()));
        let store = crate::AssetStore::new(&dir);
        let (s, c) = (
            skeleton::encode(skeleton).unwrap(),
            animation::encode(clip).unwrap(),
        );
        store.put(&s).unwrap();
        store.put(&c).unwrap();
        store.put(b"something else").unwrap();
        let kept = KeptPoses::load(&dir).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        (kept, s, c)
    }

    /// A unit or two in the last place anywhere, in every value at once,
    /// gives the same bytes, so the same hash. Rounding alone wouldn't:
    /// some of the values are always beside the middle of a step.
    #[test]
    fn a_reimport_whose_last_bits_differ_stores_the_same_bytes() {
        let (skeleton, clip) = rig();
        let (kept, skeleton_bytes, clip_bytes) = keep(&skeleton, &clip);
        let mut rounded_apart = 0;
        for seed in 1..=100 {
            let (s, c) = nudged(&skeleton, &clip, Rng(seed, Nudge::LastPlaces(2)));
            assert_ne!((&s, &c), (&skeleton, &clip));
            assert!(kept.skeleton(&s).unwrap() == skeleton_bytes, "seed {seed}");
            assert!(kept.clip(&c).unwrap() == clip_bytes, "seed {seed}");
            rounded_apart += usize::from(animation::encode(&c).unwrap() != clip_bytes);
        }
        assert!(rounded_apart > 0, "rounding alone was enough");
        // Blender 5.3.1 moved the hiker's values by up to 1.3e-6, small
        // ones as much as large: half as much again is still the same.
        for seed in 1..=20 {
            let (s, c) = nudged(&skeleton, &clip, Rng(seed, Nudge::UpTo(1.9e-6)));
            assert!(kept.skeleton(&s).unwrap() == skeleton_bytes, "seed {seed}");
            assert!(kept.clip(&c).unwrap() == clip_bytes, "seed {seed}");
        }
    }

    /// A change anyone made is stored: one key of one joint turned by a
    /// hundredth of a degree, a bone a tenth of a millimetre longer, a key
    /// fewer.
    #[test]
    fn a_change_is_stored_as_its_own() {
        let (skeleton, clip) = rig();
        let (kept, skeleton_bytes, clip_bytes) = keep(&skeleton, &clip);

        let mut turned = clip.clone();
        let key = &mut turned.tracks[17].rotation.as_mut().unwrap().values[40];
        *key = (Quat::from_array(*key) * Quat::from_rotation_x(0.01f32.to_radians())).to_array();
        assert!(kept.clip(&turned).unwrap() != clip_bytes);

        let mut shorter = clip.clone();
        let keys = shorter.tracks[3].rotation.as_mut().unwrap();
        keys.times.pop();
        keys.values.pop();
        assert!(kept.clip(&shorter).unwrap() != clip_bytes);

        let mut longer = skeleton.clone();
        longer.joints[9].local_rest_transform.translation[1] += 1e-4;
        assert!(kept.skeleton(&longer).unwrap() != skeleton_bytes);
        // Names are kept too (ADR-0098): the nameless skeleton of an import
        // from before them doesn't stand in for the same one named, nor
        // does another name.
        let mut named = skeleton.clone();
        named.joints[9].name = Some("spine".to_string());
        let named_bytes = kept.skeleton(&named).unwrap();
        assert!(named_bytes != skeleton_bytes);
        assert_eq!(
            skeleton::decode(&named_bytes).unwrap().joints[9].name(),
            Some("spine")
        );
        let (kept_named, _, _) = keep(&named, &clip);
        assert!(kept_named.skeleton(&named).unwrap() == named_bytes);
        named.joints[9].name = Some("chest".to_string());
        assert!(kept_named.skeleton(&named).unwrap() != named_bytes);
        let mut reparented = skeleton.clone();
        reparented.joints[9].parent = Some(2);
        assert!(kept.skeleton(&reparented).unwrap() != skeleton_bytes);
    }

    /// Played from the store, every joint is within 0.2 mm of where the
    /// file has it, at and between keys, to the end of a chain of 40.
    #[test]
    fn a_stored_clip_plays_as_the_file_does() {
        let (skeleton, clip) = rig();
        let stored_skeleton = skeleton::decode(&skeleton::encode(&skeleton).unwrap()).unwrap();
        let stored = animation::decode(&animation::encode(&clip).unwrap()).unwrap();
        // Where the skin's vertices at each joint go: pose · inverse bind,
        // of the point the joint is at when bound.
        let pose = |s: &Skeleton, c: &AnimationClip, t: f32| -> Vec<Vec3> {
            let mut world = Mat4::IDENTITY;
            s.joints
                .iter()
                .zip(&c.tracks)
                .zip(&skeleton.joints)
                .map(|((joint, track), file)| {
                    world *= Mat4::from_scale_rotation_translation(
                        track.scale.as_ref().unwrap().sample(t),
                        track.rotation.as_ref().unwrap().sample(t),
                        track.translation.as_ref().unwrap().sample(t),
                    );
                    let bound = Mat4::from_cols_array_2d(&file.inverse_bind_matrix)
                        .inverse()
                        .w_axis
                        .truncate();
                    let bind = Mat4::from_cols_array_2d(&joint.inverse_bind_matrix);
                    (world * bind).transform_point3(bound)
                })
                .collect()
        };
        let mut worst = 0f32;
        for i in 0..400 {
            let t = i as f32 * clip.duration / 399.0;
            let (file, store) = (
                pose(&skeleton, &clip, t),
                pose(&stored_skeleton, &stored, t),
            );
            for (a, b) in file.iter().zip(&store) {
                worst = worst.max(a.distance(*b));
            }
            let (a, b) = (
                clip.root_motion.as_ref().unwrap().sample(t),
                stored.root_motion.as_ref().unwrap().sample(t),
            );
            assert!((a.x - b.x).hypot(a.z - b.z) < 5e-5 && (a.yaw - b.yaw).abs() < 1e-5);
        }
        println!("worst {} mm", worst * 1000.0);
        assert!(worst < 2e-4, "{} mm", worst * 1000.0);
    }

    #[test]
    fn a_store_that_isnt_there_fails() {
        let Err(err) = KeptPoses::load(Path::new("no/such/store")) else {
            panic!("it loaded");
        };
        assert_eq!(err.code(), "ASSET_IO_ERROR");
    }
}
