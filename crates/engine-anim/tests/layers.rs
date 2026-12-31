//! Animation layers (ADR-0099), in a world built in Rust: a clip of its own
//! over the animator's, on the figure or below one joint, replacing the
//! pose or added to it. Without layers, or with none of one showing, the
//! pose is bit for bit the clip's alone; and a layer never moves the
//! figure over the ground.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use engine_anim::{
    animation_step, AnimationLayer, Animator, LayerMode, RootMotion, RootMotionMode,
};
use engine_assets::animation::{self, AnimationClip, JointTrack, Keyframes};
use engine_assets::skeleton::{self, Joint, Skeleton, Trs};
use engine_assets::AssetStore;
use engine_core::scheduler::SystemError;
use engine_core::sim::Sim;
use engine_core::{AssetsDir, JointPalette, SceneName, Transform};
use glam::{Mat4, Quat, Vec3};

const DT: f32 = 1.0 / 60.0;
/// Joints: `root` carries the ground motion; `spine` and `leg` hang from
/// `hip`, `arm` from `spine`.
const NAMES: [&str; 5] = ["root", "hip", "spine", "arm", "leg"];
const PARENTS: [Option<u16>; 5] = [None, Some(0), Some(1), Some(2), Some(1)];
const HIP: usize = 1;
const SPINE: usize = 2;
const ARM: usize = 3;
const LEG: usize = 4;

/// A second-long clip: each joint named turns about Z from its first angle
/// to its second, and the root walks `ahead` metres along z.
fn clip(turns: &[(usize, f32, f32)], ahead: f32) -> AnimationClip {
    let times = vec![0.0, 1.0];
    let mut tracks = vec![JointTrack {
        joint: 0,
        translation: Some(Keyframes {
            times: times.clone(),
            values: vec![[0.0; 3], [0.0, 0.0, ahead]],
        }),
        rotation: None,
        scale: None,
    }];
    tracks.extend(turns.iter().map(|&(joint, from, to)| {
        JointTrack {
            joint: joint as u16,
            translation: None,
            rotation: Some(Keyframes {
                times: times.clone(),
                values: [from, to]
                    .map(|a| Quat::from_rotation_z(a).to_array())
                    .to_vec(),
            }),
            scale: None,
        }
    }));
    AnimationClip {
        duration: 1.0,
        tracks,
        root_motion: None,
    }
}

struct Rig {
    sim: Sim,
    entity: hecs::Entity,
    dir: PathBuf,
}

/// The rig playing `walk` with `layers` over it.
fn rig(mode: RootMotionMode, layers: Vec<AnimationLayer>) -> Rig {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("engine-anim-layers-{}-{n}", std::process::id()));
    let store = AssetStore::new(&dir);
    let joints = NAMES.iter().zip(PARENTS).map(|(name, parent)| Joint {
        name: Some(name.to_string()),
        parent,
        inverse_bind_matrix: Mat4::IDENTITY.to_cols_array_2d(),
        local_rest_transform: Trs {
            translation: [0.0, if parent.is_some() { 0.5 } else { 0.0 }, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
        },
    });
    let skeleton = Skeleton {
        joints: joints.collect(),
    };
    let clips = [
        (
            "walk",
            clip(&[(HIP, 0.1, 0.3), (SPINE, 0.2, 0.4), (LEG, -0.5, 0.5)], 1.5),
        ),
        // Starts away from the rest pose, and walks off by itself.
        (
            "wave",
            clip(
                &[
                    (HIP, 0.7, 0.9),
                    (SPINE, 0.3, 0.8),
                    (ARM, 1.0, 1.6),
                    (LEG, 0.0, 1.0),
                ],
                9.0,
            ),
        ),
        ("nod", clip(&[(SPINE, 0.0, -0.4)], 0.0)),
    ];
    let clips = clips.map(|(name, mut clip)| {
        clip.root_motion = animation::RootMotion::extract(&clip, &skeleton);
        let hash = store.put(&animation::encode(&clip).unwrap()).unwrap();
        (name.to_string(), hash)
    });
    let skeleton = store.put(&skeleton::encode(&skeleton).unwrap()).unwrap();
    let mut sim = Sim::new(1, DT);
    sim.resources.insert(AssetsDir(dir.clone()));
    sim.scheduler_mut().add_system("animation", animation_step);
    let entity = sim.world.spawn((
        SceneName("figure".into()),
        Transform::default(),
        Animator {
            root_motion: mode,
            layers,
            ..Animator::new(skeleton, clips.into(), "walk")
        },
    ));
    Rig { sim, entity, dir }
}

