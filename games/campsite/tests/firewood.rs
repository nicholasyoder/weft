//! Gathering firewood (M3), headless with the game's own registry: no
//! window, GPU, or asset store. `Input` is injected the way the live loop
//! would, and the view is aimed by setting the controller's yaw and pitch.

use std::path::Path;

use campsite::fire::EmberLog;
use campsite::firewood::{Firewood, FirewoodCounter, FirewoodPrompt, Gatherer, PROMPT};
use engine_controller::FirstPerson;
use engine_core::sim::Sim;
use engine_core::{Input, KeyCode, Transform};
use engine_physics::{Collider, PhysicsState};
use engine_render::{MeshRef, Text};
use glam::{Vec2, Vec3};
use serde_json::Value;

const STANDING: f32 = 0.915;

fn load() -> (Sim, Vec<engine_core::inspect::ComponentDumper>) {
    let (components, systems) = campsite::registry();
    let scene = Path::new(env!("CARGO_MANIFEST_DIR")).join("scenes/campsite.toml");
    engine_scene::load(&scene, 1, &components, &systems).unwrap_or_else(|e| panic!("{e:?}"))
}

fn player(sim: &Sim) -> hecs::Entity {
    let mut q = sim.world.query::<&FirstPerson>();
    let (entity, _) = q.iter().next().expect("no player");
    entity
}

fn gatherer(sim: &Sim) -> Gatherer {
    *sim.world.get::<&Gatherer>(player(sim)).unwrap()
}

fn text<M: hecs::Component>(sim: &Sim) -> String {
    let mut q = sim.world.query::<(&M, &Text)>();
    let mut it = q.iter();
    let (_, (_, text)) = it.next().expect("no such text");
    assert!(it.next().is_none());
    text.content.clone()
}

fn prompt(sim: &Sim) -> String {
    text::<FirewoodPrompt>(sim)
}

fn counter(sim: &Sim) -> String {
    text::<FirewoodCounter>(sim)
}

/// Every log still lying around, with the centre of its collider, in
/// entity order.
fn logs(sim: &Sim) -> Vec<(hecs::Entity, Vec3)> {
    let mut logs: Vec<_> = sim
        .world
        .query::<(&Firewood, &Transform, &Collider)>()
        .iter()
        .map(|(e, (_, t, c))| (e, t.position + t.rotation * c.offset))
        .collect();
    logs.sort_by_key(|(e, _)| e.to_bits());
    logs
}

fn hold(sim: &mut Sim, keys: &[KeyCode]) {
    let mut input = Input::default();
    for &key in keys {
        input.set_held(key, true);
    }
    sim.resources.insert(input);
}

/// Aims the view at `point` from where the body stands now. The camera
/// and the firewood system pick it up on the next tick.
fn look_at(sim: &mut Sim, point: Vec3) {
    let entity = player(sim);
    let body = sim.world.get::<&Transform>(entity).unwrap().position;
    let mut fp = sim.world.get::<&mut FirstPerson>(entity).unwrap();
    let to = point - (body + Vec3::Y * fp.eye_offset);
    // forward() is (−sin yaw cos pitch, sin pitch, −cos yaw cos pitch).
    fp.yaw = (-to.x).atan2(-to.z);
    fp.pitch = to.y.atan2(Vec2::new(to.x, to.z).length());
}

/// The scene with the player moved to `at` (on the ground) and settled.
fn standing_at(at: Vec2) -> Sim {
    let (mut sim, _) = load();
    let entity = player(&sim);
    sim.world.get::<&mut Transform>(entity).unwrap().position = Vec3::new(at.x, 1.0, at.y);
    sim.run(30).unwrap();
    sim
}

/// A spot `distance` metres from the log at `log`, horizontally, toward
/// the open side of the clearing (+Z).
fn beside(log: Vec3, distance: f32) -> Vec2 {
    Vec2::new(log.x, log.z + distance)
}

#[test]
fn the_scene_has_four_logs_and_a_counter_from_the_first_tick() {
    let (mut sim, _) = load();
    assert_eq!(logs(&sim).len(), 4);
    sim.step().unwrap();
    assert_eq!(gatherer(&sim).total, 4);
    assert_eq!(gatherer(&sim).gathered, 0);
    assert!(!gatherer(&sim).all_gathered());
    assert_eq!(counter(&sim), "Firewood 0/4");
    // The opening view is across the clearing, at no log.
    assert_eq!(prompt(&sim), "");
}

