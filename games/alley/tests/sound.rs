//! The sounds placed in the alley (M3, ADR-0062), headless with the game's
//! own registry: no window, GPU or asset store ("audio" plays nothing
//! without a backend, but writes `AudioHeard` for every placed source and
//! `SoundsPlayed` for the one-shots, which is what these read). The player
//! is placed by moving its body before the first step, and walked and
//! clicked with injected `Input`, as in errand.rs.

use std::path::Path;

use alley::errand::Errand;
use alley::nightfall::LightsOn;
use alley::rat::{Rat, RatState};
use engine_audio::{AudioSource, SoundsPlayed};
use engine_controller::FirstPerson;
use engine_core::inspect::ComponentDumper;
use engine_core::sim::Sim;
use engine_core::{Input, KeyCode, MouseButton, Transform};
use glam::{Vec2, Vec3};
use serde_json::Value;

/// The store hashes the scene names (assets-src/audio.toml).
const CITY: &str = "5022f43453b7b056f9679979a1c61816cca5b28e61cdc4c952d17e38b135fb17";
const STREET: &str = "1fe108257a0087919f122e8a644a313896b552b71915a7b881f63dc8b6ca78b2";
const FAR: &str = "e6eb48ef8236dbf1beef1d265735d86063cd674567ab9ac8fb3f8574f23f8753";
const HUM: &str = "e2fc2895e175ce56e58c369d41624f685be5467732a2aec531498b4521971960";
const FAN: &str = "51077be9e14150cac95dd2d53568208cfbee500fd519246016bfc716505f2bec";
const BUZZ: &str = "fca504b9767a7024f8cbd37bc293bb2eb034732d17e3ea9b000b8ca91eda274b";
const SHUTTER_ROLL: &str = "4f2a2246c3fe24f3df18483f509170fcb35b8e31f0185e20d6b561463c587900";
const GATE_CREAK: &str = "c28597c0f68cb6a2fdd052cdcb5acfa71e0edb1906184f0555bdee5c5e8e8542";
const SQUEAK: &str = "03aa2f3cc2145bf60fd044780410112b1ad0161e5d884f2a1d72467af3ec9731";

/// A point on the shutter's curtain and on the gate (errand.rs).
const CURTAIN: Vec3 = Vec3::new(3.0, 1.2, -7.6);
const GATE: Vec3 = Vec3::new(0.6, 1.3, -20.95);

/// The lamps in the alley, which a player walks under, and the times they
/// switch on (LightsOn, props.toml).
const LAMPS: &[(&str, f32)] = &[
    ("corner_lamp", 6.0),
    ("lamp_west", 10.0),
    ("lamp_east", 10.0),
    ("lamp_west_2", 10.0),
    ("lamp_east_2", 10.0),
];

fn scene() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("scenes/alley.toml")
}

fn load() -> (Sim, Vec<ComponentDumper>) {
    let (components, systems) = alley::registry();
    engine_scene::load(&scene(), 1, &components, &systems).unwrap_or_else(|e| panic!("{e:?}"))
}

fn player(sim: &Sim) -> hecs::Entity {
    let mut q = sim.world.query::<&FirstPerson>();
    let (entity, _) = q.iter().next().expect("no player");
    entity
}

fn body(sim: &Sim) -> Vec3 {
    sim.world.get::<&Transform>(player(sim)).unwrap().position
}

/// The scene with the player's body moved to `at` before physics
/// registers it.
fn standing_at(at: Vec2) -> (Sim, Vec<ComponentDumper>) {
    let (sim, dumpers) = load();
    let entity = player(&sim);
    sim.world.get::<&mut Transform>(entity).unwrap().position = Vec3::new(at.x, 1.0, at.y);
    (sim, dumpers)
}

fn dump(sim: &Sim, dumpers: &[ComponentDumper]) -> Value {
    engine_core::inspect::sim_to_json(sim, 1, dumpers)
}

fn component<'a>(world: &'a Value, name: &str, component: &str) -> &'a Value {
    let entity = world["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["components"]["SceneName"] == name)
        .unwrap_or_else(|| panic!("no entity '{name}'"));
    &entity["components"][component]
}

fn position(world: &Value, name: &str) -> Vec3 {
    let p = &component(world, name, "Transform")["position"];
    Vec3::new(
        p[0].as_f64().unwrap() as f32,
        p[1].as_f64().unwrap() as f32,
        p[2].as_f64().unwrap() as f32,
    )
}

