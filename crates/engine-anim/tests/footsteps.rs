//! Footsteps (ADR-0101) over a pose and events put there by hand: which
//! sound, where, how loud, and when there's none.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use engine_anim::{
    footsteps_step, AnimationEvents, Animator, FiredEvent, FootIk, Footstep, Footsteps,
};
use engine_assets::skeleton::{self, Joint, Skeleton, Trs};
use engine_assets::{AssetStore, Heightmap};
use engine_core::sim::Sim;
use engine_core::Transform;
use engine_core::{AssetsDir, JointPalette, SceneName, SoundEvent, SoundEventQueue, Terrain};
use glam::{Mat4, Vec3};

const DT: f32 = 1.0 / 60.0;

struct Rig {
    sim: Sim,
    entity: hecs::Entity,
    dir: PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn steps() -> Footsteps {
    serde_json::from_value(serde_json::json!({
        "feet": { "down_left": "l", "down_right": "r" },
        "surfaces": { "grass": ["g1", "g2", "g3"], "soil": ["s1"], "wood": ["w1", "w2"] },
        "default": "wood",
        "pace": [1.0, 3.0],
        "volume": [0.2, 0.6],
        "pitch": [0.9, 1.1],
        "landing": 2.0,
    }))
    .unwrap()
}

/// A figure 2 m up a level terrain at 2 m that is grass for x > 0 and soil
/// for x < 0; its left foot is 0.5 m to -x of it, its right to +x, both at
/// its own height.
fn rig(seed: u64, steps: Footsteps) -> Rig {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("engine-anim-steps-{}-{n}", std::process::id()));
    let store = AssetStore::new(&dir);
    let joint = |name: &str, x: f32| Joint {
        name: Some(name.to_string()),
        parent: None,
        inverse_bind_matrix: Mat4::from_translation(Vec3::new(-x, 0.0, 0.0)).to_cols_array_2d(),
        local_rest_transform: Trs {
            translation: [x, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
        },
    };
    let skeleton = Skeleton {
        joints: vec![joint("l", -0.5), joint("r", 0.5)],
    };
    let skeleton = store.put(&skeleton::encode(&skeleton).unwrap()).unwrap();
    let image = |side: u32, value: fn(u32) -> u16| {
        let samples = (0..side * side).map(|i| value(i % side)).collect();
        let map = Heightmap {
            width: side,
            depth: side,
            samples,
        };
        store.put(&map.encode_png().unwrap()).unwrap()
    };
    let terrain: Terrain = serde_json::from_value(serde_json::json!({
        "heightmap": image(2, |_| 0),
        "size": [64.0, 64.0],
        "height_range": [2.0, 3.0],
        "layers": [
            { "surface": "soil" },
            { "surface": "grass", "mask": image(256, |c| if c >= 128 { 65535 } else { 0 }) },
        ],
    }))
    .unwrap();
    let mut sim = Sim::new(seed, DT);
    sim.resources.insert(AssetsDir(dir.clone()));
    sim.scheduler_mut().add_system("footsteps", footsteps_step);
    sim.world.spawn((terrain, Transform::default()));
    let entity = sim.world.spawn((
        SceneName("figure".into()),
        Transform::from_position(Vec3::new(0.0, 2.0, 0.0)),
        Animator::new(
            skeleton,
            BTreeMap::from([("walk".to_string(), String::new())]),
            "walk",
        ),
        JointPalette {
            matrices: vec![Mat4::IDENTITY.to_cols_array_2d(); 2],
        },
        AnimationEvents::default(),
        steps,
    ));
    Rig { sim, entity, dir }
}

impl Rig {
    /// Steps a tick `names` fired in, and gives what it sounded.
    fn tick(&mut self, names: &[&str]) -> Vec<SoundEvent> {
        self.sim
            .world
            .get::<&mut AnimationEvents>(self.entity)
            .unwrap()
            .fired = names
            .iter()
            .map(|name| FiredEvent {
                name: name.to_string(),
                clip: "walk".into(),
                weight: 1.0,
            })
            .collect();
        self.sim.step().unwrap();
        self.sim
            .resources
            .get_mut::<SoundEventQueue>()
            .map(|q| std::mem::take(&mut q.0))
            .unwrap_or_default()
    }

    fn move_to(&mut self, at: Vec3) {
        self.sim
            .world
            .get::<&mut Transform>(self.entity)
            .unwrap()
            .position = at;
    }

