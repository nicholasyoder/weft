//! The state machine (ADR-0100), in a world built in Rust over made-up
//! clips whose one joint's height says how far through they are: what
//! takes a figure from one state to another, how blends keep in step and
//! cover the ground, one-shots, overlapping fades, and that a clip's events
//! fire once a pass whatever is mixed.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use engine_anim::{
    animation_step, AnimationEvents, AnimationState, Animator, Blend, BlendClip, ClipEvent,
    RootMotion, RootMotionMode, StateMachine, Transition,
};
use engine_assets::animation::{self, AnimationClip, JointTrack, Keyframes};
use engine_assets::skeleton::{self, Joint, Skeleton, Trs};
use engine_assets::AssetStore;
use engine_core::scheduler::SystemError;
use engine_core::sim::Sim;
use engine_core::{AssetsDir, JointPalette, SceneName, Transform};
use glam::Mat4;

const DT: f32 = 1.0 / 60.0;

/// `duration` seconds long, the root going `ahead` metres along z, its
/// other joint rising from `from` to `from + 1`.
fn clip(duration: f32, ahead: f32, from: f32) -> AnimationClip {
    let track = |joint, a: [f32; 3], b: [f32; 3]| JointTrack {
        joint,
        translation: Some(Keyframes {
            times: vec![0.0, duration],
            values: vec![a, b],
        }),
        rotation: None,
        scale: None,
    };
    AnimationClip {
        duration,
        tracks: vec![
            track(0, [0.0; 3], [0.0, 0.0, ahead]),
            track(1, [0.0, from, 0.0], [0.0, from + 1.0, 0.0]),
        ],
        root_motion: None,
    }
}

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

/// A figure with `machine`, over: `stand` (2 s), `walk` (1 s, 1 m), `run`
/// (0.5 s, 1.5 m), `hit` (0.4 s).
fn rig(machine: StateMachine) -> Rig {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("engine-anim-sm-{}-{n}", std::process::id()));
    let store = AssetStore::new(&dir);
    let joint = |parent| Joint {
        name: None,
        parent,
        inverse_bind_matrix: Mat4::IDENTITY.to_cols_array_2d(),
        local_rest_transform: Trs {
            translation: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
        },
    };
    let skeleton = Skeleton {
        joints: vec![joint(None), joint(Some(0))],
    };
    let clips = [
        ("stand", clip(2.0, 0.0, 0.0)),
        ("walk", clip(1.0, 1.0, 10.0)),
        ("run", clip(0.5, 1.5, 20.0)),
        ("hit", clip(0.4, 0.0, 30.0)),
    ]
    .map(|(name, mut clip)| {
        clip.root_motion = animation::RootMotion::extract(&clip, &skeleton);
        let hash = store.put(&animation::encode(&clip).unwrap()).unwrap();
        (name.to_string(), hash)
    });
    let skeleton = store.put(&skeleton::encode(&skeleton).unwrap()).unwrap();
    let mut sim = Sim::new(1, DT);
    sim.resources.insert(AssetsDir(dir.clone()));
    sim.scheduler_mut().add_system("animation", animation_step);
    let step = |at: [f32; 2]| {
        ["left", "right"]
            .iter()
            .zip(at)
            .map(|(name, at)| ClipEvent {
                name: name.to_string(),
                at,
            })
            .collect::<Vec<_>>()
    };
    let entity = sim.world.spawn((
        SceneName("figure".into()),
        Transform::default(),
        Animator {
            root_motion: RootMotionMode::Transform,
            events: BTreeMap::from([
                ("walk".to_string(), step([0.3, 0.8])),
                ("run".to_string(), step([0.35, 0.9])),
            ]),
            ..Animator::new(skeleton, clips.into(), "stand")
        },
        machine,
    ));
    Rig { sim, entity, dir }
}

fn to(state: &str, when: &[&str], fade: f32) -> Transition {
    Transition {
        to: state.into(),
        when: when.iter().map(|w| w.parse().unwrap()).collect(),
        after: 0.0,
        fade,
        enter: Default::default(),
    }
}

fn state(clip: &str, transitions: Vec<Transition>) -> AnimationState {
    AnimationState {
        transitions,
        ..AnimationState::new(clip)
    }
}

