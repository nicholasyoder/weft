//! Lighting the fire (M3), headless with the game's own registry: no
//! window, GPU, or asset store. `Input` is injected the way the live loop
//! would, the view is aimed by setting the controller's yaw and pitch, and
//! "all the wood gathered" is set up by taking the logs out of the world
//! (the gathering itself is `tests/firewood.rs`'s job).

use std::path::Path;

use campsite::fire::{
    kelvin_to_linear, EmberLog, Fire, FireCrackle, FireLight, FireParticles, FirePrompt,
    GATHER_PROMPT, LIGHT_PROMPT,
};
use campsite::firewood::{Firewood, Gatherer};
use campsite::first_person::FirstPerson;
use engine_audio::AudioSource;
use engine_core::sim::Sim;
use engine_core::{Input, KeyCode, Transform};
use engine_render::{Light, Material, MeshRef, ParticleEmitter, Text};
use glam::{Vec2, Vec3};

const DT: f32 = 1.0 / 60.0;

fn load_seeded(seed: u64) -> Sim {
    let (components, systems) = campsite::registry();
    let scene = Path::new(env!("CARGO_MANIFEST_DIR")).join("scenes/campsite.toml");
    engine_scene::load(&scene, seed, &components, &systems)
        .unwrap_or_else(|e| panic!("{e:?}"))
        .0
}

fn player(sim: &Sim) -> hecs::Entity {
    let mut q = sim.world.query::<&FirstPerson>();
    let (entity, _) = q.iter().next().expect("no player");
    entity
}

fn fire(sim: &Sim) -> Fire {
    let mut q = sim.world.query::<&Fire>();
    let mut it = q.iter();
    let (_, fire) = it.next().expect("no fire");
    assert!(it.next().is_none());
    fire.clone()
}

fn light(sim: &Sim) -> Light {
    let mut q = sim.world.query::<(&FireLight, &Light)>();
    let mut it = q.iter();
    let (_, (_, light)) = it.next().expect("no fire light");
    assert!(it.next().is_none());
    *light
}

fn prompt(sim: &Sim) -> String {
    let mut q = sim.world.query::<(&FirePrompt, &Text)>();
    let (_, (_, text)) = q.iter().next().expect("no fire prompt");
    text.content.clone()
}

fn emitters(sim: &Sim) -> Vec<ParticleEmitter> {
    sim.world
        .query::<(&FireParticles, &ParticleEmitter)>()
        .iter()
        .map(|(_, (_, e))| e.clone())
        .collect()
}

fn crackle(sim: &Sim) -> AudioSource {
    let mut q = sim.world.query::<(&FireCrackle, &AudioSource)>();
    let (_, (_, source)) = q.iter().next().expect("no crackle");
    source.clone()
}

/// The pit's logs: (slot, shown, emissive, color), in slot order.
fn ember_logs(sim: &Sim) -> Vec<(u32, bool, [f32; 3], [f32; 3])> {
    let mut logs: Vec<_> = sim
        .world
        .query::<(&EmberLog, &Material, Option<&MeshRef>)>()
        .iter()
        .map(|(_, (log, m, mesh))| (log.slot, mesh.is_some(), m.emissive, m.color))
        .collect();
    logs.sort_by_key(|l| l.0);
    logs
}

fn hold(sim: &mut Sim, keys: &[KeyCode]) {
    let mut input = Input::default();
    for &key in keys {
        input.set_held(key, true);
    }
    sim.resources.insert(input);
}

/// Picks up `n` logs without walking: they leave the world and count as
/// gathered, exactly as `firewood_system` leaves things.
fn gather(sim: &mut Sim, n: u32) {
    let mut logs: Vec<hecs::Entity> = sim
        .world
        .query::<&Firewood>()
        .iter()
        .map(|(e, _)| e)
        .collect();
    logs.sort_by_key(|e| e.to_bits());
    for log in logs.into_iter().take(n as usize) {
        sim.world.despawn(log).unwrap();
    }
    let entity = player(sim);
    sim.world.get::<&mut Gatherer>(entity).unwrap().gathered += n;
}