fn heard(world: &Value, name: &str, field: &str) -> f32 {
    component(world, name, "AudioHeard")[field]
        .as_f64()
        .unwrap_or_else(|| {
            panic!(
                "{name} isn't heard: {}",
                component(world, name, "AudioHeard")
            )
        }) as f32
}

/// Every entity's `(SceneName, AudioSource)`, in entity order.
fn sources(world: &Value) -> Vec<(String, Value)> {
    world["entities"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| {
            let c = &e["components"];
            Some((
                c["SceneName"].as_str()?.to_string(),
                c.get("AudioSource")?.clone(),
            ))
        })
        .collect()
}

/// The clips every entity played this tick.
fn played(world: &Value) -> Vec<String> {
    world["entities"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["components"]["SoundsPlayed"]["clips"].as_array())
        .flatten()
        .map(|c| c.as_str().unwrap().to_string())
        .collect()
}

/// How many one-shots played this tick, without dumping the world.
fn one_shots(sim: &Sim) -> usize {
    let mut q = sim.world.query::<&SoundsPlayed>();
    q.iter().map(|(_, s)| s.clips.len()).sum()
}

fn input(sim: &mut Sim, keys: &[KeyCode], click: bool) {
    let mut input = Input::default();
    for &key in keys {
        input.set_held(key, true);
    }
    input.set_button_held(MouseButton::Left, click);
    sim.resources.insert(input);
}

/// Aims the view at `point` from where the body stands.
fn look_at(sim: &mut Sim, point: Vec3) {
    let entity = player(sim);
    let at = body(sim);
    let mut fp = sim.world.get::<&mut FirstPerson>(entity).unwrap();
    let to = point - (at + Vec3::Y * fp.eye_offset);
    fp.yaw = (-to.x).atan2(-to.z);
    fp.pitch = (to.y / to.length()).asin();
}

/// Every sound in the scene, where it is: the city bed unplaced; the
/// street's traffic out past the fence and the far traffic past the gate;
/// a hum at the middle of each aircon unit, on the alley side of its wall,
/// the one by the shutter with the other recording; and a buzz at the bulb
/// of every lamp (its light), stopped until the lamp's on.
#[test]
fn the_sounds_are_placed_where_their_things_are() {
    let (mut sim, dumpers) = load();
    sim.run(1).unwrap();
    let world = dump(&sim, &dumpers);

    let city = component(&world, "city", "AudioSource");
    assert_eq!(city["clip"], CITY);
    assert!(
        component(&world, "city", "AudioSpatial").is_null(),
        "the bed is unplaced"
    );
    assert!(component(&world, "city", "Transform").is_null());

    let street = position(&world, "street_sound");
    assert_eq!(
        component(&world, "street_sound", "AudioSource")["clip"],
        STREET
    );
    assert!(
        street.z > 21.22 + 3.0 && street.x.abs() < 3.0,
        "out in the cross street: {street}"
    );
    let yard = position(&world, "yard_sound");
    assert_eq!(component(&world, "yard_sound", "AudioSource")["clip"], FAR);
    assert!(
        yard.z < -21.0 - 3.0 && yard.x.abs() < 3.0,
        "past the gate: {yard}"
    );

    for (unit, clip) in [("aircon", HUM), ("aircon_2", FAN), ("aircon_3", HUM)] {
        let hum = format!("{unit}/hum");
        assert_eq!(
            component(&world, &hum, "AudioSource")["clip"],
            clip,
            "{hum}"
        );
        assert_eq!(
            component(&world, &hum, "AudioSource")["playing"],
            true,
            "{hum}"
        );
        let at = position(&world, &hum);
        let unit_at = position(&world, &format!("{unit}/body"));
        assert!((at - unit_at).length() < 0.7, "{hum}: {at} on {unit_at}");
        assert!(
            (2.7..2.85).contains(&at.x.abs()) && at.x.signum() == unit_at.x.signum(),
            "{hum}: 20 cm out from the wall it hangs on: {at}"
        );
        assert!((at.z - unit_at.z).abs() < 0.6, "{hum}: {at}");
    }

    let buzzes: Vec<String> = sources(&world)
        .into_iter()
        .filter(|(_, s)| s["clip"] == BUZZ)
        .map(|(name, _)| name)
        .collect();
    for (lamp, _) in LAMPS {
        let buzz = format!("{lamp}/buzz");
        assert!(buzzes.contains(&buzz), "{buzz} in {buzzes:?}");
        let light = position(&world, &format!("{lamp}/light"));
        assert!(
            (position(&world, &buzz) - light).length() < 1e-3,
            "{buzz} at the bulb"
        );
        // Short range: a few metres around the bulb.
        let spatial = component(&world, &buzz, "AudioSpatial");
        assert!(
            spatial["max_distance"].as_f64().unwrap() <= 8.0,
            "{buzz}: {spatial}"
        );
        assert_eq!(
            component(&world, &buzz, "AudioSource")["playing"],
            false,
            "{buzz}: off at dusk"
        );
    }
}