fn once(clip: &str, transitions: Vec<Transition>) -> AnimationState {
    AnimationState {
        looping: false,
        ..state(clip, transitions)
    }
}

fn gait() -> Blend {
    let clip = |clip: &str, at| BlendClip {
        clip: clip.into(),
        at,
    };
    Blend {
        parameter: "speed".into(),
        clips: vec![clip("walk", 1.0), clip("run", 3.0)],
        match_speed: Some([0.5, 1.5]),
        rate: None,
    }
}

/// In `state` of `states`, with `speed` 0 and `go` not set.
fn machine<const N: usize>(at: &str, states: [(&str, AnimationState); N]) -> StateMachine {
    let mut m = StateMachine::new(states.map(|(n, s)| (n.to_string(), s)).into(), at);
    m.set("speed", 0.0);
    m.set_flag("go", false);
    m
}

fn moving() -> StateMachine {
    let mut state = AnimationState::new("walk");
    state.clip = None;
    state.blend = Some(gait());
    machine("move", [("move", state)])
}

impl Rig {
    fn run(&mut self, ticks: u64) {
        self.sim.run(ticks).unwrap();
    }
    fn set(&mut self, name: &str, value: f32) {
        let mut m = self
            .sim
            .world
            .get::<&mut StateMachine>(self.entity)
            .unwrap();
        m.set(name, value);
    }
    fn machine(&self) -> StateMachine {
        StateMachine::clone(&self.sim.world.get::<&StateMachine>(self.entity).unwrap())
    }
    fn phase(&self) -> f32 {
        self.machine().playing.last().unwrap().phase
    }
    /// The second joint's height: which clip, and how far through.
    fn height(&self) -> f32 {
        let palette = self.sim.world.get::<&JointPalette>(self.entity).unwrap();
        palette.matrices[1][3][1]
    }
    fn at(&self) -> f32 {
        let t = self.sim.world.get::<&Transform>(self.entity).unwrap();
        t.position.z
    }
    /// The events of the tick just stepped.
    fn fired(&self) -> Vec<(String, String)> {
        let e = self.sim.world.get::<&AnimationEvents>(self.entity).unwrap();
        e.fired
            .iter()
            .map(|f| (f.name.clone(), f.clip.clone()))
            .collect()
    }
    fn fails(&mut self) -> SystemError {
        let (_, error) = self.sim.step().unwrap_err();
        assert_eq!(error.entity.as_deref(), Some("figure"), "{error:?}");
        error
    }
}

fn near(a: f32, b: f32, by: f32) {
    assert!((a - b).abs() < by, "{a} isn't {b}");
}

/// A condition takes it to another state the tick it holds; the first that
/// does wins; a one-shot plays through once, holds its last frame, and its
/// `ended` takes it on.
#[test]
fn conditions_and_a_one_shots_end_take_it_on() {
    let mut rig = rig(machine(
        "idle",
        [
            (
                "idle",
                state(
                    "stand",
                    vec![to("hit", &["go"], 0.0), to("walk", &["go"], 0.0)],
                ),
            ),
            (
                "hit",
                once("hit", vec![to("walk", &["ended", "speed > 0.5"], 0.0)]),
            ),
            ("walk", state("walk", vec![])),
        ],
    ));
    rig.run(10);
    assert_eq!(rig.machine().state, "idle");
    near(rig.height(), 10.0 * DT / 2.0, 1e-3);
    rig.set("go", 1.0);
    rig.run(1);
    assert_eq!(rig.machine().state, "hit");
    // 0.4 s is 24 ticks, and it's held at the end till the speed's there.
    rig.run(22);
    assert!(rig.phase() < 1.0);
    rig.run(20);
    assert_eq!((rig.machine().state.as_str(), rig.phase()), ("hit", 1.0));
    near(rig.height(), 31.0, 1e-3);
    // The Animator shows what plays.
    {
        let a = rig.sim.world.get::<&Animator>(rig.entity).unwrap();
        assert_eq!((a.clip.as_str(), a.looping), ("hit", false));
        near(a.time, 0.4, 1e-5);
    }
    rig.set("speed", 1.0);
    rig.run(1);
    assert_eq!(rig.machine().state, "walk");
    near(rig.height(), 10.0 + DT, 1e-3);
}

