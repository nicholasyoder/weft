//! The wood's sound (trail M3): birds calling from the firs around the
//! walker, and the wind's bed as loud as the wind blows. Headless, like
//! `walk.rs`: no window, GPU or audio device. Without a backend, "audio"
//! records which clips fired as `SoundsPlayed`, and `Birdsong` keeps its
//! latest call with how it was heard (ADR-0062 doesn't dump a placed
//! one-shot's `AudioHeard`). The ground's collider reads its heightmap
//! from a store of the tests' own; the clips themselves aren't needed.

use std::collections::BTreeSet;
use std::path::Path;

use assert_cmd::Command;
use engine_audio::{AudioSource, AudioSpatial, SoundsPlayed};
use engine_controller::FirstPerson;
use engine_core::sim::Sim;
use engine_core::{AssetsDir, Camera, EnvironmentSettings, Input, KeyCode, SceneName, Transform};
use glam::{Vec2, Vec3};
use serde_json::Value;
use trail::birdsong::{Birdsong, LastCall, Perch};
use trail::breeze::{breeze_system, Breeze};

const SCENE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/scenes/trail.toml");

/// A store holding the ground's heightmap, made once per test binary.
fn store() -> &'static Path {
    static STORE: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    STORE.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("trail-ambience-store-{}", std::process::id()));
        let store = engine_assets::AssetStore::new(&dir);
        let png = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets-src/hillside-height.png");
        engine_assets::import_heightmap(&png, &store).unwrap();
        dir
    })
}

/// The scene, loaded and settled as the CLI does.
fn load(seed: u64) -> Sim {
    let (components, systems) = trail::registry();
    let mut sim = engine_scene::load(Path::new(SCENE), seed, &components, &systems)
        .unwrap_or_else(|e| panic!("{e:?}"))
        .0;
    sim.resources.insert(AssetsDir(store().to_path_buf()));
    engine_scene::settle_on_ground(&mut sim, Path::new(SCENE)).unwrap_or_else(|e| panic!("{e:?}"));
    sim
}

fn birds(sim: &Sim) -> hecs::Entity {
    let mut q = sim.world.query::<&Birdsong>();
    let mut it = q.iter();
    let (entity, _) = it.next().expect("no Birdsong in the scene");
    assert!(it.next().is_none(), "one Birdsong");
    entity
}

fn eye(sim: &Sim) -> Vec3 {
    let mut q = sim.world.query::<(&Camera, &Transform)>();
    let (_, (_, t)) = q.iter().next().expect("no camera");
    t.position
}

/// The trail's centre line every 5 m, bottom to top.
fn trail() -> Vec<Vec3> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets-src/trail.json");
    let json: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    json["points"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            let v: Vec<f32> = p
                .as_array()
                .unwrap()
                .iter()
                .map(|c| c.as_f64().unwrap() as f32)
                .collect();
            Vec3::new(v[0], v[1], v[2])
        })
        .collect()
}

fn xz(v: Vec3) -> Vec2 {
    Vec2::new(v.x, v.z)
}

/// One call as heard: the call, where the listener was, and whether
/// "audio" played its clip from the birds that tick.
struct Heard {
    call: LastCall,
    listener: Vec3,
    played: bool,
}