/// The scene with the player standing `distance` m south of the pit
/// (toward the open side, +Z), settled.
fn by_the_pit(distance: f32) -> Sim {
    let mut sim = load_seeded(1);
    let entity = player(&sim);
    sim.world.get::<&mut Transform>(entity).unwrap().position = Vec3::new(0.0, 1.0, distance);
    sim.run(30).unwrap();
    sim
}

/// Aims the view at `point` from where the body stands now.
fn look_at(sim: &mut Sim, point: Vec3) {
    let entity = player(sim);
    let body = sim.world.get::<&Transform>(entity).unwrap().position;
    let mut fp = sim.world.get::<&mut FirstPerson>(entity).unwrap();
    let to = point - (body + Vec3::Y * fp.eye_offset);
    fp.yaw = (-to.x).atan2(-to.z);
    fp.pitch = to.y.atan2(Vec2::new(to.x, to.z).length());
}

/// The middle of the pit's stone rim nearest the player.
const RIM: Vec3 = Vec3::new(0.0, 0.25, 0.6);
const AWAY: Vec3 = Vec3::new(3.0, 0.0, 3.0);

/// A press-and-release of E.
fn press_e(sim: &mut Sim) {
    hold(sim, &[KeyCode::E]);
    sim.step().unwrap();
    hold(sim, &[]);
    sim.step().unwrap();
}

#[test]
fn the_fire_starts_out_with_every_part_off() {
    let mut sim = load_seeded(1);
    sim.run(5).unwrap();
    let f = fire(&sim);
    assert!(!f.lit);
    assert_eq!(f.lit_tick, None);
    assert_eq!(f.noise, None);
    assert_eq!(light(&sim).intensity, 0.0);
    let emitters = emitters(&sim);
    assert_eq!(emitters.len(), 2, "flames and sparks");
    assert!(emitters.iter().all(|e| !e.emitting && e.age == 0.0));
    assert!(!crackle(&sim).playing);
    let logs = ember_logs(&sim);
    assert_eq!(logs.iter().map(|l| l.0).collect::<Vec<_>>(), [0, 1, 2, 3]);
    assert!(logs
        .iter()
        .all(|&(_, shown, emissive, color)| !shown && emissive == [0.0; 3] && color == [1.0; 3]));
    assert_eq!(prompt(&sim), "");
}

/// Each log picked up appears in the pit, in slot order, unlit.
#[test]
fn gathered_logs_appear_in_the_pit() {
    let mut sim = load_seeded(1);
    sim.step().unwrap();
    for n in 1..=4 {
        gather(&mut sim, 1);
        sim.step().unwrap();
        let shown: Vec<bool> = ember_logs(&sim).iter().map(|l| l.1).collect();
        assert_eq!(shown, (0..4).map(|slot| slot < n).collect::<Vec<_>>());
        assert!(!fire(&sim).lit);
    }
    assert!(ember_logs(&sim).iter().all(|l| l.2 == [0.0; 3]));
}

/// Before the wood is in, the pit says so and E does nothing; with it in,
/// the prompt says E lights it; looking away clears it either way.
#[test]
fn the_prompt_at_the_pit_waits_on_all_the_wood() {
    let mut sim = by_the_pit(1.6);
    look_at(&mut sim, RIM);
    sim.step().unwrap();
    assert_eq!(prompt(&sim), GATHER_PROMPT);
    press_e(&mut sim);
    assert!(!fire(&sim).lit, "lit without the wood");

    gather(&mut sim, 3);
    sim.step().unwrap();
    assert_eq!(prompt(&sim), GATHER_PROMPT, "3/4 isn't enough");
    press_e(&mut sim);
    assert!(!fire(&sim).lit, "lit with 3/4 of the wood");

    gather(&mut sim, 1);
    sim.step().unwrap();
    assert_eq!(prompt(&sim), LIGHT_PROMPT);
    // Centred on the pixel the prompt names, 0.5 em a glyph.
    let x = {
        let mut q = sim.world.query::<(&FirePrompt, &Text)>();
        let (_, (p, text)) = q.iter().next().unwrap();
        assert_eq!(p.centre, 640.0);
        text.x
    };
    assert_eq!(x, 640.0 - LIGHT_PROMPT.len() as f32 * 0.25 * 28.0);

    look_at(&mut sim, AWAY);
    sim.step().unwrap();
    assert_eq!(prompt(&sim), "");

    // Out of reach: 3.5 m back, looking straight at it.
    let mut sim = by_the_pit(3.5);
    gather(&mut sim, 4);
    look_at(&mut sim, RIM);
    sim.step().unwrap();
    assert_eq!(prompt(&sim), "");
    press_e(&mut sim);
    assert!(!fire(&sim).lit, "lit from out of reach");
}

