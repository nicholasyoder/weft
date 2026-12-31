//! Switching clips (ADR-0061): writing `Animator.clip` cuts to the new
//! clip, or with `fade` crossfades from the pose the old one was in, which
//! keeps playing underneath until the fade ends. Deterministic, like the
//! rest of `animation_step`: the fade's state is on the component.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use engine_anim::{animation_step, sampling, Animator};
use engine_assets::animation::{self, AnimationClip, JointTrack, Keyframes};
use engine_assets::skeleton::{self, Joint, Skeleton, Trs};
use engine_assets::AssetStore;
use engine_core::sim::Sim;
use engine_core::{AssetsDir, JointPalette};
use glam::{Mat4, Quat};

const DT: f32 = 1.0 / 60.0;

fn identity() -> [[f32; 4]; 4] {
    Mat4::IDENTITY.to_cols_array_2d()
}

/// One joint, its rotation about Z keyframed from 0 to `to` radians over a
/// second.
fn clip(to: f32) -> AnimationClip {
    AnimationClip {
        duration: 1.0,
        tracks: vec![JointTrack {
            joint: 0,
            translation: None,
            rotation: Some(Keyframes {
                times: vec![0.0, 1.0],
                values: vec![
                    Quat::IDENTITY.to_array(),
                    Quat::from_rotation_z(to).to_array(),
                ],
            }),
            scale: None,
        }],
        root_motion: None,
    }
}

struct Fixture {
    sim: Sim,
    entity: hecs::Entity,
    skeleton: Skeleton,
    slow: AnimationClip,
    fast: AnimationClip,
    dir: PathBuf,
}

fn fixture(fade: f32) -> Fixture {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "engine-anim-crossfade-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let store = AssetStore::new(&dir);
    let skeleton = Skeleton {
        joints: vec![Joint {
            name: None,
            parent: None,
            inverse_bind_matrix: identity(),
            local_rest_transform: Trs {
                translation: [0.0; 3],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0; 3],
            },
        }],
    };
    let (slow, fast) = (clip(0.5), clip(1.5));
    let skeleton_hash = store.put(&skeleton::encode(&skeleton).unwrap()).unwrap();
    // The clips as they're stored, rounded (ADR-0097).
    let [(slow, slow_hash), (fast, fast_hash)] = [slow, fast].map(|clip| {
        let bytes = animation::encode(&clip).unwrap();
        (
            animation::decode(&bytes).unwrap(),
            store.put(&bytes).unwrap(),
        )
    });

    let mut sim = Sim::new(1, DT);
    sim.resources.insert(AssetsDir(dir.clone()));
    sim.scheduler_mut().add_system("animation", animation_step);
    let clips = [("slow", slow_hash), ("fast", fast_hash)]
        .map(|(name, hash)| (name.to_string(), hash))
        .into();
    let entity = sim.world.spawn((Animator {
        fade,
        ..Animator::new(skeleton_hash, clips, "slow")
    },));
    Fixture {
        sim,
        entity,
        skeleton,
        slow,
        fast,
        dir,
    }
}

impl Fixture {
    fn palette(&self) -> Vec<Mat4> {
        self.sim
            .world
            .get::<&JointPalette>(self.entity)
            .unwrap()
            .matrices
            .iter()
            .map(Mat4::from_cols_array_2d)
            .collect()
    }

    fn animator(&self) -> Animator {
        (*self.sim.world.get::<&Animator>(self.entity).unwrap()).clone()
    }

    fn switch_to_fast(&mut self) {
        let mut animator = self.sim.world.get::<&mut Animator>(self.entity).unwrap();
        animator.clip = "fast".to_string();
        animator.time = 0.0;
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

#[test]
fn without_a_fade_a_new_clip_cuts_in() {
    let mut f = fixture(0.0);
    f.sim.run(30).unwrap();
    f.switch_to_fast();
    f.sim.step().unwrap();
    assert_eq!(f.palette(), sampling::sample(&f.skeleton, &f.fast, DT));
    assert!(f.animator().fading.is_none());
}

#[test]
fn a_fade_starts_from_the_old_clips_pose_and_ends_on_the_new_one() {
    let mut f = fixture(0.25);
    f.sim.run(30).unwrap();
    let before = f.animator().sampled.unwrap();
    assert_eq!(before.time, f.animator().time);
    f.switch_to_fast();

    // The first tick of the fade: the old clip one tick on, barely mixed.
    f.sim.step().unwrap();
    let fading = f.animator().fading.expect("a fade");
    assert_eq!(fading.clip, before.clip);
    assert_eq!(fading.time, before.time + DT);
    assert_eq!(fading.elapsed, DT);
    let t: f32 = DT / 0.25;
    let weight = t * t * (3.0 - 2.0 * t);
    assert_eq!(
        f.palette(),
        sampling::sample_blend(&f.skeleton, (&f.slow, fading.time), (&f.fast, DT), weight)
    );

    // Halfway, the joint is between the two clips' angles.
    f.sim.run(7).unwrap();
    let angle = |m: Mat4| m.to_scale_rotation_translation().1.to_axis_angle().1;
    let mid = angle(f.palette()[0]);
    let time = f.animator().time;
    let old = angle(sampling::sample(&f.skeleton, &f.slow, f.animator().fading.unwrap().time)[0]);
    let new = angle(sampling::sample(&f.skeleton, &f.fast, time)[0]);
    assert!(
        old.min(new) + 0.01 < mid && mid < old.max(new) - 0.01,
        "{mid} isn't between {old} and {new}"
    );

    // After `fade` seconds it's the new clip alone, and the fade is gone.
    f.sim.run(8).unwrap();
    assert!(f.animator().fading.is_none());
    let time = f.animator().time;
    assert_eq!(f.palette(), sampling::sample(&f.skeleton, &f.fast, time));
}

#[test]
fn a_fade_is_deterministic() {
    let run = || {
        let mut f = fixture(0.2);
        f.sim.run(20).unwrap();
        f.switch_to_fast();
        let mut palettes = Vec::new();
        for _ in 0..15 {
            f.sim.step().unwrap();
            palettes.push(f.palette());
        }
        palettes
    };
    assert_eq!(run(), run());
}

#[test]
fn the_same_clip_written_again_doesnt_fade() {
    let mut f = fixture(0.25);
    f.sim.run(10).unwrap();
    let clip = f.animator().clip;
    f.sim.world.get::<&mut Animator>(f.entity).unwrap().clip = clip;
    f.sim.step().unwrap();
    assert!(f.animator().fading.is_none());
}