    fn steps(&self) -> Footsteps {
        let steps = self.sim.world.get::<&Footsteps>(self.entity).unwrap();
        (*steps).clone()
    }
}

#[test]
fn a_step_sounds_once_at_its_foot_of_the_ground_under_it() {
    let mut rig = rig(1, steps());
    assert!(rig.tick(&[]).is_empty());
    assert!(rig.tick(&["clap"]).is_empty());
    for (event, x, clips) in [
        ("down_left", -0.5, &["s1"][..]),
        ("down_right", 0.5, &["g1", "g2", "g3"]),
    ] {
        let heard = rig.tick(&[event]);
        let [sound] = heard.as_slice() else {
            panic!("{event}: {heard:?}")
        };
        assert_eq!(sound.entity, rig.entity);
        let at = sound.position.unwrap();
        assert!(at.distance(Vec3::new(x, 2.0, 0.0)) < 1e-5, "{at}");
        assert!(clips.contains(&sound.clip.as_str()), "{sound:?}");
        let Footstep {
            event: last, clip, ..
        } = rig.steps().last.unwrap();
        assert_eq!((last.as_str(), &clip), (event, &sound.clip));
        assert!(rig.tick(&[]).is_empty(), "heard twice");
    }
    assert_eq!(rig.tick(&["down_left", "down_right"]).len(), 2);
}

/// On something over the terrain, off its edge, or on a surface it has no
/// sounds for, it's the default's.
#[test]
fn what_isnt_a_known_ground_sounds_as_the_default() {
    let mut on_a_rock = rig(1, steps());
    on_a_rock.move_to(Vec3::new(0.0, 2.5, 0.0));
    assert!(on_a_rock.tick(&["down_left"])[0].clip.starts_with('w'));
    on_a_rock.move_to(Vec3::new(0.0, 2.2, 0.0));
    assert_eq!(on_a_rock.tick(&["down_left"])[0].clip, "s1");
    on_a_rock.move_to(Vec3::new(500.0, 2.0, 0.0));
    assert!(on_a_rock.tick(&["down_left"])[0].clip.starts_with('w'));

    let mut unknown = steps();
    unknown.surfaces.remove("soil");
    let mut unknown = rig(1, unknown);
    assert!(unknown.tick(&["down_left"])[0].clip.starts_with('w'));
}

#[test]
fn a_step_on_a_tagged_collider_hears_its_surface() {
    use engine_physics::{
        physics_step, physics_sync, BodyType, Collider, ColliderShape, RigidBody,
    };

    let mut s = steps();
    s.surfaces.insert("metal".into(), vec!["m1".into()]);
    let mut rig = rig(1, s);
    rig.sim
        .scheduler_mut()
        .add_tick_start("physics", physics_sync)
        .add_system("physics", physics_step);
    // A metal platform sitting 0.4 m above the y=2.0 terrain.
    rig.sim.world.spawn((
        Transform::from_position(Vec3::new(0.0, 2.35, 0.0)),
        RigidBody {
            body_type: BodyType::Fixed,
            linear_damping: 0.0,
            angular_damping: 0.0,
        },
        Collider::new(ColliderShape::Box {
            half_extents: Vec3::new(2.0, 0.05, 2.0),
        })
        .with_surface("metal"),
    ));
    rig.move_to(Vec3::new(0.0, 2.4, 0.0));
    let heard = rig.tick(&["down_left"]);
    assert_eq!(heard.len(), 1);
    assert_eq!(heard[0].clip, "m1");
    assert_eq!(rig.steps().last.unwrap().surface, "metal");
}

#[test]
fn a_surfaces_clips_all_play_and_never_one_twice_running() {
    let mut rig = rig(3, steps());
    let heard: Vec<String> = (0..200)
        .map(|_| rig.tick(&["down_right"])[0].clip.clone())
        .collect();
    assert!(heard.windows(2).all(|w| w[0] != w[1]));
    for clip in ["g1", "g2", "g3"] {
        let n = heard.iter().filter(|c| *c == clip).count();
        assert!((45..90).contains(&n), "{clip} {n} times of 200");
    }
}

/// Volume and pitch go from the first to the second over `pace`, clamped,
/// and stray by at most `vary` of that.
#[test]
fn faster_is_louder_and_quicker_and_each_step_differs() {
    let walk = |vary: [f32; 2], speed: f32| {
        let mut rig = rig(5, Footsteps { vary, ..steps() });
        for i in 1..=180 {
            rig.move_to(Vec3::new(0.0, 2.0, i as f32 * speed * DT));
            rig.tick(&[]);
        }
        assert!((rig.steps().speed - speed).abs() < 0.02, "{speed}");
        let mut heard = vec![];
        for i in 181..=260 {
            rig.move_to(Vec3::new(0.0, 2.0, i as f32 * speed * DT));
            heard.extend(rig.tick(&["down_right"]));
        }
        heard
    };
    for (speed, volume, pitch) in [(0.5, 0.2, 0.9), (2.0, 0.4, 1.0), (5.0, 0.6, 1.1)] {
        for sound in walk([0.0; 2], speed) {
            assert!((sound.volume - volume).abs() < 0.005, "{sound:?}");
            assert!((sound.speed - pitch).abs() < 0.005, "{sound:?}");
        }
    }
    let heard = walk([0.2, 0.05], 2.0);
    let range = |of: fn(&SoundEvent) -> f32| {
        heard
            .iter()
            .map(of)
            .fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(v), b.max(v)))
    };
    let ((quiet, loud), (low, high)) = (range(|s| s.volume), range(|s| s.speed));
    assert!((0.315..0.35).contains(&quiet) && (0.45..0.485).contains(&loud));
    assert!((0.945..0.965).contains(&low) && (1.035..1.055).contains(&high));
}

