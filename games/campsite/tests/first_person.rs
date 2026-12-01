//! Headless checks of the campsite scene with the game's own registry: no
//! window, GPU, or asset store needed (scene load doesn't read assets).
//! `Input`/`MouseDelta` are injected the way the live loop would.

use std::path::Path;

use campsite::first_person::{FirstPerson, FirstPersonCamera};
use engine_core::sim::Sim;
use engine_core::{Input, KeyCode, MouseDelta, Transform};
use engine_render::Camera;

fn load() -> Sim {
    let (components, systems) = campsite::registry();
    let scene = Path::new(env!("CARGO_MANIFEST_DIR")).join("scenes/campsite.toml");
    engine_scene::load(&scene, 1, &components, &systems)
        .unwrap_or_else(|e| panic!("{e:?}"))
        .0
}

/// The one entity carrying marker component `M`. Scene entity names
/// (`SceneName`) are private to engine-scene, so tests find entities by
/// component instead.
fn only<M: hecs::Component, T: hecs::Component + Copy>(sim: &Sim) -> T {
    let mut q = sim.world.query::<(&M, &T)>();
    let mut it = q.iter();
    let (_, (_, value)) = it.next().expect("no matching entity");
    assert!(it.next().is_none(), "more than one matching entity");
    *value
}

fn body(sim: &Sim) -> Transform {
    only::<FirstPerson, Transform>(sim)
}

fn eye(sim: &Sim) -> (Transform, Camera) {
    (
        only::<FirstPersonCamera, Transform>(sim),
        only::<FirstPersonCamera, Camera>(sim),
    )
}

#[test]
fn player_settles_on_the_ground_with_the_camera_at_eye_height() {
    let mut sim = load();
    sim.run(120).unwrap();
    let body = body(&sim);
    // Capsule half-height 0.6 + radius 0.3 above the ground box's top (0.1).
    assert!((body.position.y - 1.0).abs() < 0.05, "{}", body.position);
    let (eye, _) = eye(&sim);
    assert!((eye.position.y - 1.75).abs() < 0.05, "{}", eye.position);
}

#[test]
fn w_walks_toward_the_fire_pit_and_mouse_turns_the_view() {
    let mut sim = load();
    sim.run(60).unwrap();
    let start = body(&sim);

    let mut input = Input::default();
    input.set_held(KeyCode::W, true);
    sim.resources.insert(input);
    sim.run(30).unwrap();
    let walked = body(&sim);
    // Yaw 0 faces −Z; half a second at 3 m/s.
    assert!(
        walked.position.z < start.position.z - 1.0,
        "{}",
        walked.position
    );
    assert!((walked.position.x - start.position.x).abs() < 0.01);

    // Mouse right turns right (yaw decreases), so the camera looks toward +X.
    sim.resources.insert(Input::default());
    sim.resources.insert(MouseDelta { dx: 400.0, dy: 0.0 });
    sim.step().unwrap();
    let (eye, camera) = eye(&sim);
    assert!(
        camera.target.x - eye.position.x > 0.5,
        "{:?}",
        camera.target
    );
}

#[test]
fn the_fire_pit_blocks_the_player() {
    let mut sim = load();
    sim.run(60).unwrap();
    let mut input = Input::default();
    input.set_held(KeyCode::W, true);
    sim.resources.insert(input);
    sim.run(240).unwrap();
    let body = body(&sim);
    // Pit box reaches z = 0.7 (centred at 0.12, half-extent 0.7); capsule radius 0.3.
    assert!(
        body.position.z > 0.9,
        "walked through the fire pit: {}",
        body.position
    );
}