/// Every call the birds make in `seconds`, walking up the trail from
/// point `from` (steering at the centre line ~6 m ahead, as `walk.rs`
/// does) when `walk`, else standing at the start.
fn chorus(seed: u64, seconds: u64, walk: Option<usize>) -> Vec<Heard> {
    let mut sim = load(seed);
    let path = trail();
    let player = {
        let mut q = sim.world.query::<&FirstPerson>();
        q.iter().next().expect("no player").0
    };
    let mut next = 0;
    if let Some(from) = walk {
        let at = path[from] + Vec3::Y * 1.5;
        sim.world.get::<&mut Transform>(player).unwrap().position = at;
        next = from;
    }
    let birds = birds(&sim);
    let mut heard: Vec<Heard> = Vec::new();
    for tick in 0..seconds * 60 {
        if walk.is_some() && tick % 10 == 0 {
            let at = xz(sim.world.get::<&Transform>(player).unwrap().position);
            while next + 1 < path.len() && (xz(path[next]) - at).length() < 6.0 {
                next += 1;
            }
            let facing = (xz(path[next]) - at).normalize();
            {
                let mut fp = sim.world.get::<&mut FirstPerson>(player).unwrap();
                fp.yaw = (-facing.x).atan2(-facing.y);
                fp.pitch = 0.0;
            }
            let mut input = Input::default();
            input.set_held(KeyCode::W, true);
            sim.resources.insert(input);
        }
        sim.step().unwrap();
        // Where the camera was when the birds called: "first_person_camera"
        // moved it earlier in the tick, and nothing after "birdsong" does.
        let listener = eye(&sim);
        let song: Birdsong = (*sim.world.get::<&Birdsong>(birds).unwrap()).clone();
        if let Some(call) = song.last_call.filter(|c| c.tick == sim.tick - 1) {
            let played = sim
                .world
                .get::<&SoundsPlayed>(birds)
                .map(|p| p.clips.contains(&call.clip))
                .unwrap_or(false);
            heard.push(Heard {
                call,
                listener,
                played,
            });
        }
    }
    heard
}

/// Walking a minute up the trail's steep middle, the birds call every
/// 3-10 s from firs 5-35 m around the walker (give or take the 8 m to the
/// nearest fir), up in their crowns, from both sides, each played by
/// "audio" as it's queued and heard at its distance.
#[test]
fn birds_call_from_the_firs_around_the_walker() {
    let mut settled = load(1);
    let song: Birdsong = (*settled.world.get::<&Birdsong>(birds(&settled)).unwrap()).clone();
    let spatial: AudioSpatial = *settled.world.get::<&AudioSpatial>(birds(&settled)).unwrap();
    let perches: Vec<(String, Transform, Perch)> = settled
        .world
        .query_mut::<(&SceneName, &Transform, &Perch)>()
        .into_iter()
        .map(|(_, (n, t, p))| (n.0.clone(), *t, p.clone()))
        .collect();
    assert_eq!(perches.len(), 1399, "a perch on every fir");
    drop(settled);

    let heard = chorus(1, 60, Some(40));
    // 60 s at a 3-10 s gap is 6-20 calls, a few skipped where no fir is
    // near the aimed-at point.
    assert!((5..=20).contains(&heard.len()), "{} calls", heard.len());
    let mut pans = (false, false);
    let mut clips = BTreeSet::new();
    for h in &heard {
        let c = &h.call;
        assert!(
            h.played,
            "tick {}: {} queued but not played",
            c.tick, c.clip
        );
        assert!(
            song.calls.iter().any(|k| k.clip == c.clip),
            "{} isn't one of the scene's calls",
            c.clip
        );
        clips.insert(c.clip.clone());
        let (name, perch, range) = perches
            .iter()
            .find(|(n, _, _)| *n == c.perch)
            .map(|(n, t, p)| (n, *t, p.height))
            .unwrap_or_else(|| panic!("{} isn't a perch", c.perch));
        assert!(name.starts_with("firs/fir"), "{name}");
        let position = Vec3::from(c.position);
        assert!((xz(position) - xz(perch.position)).length() < 1e-3);
        let up = (position.y - perch.position.y) / perch.scale.y;
        assert!(
            (range[0] - 1e-3..=range[1] + 1e-3).contains(&up),
            "{up} m up {name}, outside {range:?}"
        );
        let along = (xz(position) - xz(h.listener)).length();
        assert!(
            (song.distance[0] - song.reach..=song.distance[1] + song.reach).contains(&along),
            "a bird {along} m away"
        );
        let distance = (position - h.listener).length();
        assert!(
            (c.heard.distance - distance).abs() < 1e-3,
            "{c:?} from {}",
            h.listener
        );
        assert!(c.heard.gain > 0.0 && c.heard.gain <= 1.0, "{c:?}");
        assert!(distance < spatial.max_distance);
        pans.0 |= c.heard.pan < -0.2;
        pans.1 |= c.heard.pan > 0.2;
    }
    assert!(pans.0 && pans.1, "calls should come from both sides");
    assert!(clips.len() >= 2, "{clips:?}");
    // It walked: the birds follow the walker up the hill.
    let first = heard.first().unwrap().listener;
    let last = heard.last().unwrap().listener;
    assert!((xz(last) - xz(first)).length() > 30.0, "{first} -> {last}");
}

