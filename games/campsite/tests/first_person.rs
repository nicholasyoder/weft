//! Headless checks of the campsite scene with the game's own registry: no
//! window, GPU, or asset store needed (scene load doesn't read assets).
//! `Input`/`MouseDelta` are injected the way the live loop would.

use std::path::Path;

use campsite::first_person::{FirstPerson, FirstPersonCamera};
use engine_core::sim::Sim;
use engine_core::{Input, KeyCode, MouseDelta, Transform};
use engine_physics::{BodyType, Collider, ColliderShape, RigidBody};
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
    // Capsule half-height 0.6 + radius 0.3 above the ground collider's top,
    // which its offset puts at the visible plane, y=0 (P7).
    assert!((body.position.y - 0.9).abs() < 0.05, "{}", body.position);
    let (eye, _) = eye(&sim);
    assert!((eye.position.y - 1.65).abs() < 0.05, "{}", eye.position);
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
    // The pit is round now (a cylinder of radius 0.72 at the origin), so a
    // player walking at it slides around it rather than stopping dead.
    // Either way, the capsule (radius 0.3) never gets inside it.
    let mut closest = f32::MAX;
    for _ in 0..240 {
        sim.step().unwrap();
        let p = body(&sim).position;
        closest = closest.min(p.x.hypot(p.z));
    }
    assert!(
        closest > 0.72 + 0.3 - 0.03,
        "walked into the fire pit: closest approach {closest}, ended at {}",
        body(&sim).position
    );
}

/// Every prop's collider stands on the ground rather than sinking into it
/// or floating (P7): scanned props have their origin at the base, and their
/// colliders are offset up to match.
#[test]
fn prop_colliders_sit_on_the_ground() {
    let sim = load();
    let mut checked = 0;
    for (_, (rb, collider, transform)) in sim
        .world
        .query::<(&RigidBody, &Collider, &Transform)>()
        .iter()
    {
        if rb.body_type != BodyType::Fixed {
            continue;
        }
        let half_height = match collider.shape {
            ColliderShape::Box { half_extents } => half_extents.y,
            ColliderShape::Cylinder { half_height, .. } => half_height,
            ColliderShape::Sphere { radius } => radius,
            ColliderShape::Capsule {
                half_height,
                radius,
            } => half_height + radius,
        };
        // Only the props' yaw is ever set here, so the offset's Y is world Y.
        let center = transform.position.y + (transform.rotation * collider.offset).y;
        let (bottom, top) = (center - half_height, center + half_height);
        if top <= 0.0 + 1e-4 {
            // The ground: its top is the visible plane.
            assert!(top.abs() < 1e-4, "ground top at {top}");
        } else {
            assert!(
                (-0.1..=0.01).contains(&bottom),
                "a collider's bottom is at y={bottom}, at {}",
                transform.position
            );
        }
        checked += 1;
    }
    assert!(checked >= 9, "only {checked} fixed colliders");
}