/// Conditions must have held for `after` without a break, and `any` leads
/// from every state but the one it goes to.
#[test]
fn a_transition_waits_and_any_leads_from_everywhere() {
    let mut m = machine(
        "a",
        [("a", state("stand", vec![])), ("b", state("walk", vec![]))],
    );
    m.any = vec![Transition {
        after: 0.1,
        ..to("b", &["go", "speed <= 2"], 0.0)
    }];
    let mut rig = rig(m);
    rig.run(1);
    rig.set("go", 1.0);
    rig.run(5);
    rig.set("speed", 2.5);
    rig.run(1);
    rig.set("speed", 2.0);
    rig.run(5);
    assert_eq!(rig.machine().state, "a", "the wait began again");
    rig.run(1);
    assert_eq!(rig.machine().state, "b");
    // Already there, it stays, playing on.
    rig.run(30);
    near(rig.phase(), 31.0 * DT, 1e-3);
    assert!(rig.machine().held.is_empty());
}

/// Between the walk (1 m/s) and the run (3 m/s) the two play as far through
/// as each other, and at any speed the figure covers the ground at it: no
/// foot slides for the mix.
#[test]
fn a_blend_keeps_its_clips_in_step_and_covers_the_ground_at_the_speed() {
    for (speed, covers) in [
        (1.0f32, 1.0f32),
        (1.5, 1.5),
        (2.0, 2.0),
        (2.6, 2.6),
        (3.0, 3.0),
        // Past the clips, up to 1.5 times as fast, and down to half.
        (4.0, 4.0),
        (9.0, 4.5),
        (0.6, 0.6),
        (0.1, 0.5),
    ] {
        let mut m = moving();
        m.set("speed", speed);
        let mut rig = rig(m);
        rig.run(1);
        let from = rig.at();
        rig.run(240);
        near((rig.at() - from) / 4.0, covers, 0.01 * covers);
        // Both joints' heights are the phase over the clip's own base.
        let share = ((speed - 1.0) / 2.0).clamp(0.0, 1.0);
        near(rig.height(), 10.0 + 10.0 * share + rig.phase(), 2e-3);
    }
}

/// Speeding up mid-stride carries the stride on; `rate` holds the mix back.
#[test]
fn a_changing_blend_never_loses_its_stride() {
    for rate in [None, Some(4.0)] {
        let mut m = moving();
        m.states
            .get_mut("move")
            .unwrap()
            .blend
            .as_mut()
            .unwrap()
            .rate = rate;
        m.set("speed", 1.0);
        let mut rig = rig(m);
        rig.run(20);
        let was = rig.phase();
        rig.set("speed", 3.0);
        rig.run(1);
        // At most a run's tick further through.
        let step = rig.phase() - was;
        assert!(step > 0.0 && step < DT / 0.5 + 1e-4, "{step}");
        let value = rig.machine().playing[0].value.unwrap();
        near(value, rate.map_or(3.0, |r| 1.0 + r * DT), 1e-5);
        rig.run(30);
        near(rig.machine().playing[0].value.unwrap(), 3.0, 1e-5);
    }
}

/// `enter = "phase"` carries the stride into the next state, `"time"` the
/// seconds.
#[test]
fn a_transition_enters_in_phase_or_at_the_time() {
    for (enter, phase) in [("start", 0.0), ("phase", 0.25), ("time", 0.5)] {
        let mut t = to("run", &["go"], 0.0);
        t.enter = serde_json::from_value(enter.into()).unwrap();
        let mut rig = rig(machine(
            "walk",
            [
                ("walk", state("walk", vec![t])),
                ("run", state("run", vec![])),
            ],
        ));
        rig.run(15);
        rig.set("go", 1.0);
        rig.run(1);
        near(rig.phase(), phase + DT / 0.5, 1e-3);
    }
}