/// The logs lie on the ground, outside the fire pit, and their colliders
/// are sensors that only the camera's ray cares about.
#[test]
fn logs_lie_on_the_ground_around_the_clearing() {
    let (sim, _) = load();
    for (entity, centre) in logs(&sim) {
        let collider = sim.world.get::<&Collider>(entity).unwrap().clone();
        assert!(collider.sensor, "log at {centre} isn't a sensor");
        // Lying on its side, the 20 cm-thick log's box is centred 10 cm up.
        assert!((centre.y - 0.1).abs() < 0.01, "log centre at {centre}");
        let from_pit = Vec2::new(centre.x, centre.z).length();
        assert!(
            (1.5..6.0).contains(&from_pit),
            "log {from_pit} m from the pit"
        );
    }
}

#[test]
fn looking_at_a_log_within_reach_shows_the_prompt() {
    let (_, log) = logs(&standing_at(Vec2::ZERO))[0];
    let mut sim = standing_at(beside(log, 1.2));
    look_at(&mut sim, log);
    sim.step().unwrap();
    assert_eq!(prompt(&sim), PROMPT);

    // Looking away, from the same spot.
    look_at(&mut sim, log + Vec3::new(0.0, 0.0, 3.0));
    sim.step().unwrap();
    assert_eq!(prompt(&sim), "");

    // Looking straight at it from 3 m away: out of reach.
    let mut sim = standing_at(beside(log, 3.0));
    look_at(&mut sim, log);
    sim.step().unwrap();
    assert_eq!(prompt(&sim), "");
    // Walking up to it brings the prompt back.
    let mut sim = standing_at(beside(log, 1.4));
    look_at(&mut sim, log);
    sim.step().unwrap();
    assert_eq!(prompt(&sim), PROMPT);
}

/// Drawn meshes, leaving out the logs in the fire pit.
fn lying_meshes(sim: &Sim) -> usize {
    sim.world
        .query::<&MeshRef>()
        .without::<&EmberLog>()
        .iter()
        .count()
}

/// E picks up the log in view: it's gone from the world (so from the dump
/// and the renderer's drawables, until it shows up in the pit) and from physics, and the counter moves.
/// It takes a fresh press: E held down before the log came into view
/// doesn't pick it up.
#[test]
fn e_picks_up_the_log_in_view_once_per_press() {
    let (_, log) = logs(&standing_at(Vec2::ZERO))[0];
    let mut sim = standing_at(beside(log, 1.2));
    let (first, _) = logs(&sim)[0];
    let meshes = lying_meshes(&sim);

    // E pressed looking away, then held while turning to the log.
    look_at(&mut sim, log + Vec3::new(0.0, 0.0, 3.0));
    hold(&mut sim, &[KeyCode::E]);
    sim.run(5).unwrap();
    look_at(&mut sim, log);
    sim.run(10).unwrap();
    assert_eq!(prompt(&sim), PROMPT);
    assert!(sim.world.contains(first), "a held E picked the log up");
    assert_eq!(counter(&sim), "Firewood 0/4");

    // Let go and press again.
    hold(&mut sim, &[]);
    sim.step().unwrap();
    hold(&mut sim, &[KeyCode::E]);
    sim.step().unwrap();
    assert!(!sim.world.contains(first), "the log is still in the world");
    assert_eq!(logs(&sim).len(), 3);
    assert_eq!(lying_meshes(&sim), meshes - 1);
    // It reappears in the fire pit (src/fire.rs), as the first log there.
    let in_pit: Vec<u32> = sim
        .world
        .query::<(&EmberLog, &MeshRef)>()
        .iter()
        .filter(|(_, (_, mesh))| mesh.visible)
        .map(|(_, (log, _))| log.slot)
        .collect();
    assert_eq!(in_pit, [0]);
    assert_eq!(gatherer(&sim).gathered, 1);
    assert_eq!(gatherer(&sim).total, 4);
    assert_eq!(counter(&sim), "Firewood 1/4");
    assert_eq!(prompt(&sim), "");

    // Physics drops its body at the next step: the same ray now reaches
    // the ground under where it lay.
    sim.run(10).unwrap();
    assert_eq!(gatherer(&sim).gathered, 1, "the held E took a second log");
    let eye = sim.world.get::<&Transform>(player(&sim)).unwrap().position + Vec3::Y * 0.75;
    let state = sim.resources.get::<PhysicsState>().unwrap();
    let hit = state
        .cast_ray(eye, (log - eye).normalize(), 3.0, Some(player(&sim)))
        .unwrap()
        .expect("the ray hit nothing");
    assert!(hit.entity != first && hit.point.y.abs() < 1e-3, "{hit:?}");
}