/// One fresh press at the pit lights it and switches every part on; E
/// held from before doesn't. Light and embers ramp up over `catch_time`.
#[test]
fn a_fresh_press_at_the_pit_lights_the_fire() {
    let mut sim = by_the_pit(1.6);
    gather(&mut sim, 4);

    // E pressed looking away, then held while turning to the pit.
    look_at(&mut sim, AWAY);
    hold(&mut sim, &[KeyCode::E]);
    sim.run(5).unwrap();
    look_at(&mut sim, RIM);
    sim.run(10).unwrap();
    assert_eq!(prompt(&sim), LIGHT_PROMPT);
    assert!(!fire(&sim).lit, "a held E lit the fire");

    hold(&mut sim, &[]);
    sim.step().unwrap();
    hold(&mut sim, &[KeyCode::E]);
    sim.step().unwrap();
    let lit = fire(&sim);
    assert!(lit.lit);
    let lit_tick = lit.lit_tick.expect("no lit_tick");
    assert_eq!(lit_tick, sim.tick - 1, "lit on the tick E went down");
    assert_eq!(prompt(&sim), "", "a lit fire has no prompt");
    assert!(emitters(&sim).iter().all(|e| e.emitting));
    assert!(crackle(&sim).playing);
    assert!(ember_logs(&sim).iter().all(|l| l.1), "every log in the pit");

    // Catching: barely anything at first, full strength after 3 s.
    let early = light(&sim).intensity;
    assert!(early < 0.01 * lit.intensity, "{early}");
    hold(&mut sim, &[]);
    sim.run(200).unwrap();
    let f = fire(&sim);
    let burning = light(&sim).intensity;
    let (lo, hi) = (
        f.intensity * (1.0 - f.flicker),
        f.intensity * (1.0 + f.flicker),
    );
    assert!((lo..=hi).contains(&burning), "{burning}");
    // The emitters' runs started at lighting and the particles system
    // advances them.
    let age = (sim.tick - lit_tick) as f32 * DT;
    for e in emitters(&sim) {
        assert!((e.age - age).abs() < 2.0 * DT, "{} vs {age}", e.age);
    }
    for (_, _, emissive, color) in ember_logs(&sim) {
        assert!(emissive[0] >= f.ember[0] * (1.0 - f.ember_flicker) - 1e-4);
        assert!(emissive[0] <= f.ember[0] * (1.0 + f.ember_flicker) + 1e-4);
        assert!(emissive[0] > emissive[1] && emissive[1] > emissive[2]);
        assert_eq!(color, f.charred);
    }
}

/// Once it's lit, more presses at the pit change nothing: it isn't
/// re-lit, its runs don't restart, and nothing fails.
#[test]
fn pressing_e_at_a_lit_fire_does_nothing() {
    let mut sim = by_the_pit(1.6);
    gather(&mut sim, 4);
    look_at(&mut sim, RIM);
    sim.step().unwrap();
    press_e(&mut sim);
    let lit_tick = fire(&sim).lit_tick.unwrap();
    sim.run(60).unwrap();
    let ages: Vec<f32> = emitters(&sim).iter().map(|e| e.age).collect();
    for _ in 0..5 {
        press_e(&mut sim);
        assert_eq!(prompt(&sim), "");
    }
    let f = fire(&sim);
    assert!(f.lit);
    assert_eq!(f.lit_tick, Some(lit_tick));
    for (e, before) in emitters(&sim).iter().zip(ages) {
        assert!(e.emitting && e.age > before, "the run restarted");
    }
    assert!(crackle(&sim).playing);
}

/// A burning fire's light over `ticks`, from a fire authored lit.
fn flicker(seed: u64, ticks: usize) -> Vec<Light> {
    let mut sim = load_seeded(seed);
    for (_, f) in sim.world.query::<&mut Fire>().iter() {
        f.lit = true;
    }
    (0..ticks)
        .map(|_| {
            sim.step().unwrap();
            light(&sim)
        })
        .collect()
}

