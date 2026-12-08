//! The errand (M3, src/errand.rs), headless with the game's own registry:
//! no window, GPU or asset store. The player is walked with the keys and
//! aimed by setting the controller's yaw and pitch, and clicks are the
//! left mouse button injected into `Input`, as the live loop would.

use std::path::Path;

use alley::errand::{
    locked_notice, open_prompt, take_prompt, taken_notice, unlocked_notice, Door, Errand,
    ErrandKey, ErrandPrompt,
};
use engine_controller::FirstPerson;
use engine_core::inspect::ComponentDumper;
use engine_core::sim::Sim;
use engine_core::{Input, KeyCode, MouseButton, Transform};
use engine_physics::{Collider, PhysicsState};
use engine_render::{MeshRef, Text};
use glam::{Quat, Vec2, Vec3};
use serde_json::Value;

/// The shutter's rattle, the store hash the doors name.
const RATTLE: &str = "806b9c77dc37ed04e1158a43ab5e57b074dc154fe2a3d4ef233bd2de79eb49e7";
/// The capsule's centre standing on the street, and its radius.
const STANDING: f32 = 0.915;
const RADIUS: f32 = 0.3;
/// The small key on the cabinet, the shutter's curtain in the factory's
/// door, the gate key on the door's handle, and a point on the gate.
const SMALL_KEY: Vec3 = Vec3::new(2.54, 1.13, 7.55);
const CURTAIN: Vec3 = Vec3::new(3.0, 1.2, -7.6);
const GATE_KEY: Vec3 = Vec3::new(3.05, 0.92, -7.25);
const GATE: Vec3 = Vec3::new(0.6, 1.3, -20.95);

fn load() -> (Sim, Vec<ComponentDumper>) {
    let (components, systems) = alley::registry();
    let scene = Path::new(env!("CARGO_MANIFEST_DIR")).join("scenes/alley.toml");
    engine_scene::load(&scene, 1, &components, &systems).unwrap_or_else(|e| panic!("{e:?}"))
}

fn player(sim: &Sim) -> hecs::Entity {
    let mut q = sim.world.query::<&FirstPerson>();
    let (entity, _) = q.iter().next().expect("no player");
    entity
}

fn body(sim: &Sim) -> Vec3 {
    sim.world.get::<&Transform>(player(sim)).unwrap().position
}

fn errand(sim: &Sim) -> Errand {
    (*sim.world.get::<&Errand>(player(sim)).unwrap()).clone()
}

fn prompt(sim: &Sim) -> String {
    let mut q = sim.world.query::<(&ErrandPrompt, &Text)>();
    let (_, (_, text)) = q.iter().next().expect("no prompt");
    text.content.clone()
}

/// The parts the tests look at, by their scene names: the curtain, the
/// gate's leaves (the door parts with a collider) and the gate key's
/// sensor.
fn named(sim: &Sim, name: &str) -> hecs::Entity {
    let door = |door: &str, side: f32| {
        let mut q = sim.world.query::<(&Door, &Collider)>();
        let found = q
            .iter()
            .find(|(_, (d, _))| d.name == door && d.swing.map_or(0.0, |s| s.hinge[0]) * side >= 0.0)
            .map(|(e, _)| e);
        found
    };
    let found = match name {
        "shutter/curtain" => door("shutter", 1.0),
        "gate/right_leaf" => door("gate", 1.0),
        "gate/left_leaf" => door("gate", -1.0),
        "gate_key/sensor" => {
            let mut q = sim.world.query::<(&ErrandKey, &Collider)>();
            let found = q
                .iter()
                .find(|(_, (k, _))| k.name == "gate_key")
                .map(|(e, _)| e);
            found
        }
        _ => None,
    };
    found.unwrap_or_else(|| panic!("no {name}"))
}

fn door(sim: &Sim, name: &str) -> Door {
    (*sim.world.get::<&Door>(named(sim, name)).unwrap()).clone()
}

