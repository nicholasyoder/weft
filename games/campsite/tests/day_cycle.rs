//! Day to dusk (M3), headless with the game's own registry: no window,
//! GPU, or asset store. The cycle is a pure function of the tick, so these
//! run the real scene and read what `day_cycle_system` wrote: the sun
//! `Light`, the camera's exposure, `EnvironmentSettings.map_blend` and the
//! fire's glow.

use std::path::Path;

use campsite::day_cycle::DayCycle;
use campsite::fire::{kelvin_to_linear, EmberLog, Fire};
use engine_core::sim::Sim;
use engine_core::EnvironmentSettings;
use engine_render::{Camera, Light, LightKind, Material};
use glam::Vec3;

const DT: f32 = 1.0 / 60.0;

fn load() -> Sim {
    let (components, systems) = campsite::registry();
    let scene = Path::new(env!("CARGO_MANIFEST_DIR")).join("scenes/campsite.toml");
    engine_scene::load(&scene, 1, &components, &systems)
        .unwrap_or_else(|e| panic!("{e:?}"))
        .0
}

/// The scene with its cycle shortened to `duration` seconds, so a test
/// can run it end to end in a few hundred ticks.
fn load_with_duration(duration: f32) -> Sim {
    let sim = load();
    for (_, c) in sim.world.query::<&mut DayCycle>().iter() {
        c.duration = duration;
    }
    sim
}

fn cycle(sim: &Sim) -> DayCycle {
    let mut q = sim.world.query::<&DayCycle>();
    let mut it = q.iter();
    let (_, c) = it.next().expect("no DayCycle");
    assert!(it.next().is_none());
    c.clone()
}

/// The sun: the `Light` on the `DayCycle`'s entity.
fn sun(sim: &Sim) -> (Vec3, [f32; 3], f32) {
    let mut q = sim.world.query::<(&DayCycle, &Light)>();
    let (_, (_, light)) = q.iter().next().expect("no sun");
    let LightKind::Directional { direction } = light.kind else {
        panic!("the sun isn't directional");
    };
    (direction, light.color, light.intensity)
}

fn elevation_degrees(direction: Vec3) -> f32 {
    (-direction.normalize().y).asin().to_degrees()
}

fn azimuth_degrees(direction: Vec3) -> f32 {
    let toward = -direction;
    toward.z.atan2(toward.x).to_degrees()
}

fn exposure(sim: &Sim) -> f32 {
    let mut q = sim.world.query::<&Camera>();
    let (_, camera) = q.iter().next().expect("no camera");
    camera.exposure
}

fn map_blend(sim: &Sim) -> f32 {
    sim.resources.required::<EnvironmentSettings>().map_blend
}

fn fire(sim: &Sim) -> Fire {
    let mut q = sim.world.query::<&Fire>();
    let (_, f) = q.iter().next().expect("no fire");
    f.clone()
}

fn close(a: f32, b: f32, tolerance: f32) -> bool {
    (a - b).abs() <= tolerance
}

#[test]
fn the_shipped_cycle_reaches_dusk_after_four_minutes_and_holds() {
    let mut sim = load();
    let c = cycle(&sim);
    assert_eq!((c.duration, c.start), (240.0, 0.0));
    let designed = (c.duration / DT).round() as u64;
    assert_eq!(designed, 14_400);

    let mut last = 0.0;
    let mut reached = None;
    for _ in 0..designed + 120 {
        sim.step().unwrap();
        let p = cycle(&sim).progress;
        assert!(
            p >= last,
            "progress went back: {last} -> {p} at {}",
            sim.tick
        );
        if p >= 1.0 && reached.is_none() {
            reached = Some(sim.tick);
        }
        last = p;
    }
    assert_eq!(reached, Some(designed), "full dusk after {reached:?} ticks");
    // ...and stays there.
    assert_eq!(cycle(&sim).progress, 1.0);
    assert_eq!(map_blend(&sim), 1.0);
}

#[test]
fn progress_is_the_elapsed_fraction_of_the_duration() {
    let mut sim = load_with_duration(2.0);
    sim.run(30).unwrap();
    let c = cycle(&sim);
    assert!(close(c.elapsed, 0.5, 1e-5), "{}", c.elapsed);
    assert!(close(c.progress, 0.25, 1e-5), "{}", c.progress);
    sim.run(90).unwrap();
    assert_eq!(cycle(&sim).progress, 1.0);
}

#[test]
fn every_output_moves_one_way_from_day_to_dusk() {
    let mut sim = load_with_duration(3.0);
    let mut previous: Option<(f32, f32, f32, f32, f32, f32)> = None;
    for _ in 0..200 {
        sim.step().unwrap();
        let (direction, color, intensity) = sun(&sim);
        let now = (
            elevation_degrees(direction),
            color[1],
            intensity,
            map_blend(&sim),
            exposure(&sim),
            fire(&sim).glow,
        );
        if let Some(p) = previous {
            assert!(now.0 <= p.0, "elevation rose: {p:?} -> {now:?}");
            assert!(now.1 <= p.1, "the sun got less warm: {p:?} -> {now:?}");
            assert!(now.2 <= p.2, "the sun brightened: {p:?} -> {now:?}");
            assert!(
                now.3 >= p.3,
                "the sky went back toward day: {p:?} -> {now:?}"
            );
            assert!(now.4 >= p.4, "exposure fell: {p:?} -> {now:?}");
            assert!(now.5 <= p.5, "the embers brightened: {p:?} -> {now:?}");
        }
        // The sun sinks in place, at the HDRIs' sun azimuth.
        assert!(close(azimuth_degrees(direction), 36.25, 1e-3));
        previous = Some(now);
    }
}

