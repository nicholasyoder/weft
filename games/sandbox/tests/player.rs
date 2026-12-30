//! The playground's player and camera are the engine's third-person
//! controller and camera (ADR-0090), set up as the sandbox's own copies
//! were: WASD relative to the camera at 6 m/s, the capsule turning to
//! face its way, and the camera 6 m back from the player, looking down.
//! No window or GPU: `Input` is injected as the live loop would.

use engine_controller::{ThirdPerson, ThirdPersonCamera};
use engine_core::sim::Sim;
use engine_core::{Camera, Input, KeyCode, Transform};
use glam::Vec3;

const SCENE: &str = "scenes/playground.toml";

fn load() -> Sim {
    let (components, systems) = sandbox::registry();
    engine_scene::load(SCENE.as_ref(), 1, &components, &systems)
        .unwrap_or_else(|e| panic!("{e:?}"))
        .0
}

fn player(sim: &Sim) -> (Transform, ThirdPerson) {
    let mut q = sim.world.query::<(&Transform, &ThirdPerson)>();
    let (_, (t, tp)) = q.iter().next().expect("no player");
    (*t, tp.clone())
}

fn camera(sim: &Sim) -> (Vec3, Vec3) {
    let mut q = sim
        .world
        .query::<(&Transform, &Camera, &ThirdPersonCamera)>();
    let (_, (t, c, _)) = q.iter().next().expect("no camera");
    (t.position, c.target)
}

#[test]
fn holding_w_walks_the_player_away_from_the_camera_facing_its_way() {
    let mut sim = load();
    sim.run(60).unwrap();
    let (start, _) = player(&sim);
    let mut input = Input::default();
    input.set_held(KeyCode::W, true);
    sim.resources.insert(input);
    sim.run(30).unwrap();
    let (at, tp) = player(&sim);
    // Half a second at 6 m/s, less a tenth of a second getting going.
    let moved = at.position - start.position;
    assert!(moved.z < -2.5 && moved.x.abs() < 1e-3, "{moved}");
    assert!((tp.velocity.length() - 6.0).abs() < 0.05, "{}", tp.velocity);
    // Its mesh faces −Z, the way it goes.
    assert!((at.rotation * Vec3::NEG_Z).dot(Vec3::NEG_Z) > 0.999);
    // The camera behind and above, looking down at the player.
    let (eye, target) = camera(&sim);
    let back = eye - (at.position + Vec3::Y * 0.5);
    assert!(back.z > 4.0 && back.y > 3.0, "{back}");
    assert!((target - eye).normalize().y < -0.5);
}