fn transform(sim: &Sim, name: &str) -> Transform {
    *sim.world.get::<&Transform>(named(sim, name)).unwrap()
}

fn input(sim: &mut Sim, keys: &[KeyCode], click: bool) {
    let mut input = Input::default();
    for &key in keys {
        input.set_held(key, true);
    }
    input.set_button_held(MouseButton::Left, click);
    sim.resources.insert(input);
}

/// The scene with the player moved to `at` on the street before its body
/// is registered (the first step), settled for half a second.
fn standing_at(at: Vec2) -> (Sim, Vec<ComponentDumper>) {
    let (mut sim, dumpers) = load();
    let entity = player(&sim);
    sim.world.get::<&mut Transform>(entity).unwrap().position = Vec3::new(at.x, 1.0, at.y);
    sim.run(30).unwrap();
    (sim, dumpers)
}

/// Aims the view at `point` from where the body stands; the camera and
/// the errand pick it up on the next tick.
fn look_at(sim: &mut Sim, point: Vec3) {
    let entity = player(sim);
    let at = body(sim);
    let mut fp = sim.world.get::<&mut FirstPerson>(entity).unwrap();
    let to = point - (at + Vec3::Y * fp.eye_offset);
    // forward() is (-sin yaw cos pitch, sin pitch, -cos yaw cos pitch).
    fp.yaw = (-to.x).atan2(-to.z);
    fp.pitch = (to.y / to.length()).asin();
}

/// Walks (W, steering every tick) to `to` on the street, failing if it
/// doesn't get there in `seconds`.
fn walk_to(sim: &mut Sim, to: Vec2, seconds: u64) {
    for _ in 0..seconds * 60 {
        let at = body(sim);
        let left = to - Vec2::new(at.x, at.z);
        if left.length() < 0.1 {
            input(sim, &[], false);
            sim.run(10).unwrap();
            return;
        }
        {
            let entity = player(sim);
            let mut fp = sim.world.get::<&mut FirstPerson>(entity).unwrap();
            fp.yaw = (-left.x).atan2(-left.y);
            fp.pitch = 0.0;
        }
        input(sim, &[KeyCode::W], false);
        sim.run(1).unwrap();
    }
    panic!("walking to {to}: stuck at {}", body(sim));
}

/// Looks at `point`, then clicks: the button down for a tick and up for
/// the next.
fn click_at(sim: &mut Sim, point: Vec3) {
    look_at(sim, point);
    input(sim, &[], false);
    sim.run(2).unwrap();
    input(sim, &[], true);
    sim.run(1).unwrap();
    input(sim, &[], false);
    sim.run(1).unwrap();
}

/// Every part of the key `name`: (has a mesh shown, has a collider).
fn key_parts(sim: &Sim, name: &str) -> Vec<(bool, bool)> {
    sim.world
        .query::<(&ErrandKey, Option<&MeshRef>, Option<&Collider>)>()
        .iter()
        .filter(|(_, (k, ..))| k.name == name)
        .map(|(_, (_, mesh, collider))| (mesh.is_some_and(|m| m.visible), collider.is_some()))
        .collect()
}

/// Whether a ray from `from` toward `to` hits `name`'s part first.
fn ray_hits(sim: &Sim, from: Vec3, to: Vec3, name: &str) -> bool {
    let physics = sim.resources.get::<PhysicsState>().unwrap();
    physics
        .cast_ray(from, (to - from).normalize(), 3.0, Some(player(sim)))
        .unwrap()
        .is_some_and(|hit| hit.entity == named(sim, name))
}