/// The same seed is the same chorus, call for call; another seed isn't.
#[test]
fn the_chorus_is_fixed_by_the_seed() {
    let calls = |seed| {
        chorus(seed, 20, None)
            .into_iter()
            .map(|h| h.call)
            .collect::<Vec<_>>()
    };
    let one = calls(1);
    assert!(!one.is_empty(), "no bird called in 20 s");
    assert_eq!(one, calls(1));
    assert_ne!(one, calls(2));
}

/// The bed follows `[environment.wind]`'s strength: the scene's breeze of
/// 0.3 plays it at 0.785, and a stiller or windier day changes it.
#[test]
fn the_wind_is_as_loud_as_it_blows() {
    let breeze = Breeze {
        still: 0.65,
        strong: 1.1,
    };
    let mut sim = Sim::new(1, 1.0 / 60.0);
    sim.scheduler_mut().add_system("breeze", breeze_system);
    let mut env = EnvironmentSettings::default();
    env.wind.strength = 0.3;
    sim.resources.insert(env);
    let wind = sim.world.spawn((
        breeze,
        AudioSource {
            clip: "wind".into(),
            playing: true,
            looping: true,
            volume: 1.0,
        },
    ));
    let volume = |sim: &Sim| sim.world.get::<&AudioSource>(wind).unwrap().volume;
    sim.step().unwrap();
    assert!((volume(&sim) - 0.785).abs() < 1e-6, "{}", volume(&sim));
    for (strength, expected) in [(0.0, 0.65), (1.0, 1.1), (2.0, 1.1)] {
        sim.resources
            .get_mut::<EnvironmentSettings>()
            .unwrap()
            .wind
            .strength = strength;
        sim.step().unwrap();
        assert!((volume(&sim) - expected).abs() < 1e-6, "{strength}");
    }
}

/// The scene's wind is a `Breeze`, unplaced (the bed is everywhere), at
/// its volume for the scene's wind after a tick.
#[test]
fn the_scene_wind_is_an_unplaced_breeze() {
    let mut sim = load(1);
    sim.step().unwrap();
    let mut q = sim
        .world
        .query::<(&SceneName, &AudioSource, &Breeze, Option<&AudioSpatial>)>();
    let (_, (name, source, breeze, spatial)) = q.iter().next().expect("no Breeze");
    assert_eq!(name.0, "wind");
    assert!(spatial.is_none(), "the bed isn't placed");
    assert!(source.looping && source.playing);
    let strength = sim
        .resources
        .get::<EnvironmentSettings>()
        .unwrap()
        .wind
        .strength;
    assert!(strength > 0.0);
    assert_eq!(source.volume, breeze.volume(strength));
}

/// Every clip the scene plays is pinned in `assets-src/audio.toml` and
/// credited in NOTES.md (which `trail package` ships), and, where this
/// checkout has built the store, is in it.
#[test]
fn every_clip_is_fetched_credited_and_stored() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let (components, systems) = trail::registry();
    let sim = engine_scene::load(Path::new(SCENE), 1, &components, &systems)
        .unwrap()
        .0;
    let mut clips: BTreeSet<String> = sim
        .world
        .query::<&AudioSource>()
        .iter()
        .map(|(_, s)| s.clip.clone())
        .collect();
    for (_, song) in sim.world.query::<&Birdsong>().iter() {
        clips.extend(song.calls.iter().map(|c| c.clip.clone()));
    }
    assert_eq!(clips.len(), 4, "{clips:?}");

    let manifest: toml::Table =
        toml::from_str(&std::fs::read_to_string(root.join("assets-src/audio.toml")).unwrap())
            .unwrap();
    let notes = std::fs::read_to_string(trail::game().notes.unwrap()).unwrap();
    let assets = manifest["asset"].as_array().unwrap();
    for asset in assets {
        let source = asset["source"].as_str().unwrap();
        assert_eq!(asset["license"].as_str(), Some("CC0-1.0"), "{source}");
        assert!(
            notes.contains(&format!("({source})")),
            "NOTES.md doesn't credit {source}"
        );
    }
    for clip in &clips {
        let pinned = assets.iter().any(|a| {
            // A loop is stored as the processed WAV, pinned by its own hash.
            let hash = a
                .get("loop")
                .and_then(|l| l.get("sha256"))
                .or_else(|| a.get("sha256"));
            hash.and_then(|h| h.as_str()) == Some(clip.as_str())
        });
        assert!(pinned, "{clip} isn't in assets-src/audio.toml");
    }

    let store = root.join("assets");
    if store.is_dir() {
        for clip in &clips {
            let path = store.join(&clip[..2]).join(clip);
            assert!(
                path.is_file(),
                "{} isn't in the store: run assets-src/audio.toml's fetch",
                path.display()
            );
        }
    }
}

