//! The campsite's birdsong: sparse, seeded one-shots. Headless, no asset
//! store needed: `audio` only records which clips fired (`SoundsPlayed`)
//! when there's no store to play them from.

use std::path::Path;

use assert_cmd::Command;
use campsite::birdsong::{birdsong_system, BirdCall, Birdsong};
use engine_audio::SoundsPlayed;
use engine_core::sim::Sim;
use engine_core::SoundEventQueue;

fn load(seed: u64) -> Sim {
    let (components, systems) = campsite::registry();
    let scene = Path::new(env!("CARGO_MANIFEST_DIR")).join("scenes/campsite.toml");
    engine_scene::load(&scene, seed, &components, &systems)
        .unwrap_or_else(|e| panic!("{e:?}"))
        .0
}

fn scene_song(sim: &Sim) -> Birdsong {
    let mut q = sim.world.query::<&Birdsong>();
    let mut it = q.iter();
    let (_, song) = it.next().expect("no Birdsong in the scene");
    assert!(it.next().is_none());
    song.clone()
}

/// Every call the scene's birds make in `seconds`, as (tick, clip).
fn calls(seed: u64, seconds: u64) -> Vec<(u64, String)> {
    let mut sim = load(seed);
    let mut heard = Vec::new();
    for _ in 0..seconds * 60 {
        sim.step().unwrap();
        for (_, played) in sim.world.query::<&SoundsPlayed>().iter() {
            for clip in &played.clips {
                heard.push((sim.tick, clip.clone()));
            }
        }
    }
    heard
}

#[test]
fn birds_call_every_four_to_fourteen_seconds_from_the_scene_list() {
    let song = scene_song(&load(1));
    let heard = calls(1, 300);
    // 300 s at a 4..14 s gap is 21..75 calls; the first comes within 14 s.
    assert!((21..=75).contains(&heard.len()), "{} calls", heard.len());
    assert!(
        heard[0].0 <= 14 * 60 + 1,
        "first call at tick {}",
        heard[0].0
    );
    for pair in heard.windows(2) {
        let gap = pair[1].0 - pair[0].0;
        assert!((4 * 60..=14 * 60).contains(&gap), "gap of {gap} ticks");
    }
    let clips: Vec<&str> = song.calls.iter().map(|c| c.clip.as_str()).collect();
    for (_, clip) in &heard {
        assert!(clips.contains(&clip.as_str()), "{clip}");
    }
    // Every recording gets used.
    for clip in clips {
        assert!(heard.iter().any(|(_, c)| c == clip), "{clip} never called");
    }
}

#[test]
fn the_chorus_is_fixed_by_the_seed() {
    assert_eq!(calls(1, 60), calls(1, 60));
    assert_ne!(calls(1, 60), calls(2, 60));
}

/// Each call's volume is its authored volume scaled by a "distance"
/// between `quietest` and 1.
#[test]
fn call_volumes_stay_between_quietest_and_full() {
    let song = Birdsong {
        calls: vec![
            BirdCall {
                clip: "a".into(),
                volume: 0.5,
            },
            BirdCall {
                clip: "b".into(),
                volume: 1.0,
            },
        ],
        min_gap: 0.1,
        max_gap: 0.2,
        quietest: 0.25,
        distance: None,
        height: [0.0, 0.0],
        next_call: None,
    };
    let mut sim = Sim::new(7, 1.0 / 60.0);
    sim.scheduler_mut().add_system("birdsong", birdsong_system);
    sim.world.spawn((song,));
    sim.run(600).unwrap();
    let events = &sim.resources.get::<SoundEventQueue>().unwrap().0;
    assert!(events.len() > 40, "{} calls", events.len());
    for event in events {
        let full = if event.clip == "a" { 0.5 } else { 1.0 };
        assert!(
            (full * 0.25..=full).contains(&event.volume),
            "{} at {}",
            event.clip,
            event.volume
        );
    }
}

/// With `distance`, each call is placed on a ring around the entity, at
/// a height from `height`.
#[test]
fn placed_calls_land_on_the_ring_around_the_birds() {
    let song = Birdsong {
        calls: vec![BirdCall {
            clip: "a".into(),
            volume: 1.0,
        }],
        min_gap: 0.1,
        max_gap: 0.2,
        quietest: 1.0,
        distance: Some([8.0, 20.0]),
        height: [3.0, 6.0],
        next_call: None,
    };
    let centre = glam::Vec3::new(1.0, 0.5, -2.0);
    let mut sim = Sim::new(7, 1.0 / 60.0);
    sim.scheduler_mut().add_system("birdsong", birdsong_system);
    sim.world.spawn((
        song,
        engine_core::Transform {
            position: centre,
            ..Default::default()
        },
    ));
    sim.run(600).unwrap();
    let events = &sim.resources.get::<SoundEventQueue>().unwrap().0;
    assert!(events.len() > 40, "{} calls", events.len());
    let (mut left, mut right) = (false, false);
    for event in events {
        let offset = event.position.expect("a placed call") - centre;
        let r = (offset.x * offset.x + offset.z * offset.z).sqrt();
        assert!((8.0 - 1e-4..=20.0 + 1e-4).contains(&r), "{offset}");
        assert!((3.0..=6.0).contains(&offset.y), "{offset}");
        left |= offset.x < 0.0;
        right |= offset.x > 0.0;
    }
    assert!(left && right, "calls should come from all around");
}

/// A bad `Birdsong` fails the scene load with the structured error, not a
/// silent or panicking chorus.
#[test]
fn a_bad_birdsong_fails_scene_load() {
    let dir = std::env::temp_dir().join(format!("campsite-birdsong-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, table) in [
        ("no_calls", "calls = []\nmin_gap = 1.0\nmax_gap = 2.0"),
        (
            "backwards",
            "calls = [{ clip = \"a\" }]\nmin_gap = 5.0\nmax_gap = 2.0",
        ),
        (
            "loud",
            "calls = [{ clip = \"a\" }]\nmin_gap = 1.0\nmax_gap = 2.0\nquietest = 2.0",
        ),
        (
            "inside_out",
            "calls = [{ clip = \"a\" }]\nmin_gap = 1.0\nmax_gap = 2.0\ndistance = [9.0, 3.0]",
        ),
        (
            "typo",
            "calls = [{ clip = \"a\", volum = 0.5 }]\nmin_gap = 1.0\nmax_gap = 2.0",
        ),
    ] {
        let scene = dir.join(format!("{name}.toml"));
        std::fs::write(
            &scene,
            format!("[[entity]]\nname = \"birds\"\n[entity.components.Birdsong]\n{table}\n"),
        )
        .unwrap();
        let output = Command::cargo_bin("campsite")
            .unwrap()
            .args(["inspect", "--scene", scene.to_str().unwrap()])
            .args(["--ticks", "1", "--format", "json"])
            .output()
            .unwrap();
        assert!(!output.status.success(), "{name} loaded");
        let error: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(error["error"]["code"], "SCENE_COMPONENT_ERROR", "{name}");
        assert_eq!(error["error"]["context"]["component"], "Birdsong", "{name}");
    }
    std::fs::remove_dir_all(&dir).ok();
}