impl Rig {
    fn after(mut self, ticks: u64) -> Self {
        self.sim.run(ticks).unwrap();
        self
    }
    fn palette(&self) -> JointPalette {
        JointPalette::clone(&self.sim.world.get::<&JointPalette>(self.entity).unwrap())
    }
    /// Each joint's own angle about Z, in its parent.
    fn angles(&self) -> [f32; 5] {
        let model = self.palette().matrices;
        let q = |i: usize| {
            Mat4::from_cols_array_2d(&model[i])
                .to_scale_rotation_translation()
                .1
        };
        std::array::from_fn(|i| {
            let parent = PARENTS[i].map_or(Quat::IDENTITY, |p| q(p as usize));
            let local = parent.inverse() * q(i);
            2.0 * local.z.atan2(local.w)
        })
    }
    fn animator(&self) -> hecs::RefMut<'_, Animator> {
        self.sim.world.get::<&mut Animator>(self.entity).unwrap()
    }
    fn fails(mut self) -> SystemError {
        let (system, error) = self.sim.step().unwrap_err();
        assert_eq!(system, "animation");
        assert_eq!(error.entity.as_deref(), Some("figure"));
        error
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

fn layer(clip: &str, mode: LayerMode, joint: Option<&str>, weight: f32) -> AnimationLayer {
    AnimationLayer {
        joint: joint.map(str::to_string),
        weight,
        ..AnimationLayer::new(clip, mode)
    }
}

fn near(got: [f32; 5], want: [f32; 5]) {
    let close = got.iter().zip(want).all(|(g, w)| (g - w).abs() < 2e-3);
    assert!(close, "{got:?}, not {want:?}");
}

const MODES: [RootMotionMode; 3] = [
    RootMotionMode::Off,
    RootMotionMode::Transform,
    RootMotionMode::Controller,
];

/// Half a second in, `walk` has hip 0.2, spine 0.3, leg 0; `wave` hip 0.8,
/// spine 0.55, arm 1.3, leg 0.5, having gone 0.1, 0.25, 0.3 and 0.5.
#[test]
fn a_layer_replaces_or_adds_below_its_joint_by_its_weight() {
    use LayerMode::{Additive, Replace};
    for mode in MODES {
        let at = |l: AnimationLayer| rig(mode, vec![l]).after(30).angles();
        near(
            rig(mode, vec![]).after(30).angles(),
            [0.0, 0.2, 0.3, 0.0, 0.0],
        );
        near(
            at(layer("wave", Replace, None, 1.0)),
            [0.0, 0.8, 0.55, 1.3, 0.5],
        );
        near(
            at(layer("wave", Replace, Some("spine"), 1.0)),
            [0.0, 0.2, 0.55, 1.3, 0.0],
        );
        near(
            at(layer("wave", Replace, Some("arm"), 1.0)),
            [0.0, 0.2, 0.3, 1.3, 0.0],
        );
        near(
            at(layer("wave", Additive, None, 1.0)),
            [0.0, 0.3, 0.55, 0.3, 0.5],
        );
        near(
            at(layer("wave", Additive, Some("spine"), 1.0)),
            [0.0, 0.2, 0.55, 0.3, 0.0],
        );
        near(
            at(layer("wave", Additive, Some("spine"), 0.5)),
            [0.0, 0.2, 0.425, 0.15, 0.0],
        );
        // A quaternion lerp at half is the half angle.
        near(
            at(layer("wave", Replace, Some("spine"), 0.5)),
            [0.0, 0.2, 0.425, 0.65, 0.0],
        );
    }
}

/// Later layers go over earlier ones: replaced last, an addition is gone.
#[test]
fn layers_go_on_in_order() {
    let nod = || layer("nod", LayerMode::Additive, None, 1.0);
    let wave = || layer("wave", LayerMode::Replace, Some("spine"), 1.0);
    let angles = |layers| rig(RootMotionMode::Off, layers).after(30).angles();
    near(angles(vec![wave(), nod()]), [0.0, 0.2, 0.35, 1.3, 0.0]);
    near(angles(vec![nod(), wave()]), [0.0, 0.2, 0.55, 1.3, 0.0]);
}

/// A layer none of which shows leaves every bit of the pose alone, and an
/// additive one on its first frame all of it but rounding.
#[test]
fn none_of_a_layer_changes_nothing() {
    for mode in MODES {
        let plain = rig(mode, vec![]).after(37).palette();
        for kind in [LayerMode::Replace, LayerMode::Additive] {
            let silent = rig(mode, vec![layer("wave", kind, None, 0.0)]).after(37);
            assert_eq!(silent.palette(), plain);
            assert!(
                silent.animator().layers[0].time > 0.0,
                "its clock still runs"
            );
        }
        let held = AnimationLayer {
            speed: 0.0,
            ..layer("wave", LayerMode::Additive, None, 1.0)
        };
        let (held, plain) = (rig(mode, vec![held]).after(37), rig(mode, vec![]).after(37));
        near(held.angles(), plain.angles());
    }
}

/// The root joint, the ground motion and what moves by it are bit for bit
/// what they are without the layer, though its clip walks 9 m a second.
#[test]
fn a_layer_adds_no_root_motion() {
    for mode in MODES {
        for kind in [LayerMode::Replace, LayerMode::Additive] {
            let plain = rig(mode, vec![]).after(90);
            let layered = rig(mode, vec![layer("wave", kind, None, 1.0)]).after(90);
            let get = |r: &Rig| {
                let motion = r.sim.world.get::<&RootMotion>(r.entity).ok().map(|m| *m);
                let at = *r.sim.world.get::<&Transform>(r.entity).unwrap();
                (motion, at, r.palette().matrices[0])
            };
            assert_eq!(get(&plain), get(&layered));
            assert_ne!(plain.palette(), layered.palette());
        }
    }
}

/// `fade` takes the weight there over time, and a new clip in over the old.
#[test]
fn weights_and_clips_fade() {
    let faded = AnimationLayer {
        fade: 0.5,
        shown: Some(0.0),
        ..layer("wave", LayerMode::Replace, Some("arm"), 1.0)
    };
    let mut r = rig(RootMotionMode::Off, vec![faded]).after(15);
    let shown = r.animator().layers[0].shown.unwrap();
    assert!((shown - 0.5).abs() < 1e-5, "{shown}");
    r.sim.run(20).unwrap();
    assert_eq!(r.animator().layers[0].shown, Some(1.0));
    r.animator().layers[0].weight = 0.25;
    r.sim.run(15).unwrap();
    let shown = r.animator().layers[0].shown.unwrap();
    assert!((shown - 0.5).abs() < 1e-5, "{shown}");
    r.sim.run(60).unwrap();
    assert_eq!(r.animator().layers[0].shown, Some(0.25));

    // From the wave to the nod, which leaves the arm at rest: no jump.
    r.animator().layers[0].weight = 1.0;
    r.sim.run(60).unwrap();
    r.animator().layers[0].speed = 0.0;
    r.sim.step().unwrap();
    let held = r.angles()[ARM];
    r.animator().layers[0].clip = "nod".into();
    let mut last = held;
    for tick in 1..=30 {
        r.sim.step().unwrap();
        let now = r.angles()[ARM];
        assert!(
            now <= last + 1e-4 && last - now < 0.1,
            "tick {tick}: {last} to {now}"
        );
        assert_eq!(
            r.animator().layers[0].fading.is_some(),
            tick < 30,
            "tick {tick}"
        );
        last = now;
    }
    assert!(held > 0.9 && last.abs() < 1e-4, "{held} to {last}");
}

/// A pause holds the clip's last frame before it goes round again; a clip
/// that doesn't loop holds it for good; the animator's own speed isn't the
/// layer's, but stopping it stops both.
#[test]
fn a_layer_keeps_its_own_time() {
    let base = layer("wave", LayerMode::Replace, Some("arm"), 1.0);
    let paused = AnimationLayer {
        pause: 0.5,
        ..base.clone()
    };
    let mut r = rig(RootMotionMode::Off, vec![paused]);
    r.animator().speed = 0.0;
    for (ticks, want) in [(30, 1.3), (30, 1.6), (25, 1.6), (35, 1.3)] {
        r.sim.run(ticks).unwrap();
        let arm = r.angles()[ARM];
        assert!((arm - want).abs() < 2e-3, "{arm}, not {want}");
    }
    r.animator().playing = false;
    r.sim.run(20).unwrap();
    assert!((r.angles()[ARM] - 1.3).abs() < 2e-3);

    let once = AnimationLayer {
        looping: false,
        ..base
    };
    let r = rig(RootMotionMode::Off, vec![once]).after(200);
    assert!((r.angles()[ARM] - 1.6).abs() < 2e-3);
}

#[test]
fn a_bad_layer_fails_the_tick_naming_the_figure() {
    let ok = || layer("wave", LayerMode::Additive, None, 1.0);
    let cases = [
        (
            AnimationLayer {
                clip: "run".into(),
                ..ok()
            },
            "ANIMATION_UNKNOWN_CLIP",
            "'run'",
        ),
        (
            layer("wave", LayerMode::Replace, Some("tail"), 1.0),
            "ANIMATION_UNKNOWN_JOINT",
            "(joints: root, hip, spine, arm, leg)",
        ),
        (
            layer("wave", LayerMode::Replace, None, 1.5),
            "ANIMATION_INVALID_LAYER",
            "weight",
        ),
        (
            layer("wave", LayerMode::Replace, None, f32::NAN),
            "ANIMATION_INVALID_LAYER",
            "weight",
        ),
        (
            AnimationLayer { fade: -1.0, ..ok() },
            "ANIMATION_INVALID_LAYER",
            "fade",
        ),
        (
            AnimationLayer {
                pause: f32::INFINITY,
                ..ok()
            },
            "ANIMATION_INVALID_LAYER",
            "pause",
        ),
        (
            AnimationLayer {
                speed: f32::NAN,
                ..ok()
            },
            "ANIMATION_INVALID_LAYER",
            "speed",
        ),
    ];
    for (bad, code, needle) in cases {
        let error = rig(RootMotionMode::Off, vec![ok(), bad]).fails();
        assert_eq!(error.code, code, "{}", error.message);
        assert!(error.message.contains("layers[1]"), "{}", error.message);
        assert!(error.message.contains(needle), "{}", error.message);
    }
}

#[test]
fn layers_round_trip_and_are_checked_at_load() {
    let load = |layers: &str| {
        serde_json::from_str::<Animator>(&format!(
            r#"{{"skeleton": "s", "clips": {{"walk": "w"}}, "clip": "walk", "layers": [{layers}]}}"#
        ))
        .map_err(|e| e.to_string())
    };
    let a = load(r#"{"clip": "walk", "mode": "additive", "joint": "Bip01 Spine1"}"#).unwrap();
    let want = layer("walk", LayerMode::Additive, Some("Bip01 Spine1"), 1.0);
    assert_eq!(a.layers, [want]);
    let dumped = serde_json::to_string(&a).unwrap();
    assert_eq!(serde_json::from_str::<Animator>(&dumped).unwrap(), a);
    // Without any it's dumped as it was before there were layers.
    let none = serde_json::to_string(&load("").unwrap()).unwrap();
    assert!(!none.contains("layers"), "{none}");
    for (json, needle) in [
        (
            r#"{"clip": "run"}"#,
            "layers[0]: the Animator has no clip named 'run'",
        ),
        (r#"{"mode": "additive"}"#, "clip"),
        (r#"{"clip": "walk", "mode": "over"}"#, "over"),
        (
            r#"{"clip": "walk", "weight": 2}"#,
            "weight must be from 0 to 1",
        ),
        (
            r#"{"clip": "walk", "shown": -1}"#,
            "shown must be from 0 to 1",
        ),
        (r#"{"clip": "walk", "fade": -1}"#, "fade"),
        (r#"{"clip": "walk", "pause": -1}"#, "pause"),
        (r#"{"clip": "walk", "joint": ""}"#, "joint is empty"),
        (r#"{"clip": "walk", "mask": "x"}"#, "mask"),
        (
            r#"{"clip": "walk", "fading": {"clip": "x", "time": 0, "elapsed": 0}}"#,
            "'x'",
        ),
    ] {
        let err = load(json).unwrap_err();
        assert!(err.contains(needle), "{json}: {err}");
    }
}

/// A layer that replaces has its whole clip, the joints it has no tracks for
/// included: they are at rest.
#[test]
fn a_joint_the_layers_clip_leaves_alone_is_at_rest() {
    let r = rig(
        RootMotionMode::Off,
        vec![layer("nod", LayerMode::Replace, None, 1.0)],
    )
    .after(30);
    near(r.angles(), [0.0, 0.0, -0.2, 0.0, 0.0]);
    let model = r.palette().matrices;
    let hip = Vec3::from_slice(&model[HIP][3][..3]) - Vec3::from_slice(&model[0][3][..3]);
    assert!(hip.distance(Vec3::Y * 0.5) < 1e-5, "{hip}");
}
