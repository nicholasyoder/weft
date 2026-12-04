//! Dusk to night (M1), headless with the game's own registry: no window,
//! GPU, or asset store. The fade is a pure function of the tick, so these
//! run the real scene and read what `nightfall_system` wrote: the moon
//! `Light`, the camera's exposure, `EnvironmentSettings.map_blend` and the
//! lamps' switches.

use std::path::Path;

use alley::nightfall::{LightsOn, Nightfall};
use engine_core::sim::Sim;
use engine_core::EnvironmentSettings;
use engine_render::{Camera, Light, Material};

const DT: f32 = 1.0 / 60.0;

fn load() -> Sim {
    let (components, systems) = alley::registry();
    let scene = Path::new(env!("CARGO_MANIFEST_DIR")).join("scenes/alley.toml");
    engine_scene::load(&scene, 1, &components, &systems)
        .unwrap_or_else(|e| panic!("{e:?}"))
        .0
}

fn fade(sim: &Sim) -> Nightfall {
    let mut q = sim.world.query::<&Nightfall>();
    let mut it = q.iter();
    let (_, f) = it.next().expect("no Nightfall");
    assert!(it.next().is_none());
    f.clone()
}

/// The moon: the `Light` on the `Nightfall`'s entity.
fn moon(sim: &Sim) -> Light {
    let mut q = sim.world.query::<(&Nightfall, &Light)>();
    let (_, (_, light)) = q.iter().next().expect("no moon");
    *light
}

fn exposure(sim: &Sim) -> f32 {
    let mut q = sim.world.query::<&Camera>();
    let (_, camera) = q.iter().next().expect("no camera");
    camera.exposure
}

fn map_blend(sim: &Sim) -> f32 {
    sim.resources.required::<EnvironmentSettings>().map_blend
}

/// Everything a light probe capture sees that the fade can change
/// (ADR-0054's capture key): every `Light` and every glow, as bits.
fn capture_inputs(sim: &Sim) -> Vec<u32> {
    let mut entities: Vec<(u64, Vec<u32>)> = Vec::new();
    for (e, (light, material)) in sim
        .world
        .query::<(Option<&Light>, Option<&Material>)>()
        .iter()
    {
        let mut bits = Vec::new();
        if let Some(l) = light {
            bits.extend(l.color.iter().map(|c| c.to_bits()));
            bits.push(l.intensity.to_bits());
        }
        if let Some(m) = material {
            bits.extend(m.emissive.iter().map(|c| c.to_bits()));
        }
        entities.push((e.to_bits().get(), bits));
    }
    entities.sort();
    entities.into_iter().flat_map(|(_, b)| b).collect()
}

/// The scene `seconds` into its fade, one tick on.
fn at(seconds: f32) -> Sim {
    let mut sim = load();
    for (_, f) in sim.world.query::<&mut Nightfall>().iter() {
        f.start = seconds - DT;
    }
    sim.step().unwrap();
    sim
}

fn close(a: f32, b: f32, tolerance: f32) -> bool {
    (a - b).abs() <= tolerance
}

#[test]
fn the_shipped_fade_reaches_night_after_three_minutes_and_holds() {
    let mut sim = load();
    let f = fade(&sim);
    assert_eq!((f.duration, f.start), (180.0, 0.0));
    let designed = (f.duration / DT).round() as u64;
    assert_eq!(designed, 10_800);

    let mut last = (0.0, f32::NEG_INFINITY, 0.0);
    let mut reached = None;
    for _ in 0..designed + 120 {
        sim.step().unwrap();
        let now = (fade(&sim).progress, exposure(&sim), map_blend(&sim));
        assert!(now.0 >= last.0, "progress went back at {}", sim.tick);
        assert!(now.1 >= last.1, "exposure fell at {}", sim.tick);
        assert!(now.2 >= last.2, "the sky went back at {}", sim.tick);
        if now.0 >= 1.0 && reached.is_none() {
            reached = Some(sim.tick);
        }
        last = now;
    }
    assert_eq!(
        reached,
        Some(designed),
        "full night after {reached:?} ticks"
    );
    // ...and stays there.
    assert_eq!(fade(&sim).progress, 1.0);
    assert_eq!(map_blend(&sim), 1.0);
    assert_eq!(exposure(&sim), -1.5);
    let m = moon(&sim);
    assert!(close(m.intensity, 0.4, 1e-6), "{}", m.intensity);
    assert_eq!(m.color, [0.6, 0.72, 1.0]);
}