/// The flicker is a function of the seed, stays within its designed
/// swing and color range, moves at a few hertz (not white noise per
/// tick), and really does vary.
#[test]
fn the_flicker_is_seeded_bounded_and_lively() {
    let f = fire(&load_seeded(1));
    let a = flicker(1, 1200);
    assert_eq!(a, flicker(1, 1200), "same seed, different flicker");
    assert_ne!(a, flicker(2, 1200), "the seed doesn't reach the flicker");

    let intensity: Vec<f32> = a.iter().map(|l| l.intensity).collect();
    let (lo, hi) = (
        f.intensity * (1.0 - f.flicker),
        f.intensity * (1.0 + f.flicker),
    );
    assert!(intensity
        .iter()
        .all(|i| (lo - 1e-4..=hi + 1e-4).contains(i)));
    let [_, g_cool, b_cool] = kelvin_to_linear(f.kelvin[0]);
    let [_, g_hot, b_hot] = kelvin_to_linear(f.kelvin[1]);
    for l in &a {
        assert_eq!(l.color[0], 1.0);
        assert!(
            (g_cool - 1e-4..=g_hot + 1e-4).contains(&l.color[1]),
            "{:?}",
            l.color
        );
        assert!(
            (b_cool - 1e-4..=b_hot + 1e-4).contains(&l.color[2]),
            "{:?}",
            l.color
        );
    }

    // It uses a good share of its swing, both ways.
    let mean = intensity.iter().sum::<f32>() / intensity.len() as f32;
    let sd =
        (intensity.iter().map(|i| (i - mean).powi(2)).sum::<f32>() / intensity.len() as f32).sqrt();
    assert!(
        (mean - f.intensity).abs() < 0.1 * f.intensity,
        "mean {mean}"
    );
    assert!(sd > 0.15 * f.intensity * f.flicker, "sd {sd}");
    let (min, max) = intensity
        .iter()
        .fold((f32::MAX, f32::MIN), |(a, b), &i| (a.min(i), b.max(i)));
    assert!(max - min > f.intensity * f.flicker, "{min}..{max}");

    // Smooth from tick to tick: a step is a small part of the swing.
    let swing = 2.0 * f.intensity * f.flicker;
    let biggest_step = intensity
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max);
    assert!(biggest_step < 0.15 * swing, "step {biggest_step}");

    // A few hertz: count the light's peaks over the 20 s.
    let peaks = intensity
        .windows(3)
        .filter(|w| w[1] > w[0] && w[1] >= w[2])
        .count() as f32
        / 20.0;
    assert!((2.0..=10.0).contains(&peaks), "{peaks} peaks a second");

    // Hotter when brighter.
    let brightest = a
        .iter()
        .max_by(|x, y| x.intensity.total_cmp(&y.intensity))
        .unwrap();
    let dimmest = a
        .iter()
        .min_by(|x, y| x.intensity.total_cmp(&y.intensity))
        .unwrap();
    assert!(brightest.color[1] > dimmest.color[1]);
}

/// The dump shows the fire's state, for `inspect`.
#[test]
fn the_dump_shows_the_fire() {
    let (components, systems) = campsite::registry();
    let scene = Path::new(env!("CARGO_MANIFEST_DIR")).join("scenes/campsite.toml");
    let (mut sim, dumpers) =
        engine_scene::load(&scene, 1, &components, &systems).unwrap_or_else(|e| panic!("{e:?}"));
    for (_, f) in sim.world.query::<&mut Fire>().iter() {
        f.lit = true;
        f.lit_tick = Some(0);
    }
    sim.run(10).unwrap();
    let dump = engine_core::inspect::sim_to_json(&sim, 1, &dumpers);
    let pit = dump["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["components"].get("Fire").is_some())
        .expect("no Fire in the dump");
    assert_eq!(pit["components"]["SceneName"], "fire_pit");
    let f = &pit["components"]["Fire"];
    assert_eq!(f["lit"], true);
    assert_eq!(f["lit_tick"], 0);
    assert!(f["noise"]["value"].is_number());
}