/// `inspect` shows the latest call and how it was heard, and `trail test`
/// runs the scene twice to the same bytes, birds and all.
#[test]
fn inspect_shows_the_latest_call_and_test_is_deterministic() {
    let store = store().to_str().unwrap();
    let run = |args: &[&str]| {
        let output = Command::cargo_bin("trail")
            .unwrap()
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let world = run(&[
        "inspect",
        "--ticks",
        "900",
        "--assets-dir",
        store,
        "--format",
        "json",
    ]);
    let birds = world["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["components"]["SceneName"] == "birds")
        .expect("no birds");
    let last = &birds["components"]["Birdsong"]["last_call"];
    assert!(
        last["perch"].as_str().unwrap().starts_with("firs/fir"),
        "{last}"
    );
    assert!(last["heard"]["gain"].as_f64().unwrap() > 0.0, "{last}");
    assert!(
        birds["components"]["Birdsong"]["next_call"]
            .as_u64()
            .unwrap()
            >= 900
    );

    let test = run(&[
        "test",
        "--ticks",
        "900",
        "--assets-dir",
        store,
        "--format",
        "json",
    ]);
    assert_eq!(test["status"], "pass", "{test}");
}

/// A bad ambience component fails the load with the structured error.
#[test]
fn bad_ambience_components_fail_the_load() {
    let dir = std::env::temp_dir().join(format!("trail-ambience-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let call = r#"calls = [{ clip = "a" }]"#;
    for (name, entity, code, component) in [
        (
            "inverted_distance",
            format!("components.AudioSpatial = {{}}\ncomponents.Birdsong = {{ min_gap = 1.0, max_gap = 2.0, distance = [9.0, 3.0], {call} }}"),
            "SCENE_COMPONENT_ERROR",
            "Birdsong",
        ),
        (
            "no_reach",
            format!("components.AudioSpatial = {{}}\ncomponents.Birdsong = {{ min_gap = 1.0, max_gap = 2.0, distance = [3.0, 9.0], reach = 0.0, {call} }}"),
            "SCENE_COMPONENT_ERROR",
            "Birdsong",
        ),
        (
            "unplaced",
            format!("components.Birdsong = {{ min_gap = 1.0, max_gap = 2.0, distance = [3.0, 9.0], {call} }}"),
            "SCENE_MISSING_COMPONENT",
            "Birdsong",
        ),
        (
            "bad_perch",
            "components.Transform = {}\ncomponents.Perch = { height = [5.0, 2.0] }".to_string(),
            "SCENE_COMPONENT_ERROR",
            "Perch",
        ),
        (
            "silent_breeze",
            "components.Breeze = { still = 0.5, strong = 1.0 }".to_string(),
            "SCENE_MISSING_COMPONENT",
            "Breeze",
        ),
        (
            "negative_breeze",
            "components.AudioSource = { clip = \"a\" }\ncomponents.Breeze = { still = -0.5, strong = 1.0 }".to_string(),
            "SCENE_COMPONENT_ERROR",
            "Breeze",
        ),
    ] {
        let scene = dir.join(format!("{name}.toml"));
        std::fs::write(&scene, format!("[[entity]]\nname = \"x\"\n{entity}\n")).unwrap();
        let output = Command::cargo_bin("trail")
            .unwrap()
            .args(["run", scene.to_str().unwrap(), "--ticks", "1", "--format", "json"])
            .output()
            .unwrap();
        assert!(!output.status.success(), "{name}");
        let error: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(error["error"]["code"], code, "{name}: {error}");
        assert_eq!(error["error"]["context"]["component"], component, "{name}: {error}");
    }
}