/// The probes recapture only when a `Light` or a glow changes (P32), so
/// the fade changes them only at its steps: the two lamp switches and
/// the moon's three steps, never every tick, while the sky and the
/// exposure move every tick.
#[test]
fn the_fade_changes_what_the_probes_see_only_at_its_steps() {
    let mut sim = load();
    sim.step().unwrap();
    let mut before = capture_inputs(&sim);
    let mut changed = Vec::new();
    for _ in 0..10_800 + 60 {
        sim.step().unwrap();
        let now = capture_inputs(&sim);
        if now != before {
            changed.push(sim.tick);
        }
        before = now;
    }
    // Ticks after which 6 s, 10 s, 60 s, 120 s and 180 s have run.
    assert_eq!(changed, vec![360, 600, 3600, 7200, 10_800], "{changed:?}");
}

#[test]
fn the_lamps_come_on_partway_at_their_authored_glow() {
    let lamps = |sim: &Sim| -> Vec<(bool, Option<f32>, Option<[f32; 3]>)> {
        sim.world
            .query::<(&LightsOn, Option<&Light>, Option<&Material>)>()
            .iter()
            .map(|(_, (s, l, m))| (s.on, l.map(|l| l.intensity), m.map(|m| m.emissive)))
            .collect()
    };
    let dusk = at(5.0);
    assert!(!lamps(&dusk).is_empty());
    for (on, intensity, emissive) in lamps(&dusk) {
        assert!(!on);
        assert!(intensity.is_none_or(|i| i == 0.0));
        assert!(emissive.is_none_or(|e| e == [0.0; 3]));
    }
    // The pole lamp is on at 6 s, the wall lamps at 10 s.
    let some = at(8.0);
    let on = lamps(&some).iter().filter(|l| l.0).count();
    assert!(on > 0 && on < lamps(&some).len(), "{on}");
    let night = at(10.0);
    let lit = lamps(&night);
    assert!(lit.iter().all(|l| l.0));
    // Each lamp's light at the prefab's 150, its bulb glowing.
    assert_eq!(lit.iter().filter(|l| l.1 == Some(150.0)).count(), 12);
    assert!(lit.iter().any(|l| l.2 == Some([190.0, 120.0, 57.0])));
}

#[test]
fn the_middle_is_late_dusk_and_the_moon_has_stepped_once() {
    let sim = at(90.0);
    // The sky is halfway down in stops: 1 to map_b_intensity (0.08) over
    // map_intensity (1.0).
    let ratio = 0.08f32;
    let b = map_blend(&sim);
    let brightness = (1.0 - b) + b * ratio;
    assert!(close(brightness.log2(), 0.5 * ratio.log2(), 1e-3), "{b}");
    assert!(close(exposure(&sim), -1.625, 1e-4));
    // One of three steps taken: a third of the way in stops and color.
    let m = moon(&sim);
    assert!(
        close(m.intensity, 0.4f32.powf(1.0 / 3.0), 1e-5),
        "{}",
        m.intensity
    );
}

#[test]
fn the_fade_is_deterministic() {
    let run = || {
        let mut sim = load();
        sim.run(700).unwrap();
        (
            fade(&sim),
            map_blend(&sim).to_bits(),
            exposure(&sim).to_bits(),
            capture_inputs(&sim),
        )
    };
    assert_eq!(run(), run());
}

#[test]
fn a_bad_nightfall_fails_scene_load() {
    let (components, systems) = alley::registry();
    let dir = std::env::temp_dir().join(format!("alley-nightfall-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let good = "duration = 180.0\nexposure = [-1.75, -1.5]\n\
                moon_color = [[0.7, 0.8, 1.0], [0.6, 0.72, 1.0]]\n\
                moon_intensity = [1.0, 0.4]\nmoon_steps = 3";
    for (name, table) in [
        (
            "zero_duration",
            good.replace("duration = 180.0", "duration = 0.0"),
        ),
        ("dark_moon", good.replace("[1.0, 0.4]", "[1.0, 0.0]")),
        ("no_steps", good.replace("moon_steps = 3", "moon_steps = 0")),
        ("typo", format!("{good}\nexposur = 1.0")),
    ] {
        let scene = dir.join(format!("{name}.toml"));
        std::fs::write(
            &scene,
            format!("[[entity]]\nname = \"moon\"\n[entity.components.Nightfall]\n{table}\n"),
        )
        .unwrap();
        let error = engine_scene::load(&scene, 1, &components, &systems)
            .err()
            .unwrap_or_else(|| panic!("{name} loaded"));
        assert_eq!(error.code(), "SCENE_COMPONENT_ERROR", "{name}: {error:?}");
    }
    std::fs::remove_dir_all(&dir).ok();
}