/// Holds W toward each waypoint in turn until the body is within 10 cm of
/// it, the way a player would walk there.
fn walk_to(sim: &mut Sim, waypoints: &[Vec2]) {
    let entity = player(sim);
    for &to in waypoints {
        let mut ticks = 0;
        loop {
            let p = sim.world.get::<&Transform>(entity).unwrap().position;
            let left = to - Vec2::new(p.x, p.z);
            if left.length() < 0.1 {
                break;
            }
            ticks += 1;
            assert!(ticks < 600, "stuck at {p} on the way to {to}");
            {
                let mut fp = sim.world.get::<&mut FirstPerson>(entity).unwrap();
                fp.yaw = (-left.x).atan2(-left.y);
                fp.pitch = 0.0;
            }
            hold(sim, &[KeyCode::W]);
            sim.step().unwrap();
        }
    }
    hold(sim, &[]);
    sim.run(15).unwrap();
}

/// A whole playthrough of the step: walk round the clearing, pick up all
/// four logs, and the gathering is complete, which is the hook the fire
/// waits on. The dump shows the progress, so `inspect` can see it.
#[test]
fn all_four_logs_can_be_gathered_and_the_dump_shows_it() {
    let (mut sim, dumpers) = load();
    sim.run(30).unwrap();
    // A route round the props, to a spot ~1.1 m from each log in turn.
    let routes: [&[Vec2]; 4] = [
        &[Vec2::new(-0.9, 3.8)],
        &[Vec2::new(-3.0, 2.0), Vec2::new(-3.2, -0.6)],
        &[
            Vec2::new(-3.0, 2.0),
            Vec2::new(0.0, 3.4),
            Vec2::new(3.0, 3.0),
            Vec2::new(3.6, 0.8),
            Vec2::new(3.6, -1.6),
        ],
        &[Vec2::new(2.6, -3.6), Vec2::new(1.5, -3.6)],
    ];
    for (picked, route) in routes.into_iter().enumerate() {
        walk_to(&mut sim, route);
        let body = sim.world.get::<&Transform>(player(&sim)).unwrap().position;
        let &(log, centre) = logs(&sim)
            .iter()
            .min_by(|a, b| (a.1 - body).length().total_cmp(&(b.1 - body).length()))
            .unwrap();
        look_at(&mut sim, centre);
        sim.step().unwrap();
        assert_eq!(prompt(&sim), PROMPT, "no prompt at {body} for {centre}");
        hold(&mut sim, &[KeyCode::E]);
        sim.step().unwrap();
        hold(&mut sim, &[]);
        assert!(!sim.world.contains(log));
        assert_eq!(gatherer(&sim).gathered, picked as u32 + 1);
        assert_eq!(gatherer(&sim).all_gathered(), picked == 3);
    }
    assert!(logs(&sim).is_empty());
    assert_eq!(counter(&sim), "Firewood 4/4");

    let dump = engine_core::inspect::sim_to_json(&sim, 1, &dumpers);
    let entities = dump["entities"].as_array().unwrap();
    let with = |c: &str| -> Vec<&Value> {
        entities
            .iter()
            .filter(|e| e["components"].get(c).is_some())
            .collect()
    };
    assert!(with("Firewood").is_empty());
    let player = with("Gatherer");
    assert_eq!(player.len(), 1);
    assert_eq!(player[0]["components"]["Gatherer"]["gathered"], 4);
    assert_eq!(player[0]["components"]["Gatherer"]["total"], 4);
    assert_eq!(
        with("FirewoodCounter")[0]["components"]["Text"]["content"],
        "Firewood 4/4"
    );
}

/// The logs don't block the walk: their colliders are sensors, so the
/// player walks straight across one at standing height, with no step-up.
#[test]
fn the_player_walks_through_a_log() {
    let (_, log) = logs(&standing_at(Vec2::ZERO))[0];
    let mut sim = standing_at(beside(log, 1.5));
    let entity = player(&sim);
    sim.world.get::<&mut FirstPerson>(entity).unwrap().yaw = 0.0; // faces −Z, at the log
    hold(&mut sim, &[KeyCode::W]);
    let mut crossed = false;
    for _ in 0..120 {
        sim.step().unwrap();
        let p = sim.world.get::<&Transform>(entity).unwrap().position;
        assert!((p.y - STANDING).abs() < 0.01, "lifted to {p}");
        assert!((p.x - log.x).abs() < 0.01, "pushed aside to {p}");
        crossed |= p.z < log.z - 0.5;
    }
    assert!(crossed, "never got past the log at {log}");
}