/// The scene `seconds` into its 4-minute cycle, one tick on.
fn at(seconds: f32) -> Sim {
    let mut sim = load();
    for (_, c) in sim.world.query::<&mut DayCycle>().iter() {
        c.start = seconds - DT;
    }
    sim.step().unwrap();
    sim
}

#[test]
fn the_start_is_the_day_the_scene_was_lit_for() {
    let sim = at(0.0 + DT);
    let (direction, color, intensity) = sun(&sim);
    // The sun's measured direction from M1 (P12): 29 degrees up, facing
    // away from the day HDRI's sun disc.
    let measured = Vec3::new(-0.705, -0.486, -0.517).normalize();
    assert!(direction.angle_between(measured).to_degrees() < 0.1);
    assert!(color
        .iter()
        .zip([1.0, 0.95, 0.88])
        .all(|(a, b)| close(*a, b, 1e-3)));
    assert!(close(intensity, 5.0, 1e-3), "{intensity}");
    assert!(map_blend(&sim) < 1e-4);
    assert!(close(exposure(&sim), -0.5, 1e-3));
    assert!(close(fire(&sim).glow, 1.0, 1e-4));
}

#[test]
fn the_middle_is_late_afternoon() {
    let sim = at(120.0);
    let (direction, color, intensity) = sun(&sim);
    // Halfway down, linearly in time.
    assert!(close(elevation_degrees(direction), 15.04, 0.01));
    // A third of the way to dusk (progress^1.5) in color, sky and
    // exposure...
    let d = 0.5f32.powf(1.5);
    assert!(close(color[1], 0.95 + (0.32 - 0.95) * d, 1e-3), "{color:?}");
    assert!(close(map_blend(&sim), d, 1e-4));
    assert!(close(exposure(&sim), -0.5 + 1.25 * d, 1e-3));
    // ...but the sun has lost under a stop: an eighth of the way in stops.
    let stops = (5.0 / intensity).log2();
    assert!(close(stops, (5.0f32 / 0.15).log2() / 8.0, 1e-3), "{stops}");
    assert!(intensity > 3.0, "{intensity}");
}

#[test]
fn the_end_is_dusk() {
    let sim = at(240.0);
    let (direction, color, intensity) = sun(&sim);
    // On the horizon, in front of the dusk HDRI's sun disc (0.9 degrees up).
    assert!(close(elevation_degrees(direction), 1.0, 0.01));
    // Warm: between a 2000 K and a 2500 K blackbody.
    let (cold, warm) = (kelvin_to_linear(2500.0), kelvin_to_linear(2000.0));
    assert_eq!(color[0], 1.0);
    assert!((warm[1]..=cold[1]).contains(&color[1]), "{color:?}");
    assert!((warm[2]..=cold[2]).contains(&color[2]), "{color:?}");
    assert!(close(intensity, 0.15, 1e-4));
    assert_eq!(map_blend(&sim), 1.0);
    assert_eq!(exposure(&sim), 0.75);
    assert_eq!(fire(&sim).glow, 0.6);
}

#[test]
fn the_embers_glow_less_at_dusk() {
    let mut sim = load();
    for (_, c) in sim.world.query::<&mut DayCycle>().iter() {
        c.start = 240.0;
    }
    for (_, f) in sim.world.query::<&mut Fire>().iter() {
        f.lit = true;
    }
    sim.run(5).unwrap();
    let f = fire(&sim);
    assert_eq!(f.glow, 0.6);
    let expected = f.ember_emissive(sim.tick, DT);
    let flicker = 1.0 + f.ember_flicker * f.noise.unwrap().value;
    for (i, c) in expected.iter().enumerate() {
        assert!(close(*c, f.ember[i] * 0.6 * flicker, 1e-5));
    }
    for (_, (_, m)) in sim.world.query::<(&EmberLog, &Material)>().iter() {
        assert_eq!(m.emissive, expected);
    }
}

#[test]
fn a_bad_day_cycle_fails_scene_load() {
    let (components, systems) = campsite::registry();
    let dir = std::env::temp_dir().join(format!("campsite-day-cycle-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let good = "duration = 240.0\nazimuth = 36.0\nelevation = [29.0, 1.0]\n\
                color = [[1.0, 1.0, 1.0], [1.0, 0.3, 0.0]]\nintensity = [5.0, 0.15]\n\
                exposure = [-0.5, 0.75]\nglow = [1.0, 0.6]";
    for (name, table) in [
        (
            "zero_duration",
            good.replace("duration = 240.0", "duration = 0.0"),
        ),
        ("dark_sun", good.replace("[5.0, 0.15]", "[5.0, 0.0]")),
        ("below", good.replace("[29.0, 1.0]", "[29.0, -100.0]")),
        ("typo", format!("{good}\nexposur = 1.0")),
    ] {
        let scene = dir.join(format!("{name}.toml"));
        std::fs::write(
            &scene,
            format!("[[entity]]\nname = \"sun\"\n[entity.components.DayCycle]\n{table}\n"),
        )
        .unwrap();
        let error = engine_scene::load(&scene, 1, &components, &systems)
            .err()
            .unwrap_or_else(|| panic!("{name} loaded"));
        assert_eq!(error.code(), "SCENE_COMPONENT_ERROR", "{name}: {error:?}");
    }
    std::fs::remove_dir_all(&dir).ok();
}
