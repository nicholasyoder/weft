use std::path::Path;

use engine_cli::SimSource;

const ANIMATION_SCENE: &str = "tests/fixtures/scenes/animation_demo.toml";
const ASSETS_DIR: &str = "tests/fixtures/assets";

fn entity<'a>(json: &'a serde_json::Value, name: &str) -> &'a serde_json::Value {
    json["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["components"]["SceneName"] == name)
        .unwrap()
}

fn run(seed: u64, ticks: u64) -> serde_json::Value {
    engine_cli::run_and_dump_with_assets_dir(
        SimSource::Scene(ANIMATION_SCENE.into()),
        seed,
        ticks,
        Path::new(ASSETS_DIR),
    )
    .unwrap()
}

/// `crates/engine-assets/tests/fixtures/skinned.gltf` is a hand-built
/// two-joint rig: a root joint (identity rest pose) and a forearm joint
/// (rest translation `[0, 1, 0]`) with a rotation clip taking the forearm
/// from 0° to 90° about Z over 1 second. At tick 30 (0.5s at the scene's
/// default 1/60s timestep), the forearm should be at exactly 45°.
#[test]
fn joint_palette_matches_a_hand_computed_pose_at_a_known_tick() {
    let json = run(1, 30);
    let arm = entity(&json, "arm");
    let matrices = arm["components"]["JointPalette"]["matrices"]
        .as_array()
        .unwrap();
    assert_eq!(matrices.len(), 2, "expected one matrix per skeleton joint");

    // Root joint is never animated by the clip — its skinning matrix
    // should stay the identity (its inverse bind matrix is also identity).
    let root: Vec<f64> = matrices[0]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|col| col.as_array().unwrap().iter().map(|v| v.as_f64().unwrap()))
        .collect();
    let identity = [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    for (got, want) in root.iter().zip(identity.iter()) {
        assert!(
            (got - want).abs() < 1e-4,
            "root joint drifted from identity: {root:?}"
        );
    }

    // Forearm joint: world = T(0,1,0) * R(45°about Z), skin = world *
    // inverse_bind (inverse_bind = T(0,-1,0)) — hand-derived translation
    // column [sin45, 1-cos45, 0] = [0.70711, 0.29289, 0].
    let forearm = matrices[1].as_array().unwrap();
    let translation: Vec<f64> = forearm[3]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    let expected = [
        std::f64::consts::FRAC_1_SQRT_2,
        1.0 - std::f64::consts::FRAC_1_SQRT_2,
        0.0,
    ];
    for (got, want) in translation.iter().zip(expected.iter()) {
        assert!(
            (got - want).abs() < 1e-3,
            "forearm translation column {translation:?} doesn't match hand-computed {expected:?}"
        );
    }
}

#[test]
fn animation_scene_is_deterministic() {
    assert!(engine_cli::verify_scenario_determinism_with_assets_dir(
        SimSource::Scene(ANIMATION_SCENE.into()),
        7,
        30,
        Path::new(ASSETS_DIR),
    )
    .is_ok());
}

/// Clip sampling never touches the seeded RNG, a strictly stronger
/// determinism property than same-seed-twice: different seeds should
/// produce byte-identical `JointPalette` output too.
#[test]
fn different_seeds_produce_identical_joint_palettes() {
    let mut a = run(1, 30);
    let mut b = run(99, 30);
    a["seed"] = serde_json::Value::Null;
    b["seed"] = serde_json::Value::Null;
    assert_eq!(a, b);
}

const CROSSFADE_SCENE: &str = "tests/fixtures/scenes/animation_crossfade.toml";

fn run_crossfade(ticks: u64) -> serde_json::Value {
    engine_cli::run_and_dump_with_assets_dir(
        SimSource::Scene(CROSSFADE_SCENE.into()),
        1,
        ticks,
        Path::new(ASSETS_DIR),
    )
    .unwrap()
}

/// The forearm's skinning matrix translation's x: `sin(angle)` for its
/// rotation about Z around its joint at (0, 1, 0).
fn forearm_x(json: &serde_json::Value) -> f64 {
    entity(json, "arm")["components"]["JointPalette"]["matrices"][1][3][0]
        .as_f64()
        .unwrap()
}

/// A script writing `Animator.clip` (ADR-0061): "bend" plays until tick
/// 30, then the fade blends from it into "wave" over 15 ticks, after which
/// "wave" plays alone from where the script started it.
#[test]
fn a_script_switching_clips_crossfades_deterministically() {
    // Tick 30: "bend" at 0.5 s, 45 degrees.
    let at_switch = run_crossfade(30);
    assert!((forearm_x(&at_switch) - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-4);
    assert!(entity(&at_switch, "arm")["components"]["Animator"]
        .get("fading")
        .is_none());

    // The script switches clips in tick 30 (ADR-0073), after the animation
    // system has run, so the fade starts in tick 31.
    let switched = run_crossfade(31);
    assert!(entity(&switched, "arm")["components"]["Animator"]
        .get("fading")
        .is_none());

    // One tick into the fade: "bend" still almost all of it.
    let first = run_crossfade(32);
    let fading = &entity(&first, "arm")["components"]["Animator"]["fading"];
    assert_eq!(
        fading["clip"],
        "632d2405c7df15af61d7abcfdc9d882f6045ebff71b95512c091299b998832b3"
    );
    assert!(forearm_x(&first) > 0.65, "{}", forearm_x(&first));

    // Halfway through, between the two.
    let middle = forearm_x(&run_crossfade(38));
    assert!(middle.abs() < 0.6, "{middle}");

    // Done: "wave" alone, 20 ticks in, about -30 degrees (nlerp, ADR-0015,
    // puts a third of the way through a 90-degree key pair at 29.3).
    let after = run_crossfade(51);
    assert!(entity(&after, "arm")["components"]["Animator"]
        .get("fading")
        .is_none());
    assert!(
        (forearm_x(&after) + 0.489).abs() < 1e-3,
        "{}",
        forearm_x(&after)
    );

    assert!(engine_cli::verify_scenario_determinism_with_assets_dir(
        SimSource::Scene(CROSSFADE_SCENE.into()),
        1,
        60,
        Path::new(ASSETS_DIR),
    )
    .is_ok());
}