/// Left while it's still fading in, a state goes on from the mix it was: the
/// pose never jumps, and what it covers fades with it.
#[test]
fn fades_overlap_without_a_jump() {
    let mut rig = rig(machine(
        "idle",
        [
            ("idle", state("stand", vec![to("walk", &["go"], 0.4)])),
            (
                "walk",
                state("walk", vec![to("hit", &["speed > 0.5"], 0.4)]),
            ),
            ("hit", state("hit", vec![])),
        ],
    ));
    rig.run(5);
    rig.set("go", 1.0);
    rig.run(8);
    rig.set("speed", 1.0);
    let mut last = rig.height();
    let mut most = 0;
    for _ in 0..40 {
        rig.run(1);
        let now = rig.height();
        // Ten or twenty apart over 24 ticks, at most 1.5 times the mean.
        if rig.machine().playing.len() > 1 {
            assert!((now - last).abs() < 2.5, "{last} to {now}");
        }
        most = most.max(rig.machine().playing.len());
        last = now;
    }
    assert_eq!(most, 3, "three states in the pose at once");
    assert_eq!(rig.machine().playing.len(), 1, "and one at the end");
    assert_eq!(rig.machine().state, "hit");
}

/// A state that doesn't carry the figure leaves it to the velocity given.
#[test]
fn a_state_that_does_not_carry_goes_on_at_the_velocity() {
    let mut m = machine(
        "air",
        [(
            "air",
            AnimationState {
                carry: false,
                ..AnimationState::new("walk")
            },
        )],
    );
    m.velocity = Some([0.0, 2.0]);
    let mut rig = rig(m);
    rig.run(1);
    let from = rig.at();
    rig.run(60);
    near(rig.at() - from, 2.0, 1e-3);
    let motion = *rig.sim.world.get::<&RootMotion>(rig.entity).unwrap();
    near(motion.translation.z, 2.0 * DT, 1e-6);
}

/// Every pass of a foot fires it once, at a steady blend, as the blend
/// sweeps from the walk to the run and back, and with a crossfade over it,
/// though both clips have the event at their own moments.
#[test]
fn events_fire_once_a_step_however_the_clips_mix() {
    // A figure either blending, or crossfading in step between two states.
    let fading = || {
        let mut a = to("run", &["speed > 2"], 0.3);
        let mut b = to("walk", &["speed <= 2"], 0.3);
        for t in [&mut a, &mut b] {
            t.enter = serde_json::from_value("phase".into()).unwrap();
        }
        machine(
            "walk",
            [
                ("walk", state("walk", vec![a])),
                ("run", state("run", vec![b])),
            ],
        )
    };
    for m in [moving(), fading()] {
        for sweep in 0..12u64 {
            let mut rig = rig(m.clone());
            let speed = |t: u64| {
                // Up from the walk to the run and down again, over ticks
                // that fall everywhere in the stride.
                let up = (t as f32 - 40.0 - sweep as f32 * 5.0) / 30.0;
                let down = (t as f32 - 160.0 - sweep as f32 * 3.0) / 30.0;
                1.0 + 2.0 * (up.clamp(0.0, 1.0) - down.clamp(0.0, 1.0))
            };
            let mut feet = vec![];
            let mut strides = 0.0;
            let mut was = 0.0f32;
            for t in 0..300 {
                rig.set("speed", speed(t));
                rig.run(1);
                let phase = rig.phase();
                strides += (phase - was).rem_euclid(1.0);
                was = phase;
                feet.extend(rig.fired().into_iter().map(|f| f.0));
            }
            assert!(
                feet.windows(2).all(|w| w[0] != w[1]),
                "sweep {sweep}: a foot twice running: {feet:?}"
            );
            let steps = strides * 2.0;
            assert!(
                (feet.len() as f32 - steps).abs() <= 1.0,
                "sweep {sweep}: {} steps in {steps} half-strides",
                feet.len()
            );
        }
    }
}

/// The same run twice is the same, event for event; paused, nothing moves
/// or fires.
#[test]
fn it_is_deterministic_and_can_be_paused() {
    let run = || {
        let mut m = moving();
        m.set("speed", 1.7);
        let mut rig = rig(m);
        let mut seen = vec![];
        for _ in 0..200 {
            rig.run(1);
            seen.push((rig.fired(), rig.height().to_bits(), rig.at().to_bits()));
        }
        (seen, rig)
    };
    let ((a, mut rig), (b, _)) = (run(), run());
    assert_eq!(a, b);
    assert!(a.iter().any(|t| !t.0.is_empty()));
    let entity = rig.entity;
    rig.sim.world.get::<&mut Animator>(entity).unwrap().playing = false;
    let (phase, at) = (rig.phase(), rig.at());
    for _ in 0..60 {
        rig.run(1);
        assert!(rig.fired().is_empty());
    }
    assert_eq!((rig.phase(), rig.at()), (phase, at));
}

