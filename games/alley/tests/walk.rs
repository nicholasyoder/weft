//! Walking the alley with the shared first-person controller
//! (engine-controller, ADR-0046), headless: no window, GPU or asset store
//! (scene load doesn't read assets). `Input` is injected the way the live
//! loop would. The controller's own tuning is pinned by the campsite's
//! tests; these check the alley's layout: the walls, the gate, the mouth's
//! barriers and the props hold the player in, and the street is walkable
//! end to end.

use std::path::Path;

use engine_controller::{FirstPerson, FirstPersonCamera};
use engine_core::sim::Sim;
use engine_core::{Input, KeyCode, Transform};
use glam::{Vec2, Vec3};

/// The capsule's centre standing on the street (half-height 0.6 + radius
/// 0.3, plus rapier's skin).
const STANDING: f32 = 0.915;
const RADIUS: f32 = 0.3;

fn load() -> Sim {
    let (components, systems) = alley::registry();
    let scene = Path::new(env!("CARGO_MANIFEST_DIR")).join("scenes/alley.toml");
    engine_scene::load(&scene, 1, &components, &systems)
        .unwrap_or_else(|e| panic!("{e:?}"))
        .0
}

fn player(sim: &Sim) -> hecs::Entity {
    let mut q = sim.world.query::<&FirstPerson>();
    let (entity, _) = q.iter().next().expect("no player");
    entity
}

fn body(sim: &Sim) -> Vec3 {
    sim.world.get::<&Transform>(player(sim)).unwrap().position
}

fn hold(sim: &mut Sim, keys: &[KeyCode]) {
    let mut input = Input::default();
    for &key in keys {
        input.set_held(key, true);
    }
    sim.resources.insert(input);
}

/// The scene with the player moved to `at` on the street, facing `toward`,
/// settled for half a second. Physics registers the body on the first
/// step, so the move is made before it.
fn standing_at(at: Vec2, toward: Vec2) -> Sim {
    let mut sim = load();
    let entity = player(&sim);
    sim.world.get::<&mut Transform>(entity).unwrap().position = Vec3::new(at.x, 1.0, at.y);
    let facing = (toward - at).normalize();
    {
        let mut fp = sim.world.get::<&mut FirstPerson>(entity).unwrap();
        fp.yaw = (-facing.x).atan2(-facing.y);
        fp.pitch = 0.0;
    }
    sim.run(30).unwrap();
    sim
}

/// Jogs forward for `ticks` and returns where the body ended up.
fn jog(sim: &mut Sim, ticks: u64) -> Vec3 {
    hold(sim, &[KeyCode::W, KeyCode::LeftShift]);
    sim.run(ticks).unwrap();
    body(sim)
}

#[test]
fn the_player_starts_on_the_street_looking_down_the_alley() {
    let mut sim = load();
    sim.run(120).unwrap();
    let p = body(&sim);
    assert!((p.y - STANDING).abs() < 0.01, "{p}");
    assert!((p.x).abs() < 0.01 && (p.z - 17.0).abs() < 0.01, "{p}");
    let mut q = sim
        .world
        .query::<(&FirstPersonCamera, &Transform, &engine_render::Camera)>();
    let (_, (_, eye, camera)) = q.iter().next().unwrap();
    assert!((eye.position.y - 1.665).abs() < 0.01, "{}", eye.position);
    let look = (camera.target - eye.position).normalize();
    assert!(look.z < -0.99, "looking along {look}, not toward the gate");
}

/// The middle of the street is clear from the mouth to the gate: a jog
/// from the start reaches the gate, ~38 m on, and the gate stops it.
#[test]
fn the_street_is_clear_to_the_gate_and_the_gate_is_shut() {
    let mut sim = standing_at(Vec2::new(0.0, 17.0), Vec2::new(0.0, -21.0));
    let end = jog(&mut sim, 15 * 60);
    assert!(
        (-20.95 + 0.05 + RADIUS - 0.03..-20.0).contains(&end.z),
        "ended at {end}"
    );
    assert!((end.y - STANDING).abs() < 0.01, "{end}");
}

/// Jogging straight at either wall, at both ends and the middle, the
/// capsule stops at the wall's face (x = ±2.95, sills and frames a few cm
/// proud of it) and never gets through.
#[test]
fn the_walls_hold_the_player_in() {
    for z in [16.0, 1.5, -14.5] {
        for side in [-1.0f32, 1.0] {
            let mut sim = standing_at(Vec2::new(0.0, z), Vec2::new(side * 10.0, z));
            let end = jog(&mut sim, 120);
            let limit = 2.95 - RADIUS;
            assert!(
                end.x * side <= limit + 0.03 && end.x * side > limit - 0.1,
                "at z = {z}, jogging toward x = {}: ended at {end}",
                side * 3.0
            );
        }
    }
}

/// The alley's mouth is closed: jogging back toward it from the start
/// stops short of the barriers.
#[test]
fn the_mouth_is_closed() {
    let mut sim = standing_at(Vec2::new(0.0, 17.0), Vec2::new(0.0, 30.0));
    let end = jog(&mut sim, 180);
    assert!(
        end.z < 20.3 - RADIUS + 0.03 && end.z > 19.0,
        "ended at {end}"
    );
}

/// The covered car blocks: jogging into its side from the street stops at
/// its box.
#[test]
fn the_car_blocks_the_player() {
    let mut sim = standing_at(Vec2::new(-1.0, 12.0), Vec2::new(5.0, 12.0));
    let end = jog(&mut sim, 120);
    // The car's box: centred at x = 1.897, 0.9 wide each side.
    assert!(
        end.x < 0.997 - RADIUS + 0.03 && end.x > 0.5,
        "ended at {end}"
    );
}