/// In the air no foot is heard. Coming down is one sound between the feet,
/// `landing` times as loud, the clip's own steps right after it part of
/// it; a hop too short to be one lands as ordinary steps do.
#[test]
fn a_landing_is_one_sound_and_the_air_none() {
    let mut rig = rig(1, steps());
    let ik: FootIk = serde_json::from_value(serde_json::json!({ "pelvis": 0, "legs": [{
            "hip": 0, "knee": 1, "ankle": 2
        }] }))
    .unwrap();
    rig.sim.world.insert_one(rig.entity, ik).unwrap();
    let fly = |rig: &mut Rig, ticks: usize| {
        let entity = rig.entity;
        let set = |rig: &mut Rig, up| {
            let mut ik = rig.sim.world.get::<&mut FootIk>(entity).unwrap();
            ik.airborne = up;
        };
        set(rig, true);
        for _ in 0..ticks {
            assert!(rig.tick(&["down_left"]).is_empty());
        }
        set(rig, false);
        rig.tick(&["down_left"])
    };
    let landed = fly(&mut rig, 20);
    assert_eq!(landed.len(), 1, "{landed:?}");
    assert!((landed[0].volume - 0.4).abs() < 1e-5, "{landed:?}");
    assert!(landed[0].position.unwrap().distance(Vec3::Y * 2.0) < 1e-5);
    assert_eq!(rig.steps().last.unwrap().event, "landing");
    for _ in 0..8 {
        assert!(rig.tick(&["down_right"]).is_empty());
    }
    for _ in 0..3 {
        rig.tick(&[]);
    }
    assert_eq!(rig.tick(&["down_right"]).len(), 1);

    let hop = fly(&mut rig, 5);
    assert_eq!(hop.len(), 1);
    assert_eq!(rig.steps().last.unwrap().event, "down_left");
}

#[test]
fn a_seed_gives_the_same_steps_and_another_others() {
    let run = |seed| {
        let mut rig = rig(
            seed,
            Footsteps {
                vary: [0.2, 0.05],
                ..steps()
            },
        );
        (0..40)
            .flat_map(|_| rig.tick(&["down_left", "down_right"]))
            .map(|s| (s.clip, s.volume.to_bits(), s.speed.to_bits()))
            .collect::<Vec<_>>()
    };
    assert_eq!(run(7), run(7));
    assert_ne!(run(7), run(8));
}

#[test]
fn bad_footsteps_fail_naming_the_figure() {
    type Edit = fn(&mut Footsteps);
    let cases: [(Edit, &str); 9] = [
        (|f| f.feet.clear(), "feet is empty"),
        (
            |f| f.surfaces.get_mut("soil").unwrap().clear(),
            "soil has no clips",
        ),
        (|f| f.default = "mud".into(), "(grass, soil, wood)"),
        (|f| f.pace = [2.0, 2.0], "pace"),
        (|f| f.volume = [f32::NAN, 1.0], "volume"),
        (|f| f.volume = [0.5, -1.0], "volume"),
        (|f| f.pitch = [0.0, 1.0], "pitch"),
        (|f| f.vary = [0.6, 0.0], "vary"),
        (|f| f.landing = -1.0, "landing"),
    ];
    for (edit, needle) in cases {
        let mut bad = steps();
        edit(&mut bad);
        let error = rig(1, bad).sim.step().unwrap_err().1;
        assert_eq!(error.code, "ANIMATION_INVALID_FOOTSTEPS", "{error:?}");
        assert_eq!(error.entity.as_deref(), Some("figure"));
        assert!(error.message.contains(needle), "{error:?}");
    }

    let mut lost = steps();
    lost.feet.insert("down_left".into(), "toe".into());
    let mut lost = rig(1, lost);
    lost.sim
        .world
        .get::<&mut AnimationEvents>(lost.entity)
        .unwrap()
        .fired
        .push(FiredEvent {
            name: "down_left".into(),
            clip: "walk".into(),
            weight: 1.0,
        });
    let error = lost.sim.step().unwrap_err().1;
    assert_eq!(error.code, "ANIMATION_UNKNOWN_JOINT", "{error:?}");
    assert!(error.message.contains("(joints: l, r)"), "{error:?}");
}