#[test]
fn the_errand_starts_with_both_keys_out_and_both_doors_shut() {
    let (mut sim, _) = load();
    sim.run(2).unwrap();
    let e = errand(&sim);
    assert!(e.keys.is_empty() && e.opened.is_empty() && !e.done, "{e:?}");
    for key in ["shutter_key", "gate_key"] {
        let parts = key_parts(&sim, key);
        assert_eq!(parts.iter().filter(|(shown, _)| *shown).count(), 4, "{key}");
        assert_eq!(
            parts.iter().filter(|(_, sensor)| *sensor).count(),
            1,
            "{key}"
        );
    }
    // Everything that moves or is picked up is out of the light probes.
    for (_, (_, mesh)) in sim.world.query::<(&Door, &MeshRef)>().iter() {
        assert!(!mesh.in_light_probes);
    }
    for (_, (_, mesh)) in sim.world.query::<(&ErrandKey, &MeshRef)>().iter() {
        assert!(!mesh.in_light_probes);
    }
    // The closed curtain hides the gate key: the ray at it stops on it.
    assert!(ray_hits(
        &sim,
        Vec3::new(2.0, 1.0, -7.25),
        GATE_KEY,
        "shutter/curtain"
    ));
    assert_eq!(prompt(&sim), "");
}

#[test]
fn a_locked_door_rattles_and_says_so() {
    let (mut sim, dumpers) = standing_at(Vec2::new(0.6, -19.6));
    look_at(&mut sim, GATE);
    sim.run(2).unwrap();
    assert_eq!(errand(&sim).target, "door:gate");
    assert_eq!(prompt(&sim), open_prompt("gate"));
    click_at(&mut sim, GATE);
    let e = errand(&sim);
    assert!(e.opened.is_empty(), "{e:?}");
    assert_eq!(prompt(&sim), locked_notice("gate"));
    assert!(!door(&sim, "gate/right_leaf").open);
    // The rattle was played (on the player, placed at the click) on the
    // click's tick; the dump shows it then and clears it the tick after.
    let (mut sim2, _) = standing_at(Vec2::new(0.6, -19.6));
    look_at(&mut sim2, GATE);
    input(&mut sim2, &[], false);
    sim2.run(2).unwrap();
    input(&mut sim2, &[], true);
    sim2.run(1).unwrap();
    let world = engine_core::inspect::sim_to_json(&sim2, 1, &dumpers);
    let played: Vec<&Value> = world["entities"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["components"]["SoundsPlayed"]["clips"].as_array())
        .flatten()
        .collect();
    assert_eq!(played, vec![&Value::String(RATTLE.into())]);
    // The notice lasts two seconds, then the prompt is back.
    sim.run(2 * 60).unwrap();
    assert_eq!(prompt(&sim), open_prompt("gate"));
}

/// Holding the button does one thing, not everything the view sweeps
/// across: a key comes into view under a held button and stays put until
/// a fresh click.
#[test]
fn a_click_needs_a_fresh_press() {
    let (mut sim, _) = standing_at(Vec2::new(1.75, 7.4));
    look_at(&mut sim, Vec3::new(1.0, 1.6, 0.0));
    input(&mut sim, &[], true);
    sim.run(5).unwrap();
    look_at(&mut sim, SMALL_KEY);
    sim.run(30).unwrap();
    assert!(errand(&sim).keys.is_empty());
    assert_eq!(prompt(&sim), take_prompt("small key"));
    click_at(&mut sim, SMALL_KEY);
    assert_eq!(errand(&sim).keys, ["shutter_key"]);
}

/// Out of reach (2 m from the eye), a key is just a key.
#[test]
fn a_key_out_of_reach_is_not_taken() {
    let (mut sim, _) = standing_at(Vec2::new(0.0, 7.5));
    click_at(&mut sim, SMALL_KEY);
    assert!(errand(&sim).keys.is_empty());
    assert_eq!(prompt(&sim), "");
}