/// A lamp's buzz starts in the tick its light comes on, and every lamp's
/// buzz plays exactly while it's on.
#[test]
fn the_lamps_buzz_once_they_are_on() {
    let (mut sim, dumpers) = load();
    // The buzz shares its lamp's LightsOn (the prefab's, on every part).
    let mut started = std::collections::HashMap::new();
    for tick in 1..=11 * 60 {
        sim.run(1).unwrap();
        for (entity, (switch, source)) in sim.world.query::<(&LightsOn, &AudioSource)>().iter() {
            assert_eq!(source.playing, switch.on, "{entity:?} at tick {tick}");
            if switch.on {
                started.entry(format!("{entity:?}")).or_insert(tick);
            }
        }
    }
    let world = dump(&sim, &dumpers);
    for (lamp, at) in LAMPS {
        let buzz = world["entities"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["components"]["SceneName"] == format!("{lamp}/buzz"))
            .unwrap();
        let tick = started[buzz["entity"].as_str().unwrap()];
        assert_eq!(
            tick as f32,
            (at * 60.0).round(),
            "{lamp} switched on at tick {tick}"
        );
    }
}

/// Walking up the west side of the alley from its middle to the aircon
/// unit by the mouth, the unit's hum grows steadily louder and stays on
/// the right; the street's traffic grows with it, and the far traffic past
/// the gate fades.
#[test]
fn a_hum_grows_louder_approaching_it() {
    let (mut sim, dumpers) = standing_at(Vec2::new(-1.5, 0.0));
    sim.run(30).unwrap();
    {
        let entity = player(&sim);
        let mut fp = sim.world.get::<&mut FirstPerson>(entity).unwrap();
        fp.yaw = std::f32::consts::PI; // facing +Z, toward the mouth
        fp.pitch = 0.0;
    }
    let mut last: Option<(f32, f32, f32)> = None;
    let mut steps = 0;
    while body(&sim).z < 15.5 {
        input(&mut sim, &[KeyCode::W], false);
        sim.run(30).unwrap();
        let world = dump(&sim, &dumpers);
        let hum = heard(&world, "aircon/hum", "gain");
        let street = heard(&world, "street_sound", "gain");
        let yard = heard(&world, "yard_sound", "gain");
        // West, so on the right, facing the mouth.
        assert!(heard(&world, "aircon/hum", "pan") > 0.0, "on the right");
        if let Some((h, s, y)) = last {
            assert!(
                hum >= h && street > s && yard <= y,
                "at {}: {hum} {street} {yard}",
                body(&sim)
            );
        }
        last = Some((hum, street, yard));
        steps += 1;
        assert!(steps < 100, "stuck at {}", body(&sim));
    }
    let (hum, street, yard) = last.unwrap();
    assert!(hum > 0.7, "beside the unit: {hum}");
    assert!(street > 0.4, "{street}");
    assert_eq!(yard, 0.0);
    // Halfway, the hum was faint and the street a tenth of the way.
    let (mut mid, dumpers) = standing_at(Vec2::new(-1.5, 0.0));
    mid.run(2).unwrap();
    let world = dump(&mid, &dumpers);
    assert_eq!(heard(&world, "aircon/hum", "gain"), 0.0);
    assert!(heard(&world, "street_sound", "gain") < 0.2);
}

/// The city is loudest at the alley's openings: the street's at the
/// fence, the far traffic's at the gate; in the middle both are quiet.
#[test]
fn the_city_is_heard_through_the_openings() {
    let gains = |at: Vec2| {
        let (mut sim, dumpers) = standing_at(at);
        sim.run(2).unwrap();
        let world = dump(&sim, &dumpers);
        (
            heard(&world, "street_sound", "gain"),
            heard(&world, "yard_sound", "gain"),
        )
    };
    let fence = gains(Vec2::new(0.0, 19.6));
    let start = gains(Vec2::new(0.0, 17.0));
    let middle = gains(Vec2::new(0.0, 0.0));
    let gate = gains(Vec2::new(0.0, -19.8));
    assert!(
        fence.0 > 0.6 && fence.0 > start.0 && start.0 > middle.0,
        "{fence:?} {start:?} {middle:?}"
    );
    assert!(gate.1 > 0.7 && gate.1 > middle.1, "{gate:?} {middle:?}");
    assert!(middle.0 < 0.2 && middle.1 < 0.2, "{middle:?}");
    assert!(gate.0 < 0.05 && fence.1 == 0.0, "{gate:?} {fence:?}");
}