#[test]
fn mistakes_in_a_machine_built_in_rust_fail_naming_the_figure() {
    let one = |s: AnimationState| machine("a", [("a", s)]);
    let error = rig(one(state("moonwalk", vec![]))).fails();
    assert_eq!(error.code, "ANIMATION_UNKNOWN_CLIP");
    assert!(error.message.contains("moonwalk"), "{error:?}");
    let mut lost = rig(one(state("walk", vec![to("a", &["speeed > 1"], 0.0)])));
    lost.run(1);
    let error = lost.fails();
    assert_eq!(error.code, "ANIMATION_UNKNOWN_PARAMETER");
    assert!(error.message.contains("speeed"), "{error:?}");
    let mut nowhere = one(state("walk", vec![]));
    nowhere.state = "b".into();
    let error = rig(nowhere).fails();
    assert_eq!(error.code, "ANIMATION_INVALID_STATE_MACHINE");
    assert!(error.message.contains("states: a"), "{error:?}");
}

/// What a scene's machine is checked for at load, and that a dumped one,
/// mid-fade, loads as it was.
#[test]
fn it_loads_what_it_dumps_and_refuses_the_rest() {
    let mut rig = rig(machine(
        "idle",
        [
            ("idle", state("stand", vec![to("walk", &["go"], 0.4)])),
            (
                "walk",
                state("walk", vec![to("idle", &["!go", "speed < 1"], 0.4)]),
            ),
        ],
    ));
    rig.set("go", 1.0);
    rig.run(8);
    let m = rig.machine();
    assert_eq!(m.playing.len(), 2);
    let dumped = serde_json::to_value(&m).unwrap();
    assert_eq!(serde_json::from_value::<StateMachine>(dumped).unwrap(), m);

    let parse = |text: &str| toml::from_str::<StateMachine>(text).map_err(|e| e.to_string());
    parse("state = \"a\"\nparameters = { on = true }\nstates.a.clip = \"x\"").unwrap();
    for (text, says) in [
        ("states.a.clip = \"x\"", "state"),
        ("state = \"b\"\nstates.a.clip = \"x\"", "no state 'b'"),
        ("state = \"a\"\nstates.a = {}", "a clip or a blend"),
        ("state = \"a\"\nstates.a = { clip = \"x\", tempo = 2 }", "tempo"),
        ("state = \"a\"\nstates.a = { clip = \"x\", start = 1.5 }", "0 to 1"),
        ("state = \"a\"\nstates.a = { clip = \"x\", transitions = [{ to = \"a\" }] }", "when is empty"),
        ("state = \"a\"\nstates.a = { clip = \"x\", transitions = [{ to = \"c\", when = [\"y\"] }] }", "no state 'c'"),
        ("state = \"a\"\nstates.a = { clip = \"x\", transitions = [{ to = \"a\", when = [\"y = 1\"] }] }", "y = 1"),
        ("state = \"a\"\nstates.a = { clip = \"x\", transitions = [{ to = \"a\", when = [\"y\"], fade = -1.0 }] }", "non-negative"),
        ("state = \"a\"\nparameters = { ended = 1.0 }\nstates.a.clip = \"x\"", "the state's own"),
        ("state = \"a\"\nstates.a.blend = { parameter = \"s\", clips = [] }", "clips is empty"),
        ("state = \"a\"\nstates.a.blend = { parameter = \"s\", clips = [{ clip = \"x\", at = 1.0 }, { clip = \"y\", at = 1.0 }] }", "higher"),
        ("state = \"a\"\nstates.a.blend = { parameter = \"s\", match_speed = [0.0, 1.0], clips = [{ clip = \"x\", at = 1.0 }] }", "match_speed"),
        ("state = \"a\"\nstates.a.blend = { parameter = \"s\", rate = 0.0, clips = [{ clip = \"x\", at = 1.0 }] }", "rate"),
        ("state = \"a\"\nstates.a = { steer = \"clip\", blend = { parameter = \"s\", clips = [{ clip = \"x\", at = 1.0 }] } }", "steer"),
    ] {
        let error = parse(text).unwrap_err();
        assert!(error.contains(says), "{text}: {error}");
    }
}