/// The whole errand, as a player would do it: the small key, the shutter,
/// the gate key, the gate, and through it into the yard. Returns the
/// finished run's world dump.
fn the_errand() -> (Sim, Value) {
    let (mut sim, dumpers) = standing_at(Vec2::new(1.75, 7.4));

    // 1. The small key on the cabinet.
    look_at(&mut sim, SMALL_KEY);
    sim.run(2).unwrap();
    assert_eq!(errand(&sim).target, "key:shutter_key");
    assert_eq!(prompt(&sim), take_prompt("small key"));
    click_at(&mut sim, SMALL_KEY);
    assert_eq!(errand(&sim).keys, ["shutter_key"]);
    assert_eq!(prompt(&sim), taken_notice("small key"));
    // Hidden, not despawned; its sensor is gone, so the ray passes.
    assert_eq!(key_parts(&sim, "shutter_key"), vec![(false, false); 4]);
    assert!(sim
        .world
        .query::<&ErrandKey>()
        .iter()
        .filter(|(_, k)| k.name == "shutter_key")
        .all(|(_, k)| k.taken));

    // 2. The shutter: walk to it, click it, and it rolls up.
    walk_to(&mut sim, Vec2::new(1.9, -7.5), 25);
    click_at(&mut sim, CURTAIN);
    let e = errand(&sim);
    assert_eq!(e.opened, ["shutter"], "{e:?}");
    assert_eq!(prompt(&sim), unlocked_notice("shutter"));
    let closed = Vec3::from_array(door(&sim, "shutter/curtain").closed.unwrap().position);
    sim.run(60).unwrap();
    let rolling = transform(&sim, "shutter/curtain").position;
    assert!(rolling.y > 0.5 && rolling.y < 1.6, "{rolling}");
    sim.run(100).unwrap();
    let up = transform(&sim, "shutter/curtain").position;
    assert!((up - closed - Vec3::Y * 2.1).length() < 1e-4, "{up}");
    let curtain = named(&sim, "shutter/curtain");
    assert!(!sim.world.get::<&MeshRef>(curtain).unwrap().visible);
    assert!((door(&sim, "shutter/curtain").progress - 1.0).abs() < f32::EPSILON);
    // Its collider went up with it: the gate key on the door's handle is
    // what the ray finds now.
    assert!(ray_hits(
        &sim,
        Vec3::new(2.0, 1.0, -7.25),
        GATE_KEY,
        "gate_key/sensor"
    ));

    // 3. The gate key behind it.
    click_at(&mut sim, GATE_KEY);
    assert_eq!(errand(&sim).keys, ["shutter_key", "gate_key"]);
    assert_eq!(key_parts(&sim, "gate_key"), vec![(false, false); 4]);

    // 4. The gate: its leaves swing 70 degrees onto the yard about their
    // hinges, which stay put.
    walk_to(&mut sim, Vec2::new(0.6, -19.6), 25);
    click_at(&mut sim, GATE);
    sim.run(3 * 60 + 10).unwrap();
    let e = errand(&sim);
    assert_eq!(e.opened, ["shutter", "gate"]);
    assert!(e.done);
    for (leaf, hinge, degrees) in [
        ("right_leaf", 1.43f32, -70.0f32),
        ("left_leaf", -1.43, 70.0),
    ] {
        let t = transform(&sim, &format!("gate/{leaf}"));
        let turned = Quat::from_rotation_y(degrees.to_radians());
        assert!(
            t.rotation.angle_between(turned) < 1e-3,
            "{leaf}: {:?}",
            t.rotation
        );
        let at_hinge = t.position + t.rotation * Vec3::new(hinge, 0.0, 0.0);
        assert!(
            (at_hinge - Vec3::new(hinge, 0.0, -20.95)).length() < 1e-4,
            "{leaf}: {at_hinge}"
        );
        // Its free edge is in the yard.
        assert!(t.position.z < -22.0, "{leaf}: {}", t.position);
    }

    // 5. Through it, into the yard, which has walls.
    walk_to(&mut sim, Vec2::new(0.0, -25.0), 15);
    input(&mut sim, &[KeyCode::W, KeyCode::LeftShift], false);
    {
        let entity = player(&sim);
        let mut fp = sim.world.get::<&mut FirstPerson>(entity).unwrap();
        fp.yaw = 0.0;
    }
    sim.run(120).unwrap();
    let end = body(&sim);
    assert!(
        (end.z - (-30.0 + 0.1 + RADIUS)).abs() < 0.03 && (end.y - STANDING).abs() < 0.01,
        "the yard's back wall: {end}"
    );
    let world = engine_core::inspect::sim_to_json(&sim, 1, &dumpers);
    (sim, world)
}