/// Opening a door plays its sound at the click: the shutter rolls, the
/// gate creaks. A click on a locked door still rattles (errand.rs).
#[test]
fn opening_a_door_plays_its_sound() {
    for (at, point, keys, clip) in [
        (
            Vec2::new(1.9, -7.5),
            CURTAIN,
            vec!["shutter_key"],
            SHUTTER_ROLL,
        ),
        (
            Vec2::new(0.6, -19.6),
            GATE,
            vec!["shutter_key", "gate_key"],
            GATE_CREAK,
        ),
    ] {
        let (mut sim, dumpers) = standing_at(at);
        sim.run(30).unwrap();
        {
            let entity = player(&sim);
            let mut errand = sim.world.get::<&mut Errand>(entity).unwrap();
            errand.keys = keys.iter().map(|k| k.to_string()).collect();
        }
        look_at(&mut sim, point);
        input(&mut sim, &[], false);
        sim.run(2).unwrap();
        input(&mut sim, &[], true);
        sim.run(1).unwrap();
        let world = dump(&sim, &dumpers);
        assert_eq!(played(&world), [clip], "{keys:?}");
        let errand = (*sim.world.get::<&Errand>(player(&sim)).unwrap()).clone();
        assert_eq!(errand.opened.len(), 1, "{errand:?}");
        // Once: the door is opening, so a second click does nothing.
        input(&mut sim, &[], false);
        sim.run(1).unwrap();
        input(&mut sim, &[], true);
        sim.run(1).unwrap();
        assert!(played(&dump(&sim, &dumpers)).is_empty());
    }
}

/// The rat squeaks once when it bolts, and not again on its run or once
/// it's hidden.
#[test]
fn the_rat_squeaks_when_it_bolts() {
    // The rat starts at z = 13.8 by the west wall; the player beside it.
    let (mut sim, dumpers) = standing_at(Vec2::new(-1.6, 13.0));
    sim.run(1).unwrap();
    let rat_entity = {
        let mut q = sim.world.query::<&Rat>();
        q.iter().next().expect("no rat").0
    };
    assert_eq!(
        sim.world.get::<&Rat>(rat_entity).unwrap().state,
        RatState::Flee
    );
    let world = dump(&sim, &dumpers);
    assert_eq!(played(&world), [SQUEAK]);
    let spatial = component(&world, "rat", "AudioSpatial");
    assert!(
        spatial["max_distance"].as_f64().unwrap() <= 15.0,
        "faint: {spatial}"
    );
    let mut squeaks = 1;
    let mut ticks = 0;
    while sim.world.get::<&Rat>(rat_entity).unwrap().state != RatState::Hidden {
        sim.run(1).unwrap();
        squeaks += one_shots(&sim);
        ticks += 1;
        assert!(ticks < 20 * 60, "the rat never hid");
    }
    for _ in 0..60 {
        sim.run(1).unwrap();
        squeaks += one_shots(&sim);
    }
    assert_eq!(squeaks, 1);
}

/// `alley mix` is deterministic and doesn't clip, with every placed sound
/// in it. Ignored by default: it needs the fetched store (assets-src/
/// audio.toml), which CI doesn't have. Run with
/// `cargo nextest run -p alley --run-ignored only`.
#[test]
#[ignore]
fn the_mix_is_deterministic_and_unclipped() {
    let dir = std::env::temp_dir().join(format!("alley-mix-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mix = |name: &str| {
        let out = dir.join(name);
        assert_cmd::Command::cargo_bin("alley")
            .unwrap()
            .args(["mix", "--to", out.to_str().unwrap(), "--ticks", "720"])
            .assert()
            .success();
        std::fs::read(out).unwrap()
    };
    let (a, b) = (mix("a.wav"), mix("b.wav"));
    assert_eq!(a, b);
    let samples: Vec<i16> = a[44..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|s| i16::from_le_bytes(*s))
        .collect();
    let peak = samples.iter().map(|s| s.unsigned_abs()).max().unwrap();
    assert!(peak > 1000 && peak < 32000, "peak {peak}");
    std::fs::remove_dir_all(dir).ok();
}