#[test]
fn the_errand_opens_the_shutter_then_the_gate() {
    the_errand();
}

#[test]
fn the_errand_is_deterministic() {
    assert_eq!(the_errand().1, the_errand().1);
}

/// Once the gate's open the yard is in reach, and closed: jogging at its
/// sides and corners from its middle, the body stays inside its walls and
/// out of the alley's buildings either side of the gate.
#[test]
fn the_yard_holds_the_player_in() {
    for toward in [
        Vec2::new(-20.0, -25.5),
        Vec2::new(20.0, -25.5),
        Vec2::new(0.0, -40.0),
        Vec2::new(-20.0, -35.0),
        Vec2::new(20.0, -35.0),
        Vec2::new(-20.0, -18.0),
        Vec2::new(20.0, -18.0),
        Vec2::new(-8.0, -10.0),
        Vec2::new(8.0, -10.0),
    ] {
        let (mut sim, _) = load();
        for (_, d) in sim.world.query::<&mut Door>().iter() {
            d.open = true;
        }
        let entity = player(&sim);
        sim.world.get::<&mut Transform>(entity).unwrap().position = Vec3::new(0.0, 1.0, -25.5);
        {
            let mut fp = sim.world.get::<&mut FirstPerson>(entity).unwrap();
            let to = toward - Vec2::new(0.0, -25.5);
            fp.yaw = (-to.x).atan2(-to.y);
        }
        sim.run(4 * 60).unwrap();
        for _ in 0..16 {
            input(
                &mut sim,
                &[KeyCode::W, KeyCode::LeftShift, KeyCode::Space],
                false,
            );
            sim.run(15).unwrap();
            input(&mut sim, &[KeyCode::W, KeyCode::LeftShift], false);
            sim.run(15).unwrap();
        }
        let end = body(&sim);
        let in_yard = end.x.abs() < 12.0 - 0.1 && end.z > -30.0 + 0.1 && end.z < -21.0;
        let in_gateway = end.x.abs() < 1.5 && end.z < -20.0;
        assert!(in_yard || in_gateway, "toward {toward}: got to {end}");
        // It got to a wall, and stopped there.
        let to_wall = (12.0 - end.x.abs()).min(end.z + 30.0).min(-21.0 - end.z);
        assert!(
            to_wall < 0.5,
            "toward {toward}: stopped at {end}, short of a wall"
        );
    }
}

#[test]
fn a_key_a_little_off_the_view_centre_is_still_found() {
    let (mut sim, _) = standing_at(Vec2::new(1.75, 7.4));
    // 6 degrees off the key, down and to the side, which a ray
    // straight ahead misses.
    look_at(&mut sim, SMALL_KEY);
    {
        let entity = player(&sim);
        let mut fp = sim.world.get::<&mut FirstPerson>(entity).unwrap();
        fp.pitch -= 4.3_f32.to_radians();
        fp.yaw += 4.3_f32.to_radians();
    }
    sim.run(2).unwrap();
    assert_eq!(errand(&sim).target, "key:shutter_key");
    // Further off is too far.
    {
        let entity = player(&sim);
        let mut fp = sim.world.get::<&mut FirstPerson>(entity).unwrap();
        fp.pitch -= 7.0_f32.to_radians();
    }
    sim.run(2).unwrap();
    assert_eq!(errand(&sim).target, "");
}
