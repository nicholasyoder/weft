//! Additive particles (ADR-0039), proven through the real scene text
//! format → `engine render`/`inspect`/`test` path. A `ParticleEmitter`'s
//! particles are camera-facing, additively blended billboards, a pure
//! function of the emitter, its seed and its age; they're hidden behind
//! opaque geometry, an idle emitter draws exactly nothing, a script can
//! light one at runtime (it starts from nothing), and bad values fail
//! loudly with stable codes.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;

const PARTICLES_SCENE: &str = "tests/fixtures/scenes/render_particles.toml";
const ASSETS_DIR: &str = "tests/fixtures/assets";
/// A base-color texture in the fixture store (the PBR golden's).
const SPRITE: &str = "2ee1a0310d92cfcca69dcb3c0380e9612828f47172f8cb3b394ea0ddfb9f11e0";
const SIZE: u32 = 96;

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "engine-cli-particles-test-{}-{n}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_scene(dir: &Path, name: &str, text: &str) -> PathBuf {
    let path = dir.join(format!("{name}.toml"));
    std::fs::write(&path, text).unwrap();
    path
}

/// `engine render`s `scene`, returning the image or the stderr text.
fn render_with(
    scene: &Path,
    dir: &Path,
    size: (u32, u32),
    ticks: u32,
) -> Result<image::RgbaImage, String> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let out = dir.join(format!("render-{n}.png"));
    let output = Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            scene.to_str().unwrap(),
            "--to",
            out.to_str().unwrap(),
            "--assets-dir",
            ASSETS_DIR,
            "--width",
            &size.0.to_string(),
            "--height",
            &size.1.to_string(),
            "--ticks",
            &ticks.to_string(),
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    Ok(image::open(&out).unwrap().into_rgba8())
}

fn render(scene: &Path, dir: &Path, ticks: u32) -> image::RgbaImage {
    render_with(scene, dir, (SIZE, SIZE), ticks).unwrap()
}

fn luma(image: &image::RgbaImage, x: u32, y: u32) -> f32 {
    let p = image.get_pixel(x, y).0;
    0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32
}

/// A dark scene, a camera looking down -Z at the origin, an optional cube
/// (`cube_z`: its center on the Z axis, or `None`), and `emitter` as an
/// extra entity at the origin (empty for none), with the `particles`
/// system. `msaa` is the camera's sample count.
fn small_scene(cube_z: Option<f32>, emitter: &str, msaa: u32) -> String {
    let mut text = format!(
        "[environment]\nsky_color = [0.0, 0.0, 0.0]\nground_color = [0.0, 0.0, 0.0]\nintensity = 0.0\n\n\
         [[entity]]\nname = \"camera\"\n[entity.components.Transform]\nposition = [0.0, 0.0, 5.0]\n\
         [entity.components.Camera]\ntarget = [0.0, 0.0, 0.0]\nmsaa = {msaa}\n\n"
    );
    if let Some(z) = cube_z {
        text += &format!(
            "[[entity]]\nname = \"cube\"\n[entity.components.Transform]\nposition = [0.0, 0.0, {z}]\n\
             [entity.components.MeshRef]\nmesh = \"cube\"\n\
             [entity.components.Material]\ncolor = [0.2, 0.2, 0.2]\n\n"
        );
    }
    if !emitter.is_empty() {
        text += &format!(
            "[[entity]]\nname = \"emitter\"\n[entity.components.Transform]\nposition = [0.0, 0.0, 0.0]\n\
             [entity.components.ParticleEmitter]\n{emitter}\n\n"
        );
    }
    text + "[[system]]\nname = \"particles\"\n"
}

/// One big, long-lived, motionless particle at the origin, born at age 0.
const ONE_BIG_PARTICLE: &str =
    "rate = 0.5\nlifetime = 100.0\ncolor_start = [2.0, 2.0, 2.0]\ncolor_end = [2.0, 2.0, 2.0]\nsize_start = 1.2\nsize_end = 1.2\nage = 1.0";

#[test]
fn the_fire_scene_adds_light_where_its_particles_are() {
    let dir = scratch_dir();
    let lit = render(Path::new(PARTICLES_SCENE), &dir, 60);
    let text = std::fs::read_to_string(PARTICLES_SCENE).unwrap();
    // Both emitters idle from the start: no particles at all.
    let idle = write_scene(
        &dir,
        "idle",
        &text.replace("\nage = 2.0\n", "\nage = 0.0\nemitting = false\n"),
    );
    let dark = render(&idle, &dir, 60);
    // Just above the flames' disc, left of the post.
    let (x, y) = (SIZE * 44 / 100, SIZE * 62 / 100);
    assert!(
        luma(&lit, x, y) > luma(&dark, x, y) + 60.0,
        "the flames should be much brighter than the idle scene: {} vs {}",
        luma(&lit, x, y),
        luma(&dark, x, y)
    );
    // Additive: nothing gets darker anywhere.
    for (a, b) in lit.pixels().zip(dark.pixels()) {
        for c in 0..3 {
            assert!(
                a.0[c].saturating_add(2) >= b.0[c],
                "a pixel got darker: {a:?} vs {b:?}"
            );
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn an_idle_emitter_draws_exactly_nothing() {
    let dir = scratch_dir();
    let none = write_scene(&dir, "none", &small_scene(Some(-1.0), "", 4));
    let idle = write_scene(
        &dir,
        "idle",
        &small_scene(
            Some(-1.0),
            "rate = 50.0\nlifetime = 1.0\nemitting = false",
            4,
        ),
    );
    let (a, b) = (render(&none, &dir, 30), render(&idle, &dir, 30));
    assert!(a == b, "an idle emitter changed the frame");
    std::fs::remove_dir_all(&dir).ok();
}

/// Depth test, no depth write: a cube in front of the particle hides it,
/// the same cube behind it doesn't.
#[test]
fn particles_are_hidden_behind_opaque_geometry() {
    let dir = scratch_dir();
    let center = SIZE / 2;
    for msaa in [1, 4] {
        let behind_cube = write_scene(
            &dir,
            "occluded",
            &small_scene(Some(1.5), ONE_BIG_PARTICLE, msaa),
        );
        let cube_only = write_scene(&dir, "cube_front", &small_scene(Some(1.5), "", msaa));
        let in_front = write_scene(
            &dir,
            "in_front",
            &small_scene(Some(-1.5), ONE_BIG_PARTICLE, msaa),
        );
        let cube_behind = write_scene(&dir, "cube_back", &small_scene(Some(-1.5), "", msaa));

        let (occluded, cube) = (render(&behind_cube, &dir, 1), render(&cube_only, &dir, 1));
        assert_eq!(
            occluded.get_pixel(center, center),
            cube.get_pixel(center, center),
            "msaa {msaa}: the cube should hide the particle behind it"
        );
        let (visible, cube) = (render(&in_front, &dir, 1), render(&cube_behind, &dir, 1));
        assert!(
            luma(&visible, center, center) > luma(&cube, center, center) + 80.0,
            "msaa {msaa}: the particle in front should brighten the cube: {} vs {}",
            luma(&visible, center, center),
            luma(&cube, center, center)
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_sprite_texture_shapes_the_particles() {
    let dir = scratch_dir();
    let plain = write_scene(&dir, "plain", &small_scene(None, ONE_BIG_PARTICLE, 4));
    let sprite = write_scene(
        &dir,
        "sprite",
        &small_scene(
            None,
            &format!("{ONE_BIG_PARTICLE}\ntexture = \"{SPRITE}\""),
            4,
        ),
    );
    let (a, b) = (render(&plain, &dir, 1), render(&sprite, &dir, 1));
    assert!(a != b, "the sprite should change the particle's look");
    // The procedural disc fades to nothing at its corners; a sprite of
    // opaque texels doesn't.
    let corner = SIZE / 2 - SIZE * 12 / 100;
    assert!(
        luma(&b, corner, corner) > luma(&a, corner, corner) + 20.0,
        "sprite corner {} vs soft disc corner {}",
        luma(&b, corner, corner),
        luma(&a, corner, corner)
    );

    let missing = write_scene(
        &dir,
        "missing",
        &small_scene(
            None,
            &format!("{ONE_BIG_PARTICLE}\ntexture = \"{}\"", "0".repeat(64)),
            4,
        ),
    );
    let stderr = render_with(&missing, &dir, (16, 16), 1).unwrap_err();
    assert!(stderr.contains("RENDER_ASSET_ERROR"), "{stderr}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn particles_render_at_tiny_and_odd_sizes_with_and_without_msaa() {
    let dir = scratch_dir();
    let text = std::fs::read_to_string(PARTICLES_SCENE).unwrap();
    for msaa in [1, 4] {
        let scene = write_scene(
            &dir,
            &format!("msaa{msaa}"),
            &text.replace("bloom = 0.06", &format!("bloom = 0.06\nmsaa = {msaa}")),
        );
        for size in [(1, 1), (2, 1), (3, 2), (1, 300), (257, 131)] {
            let image = render_with(&scene, &dir, size, 5)
                .unwrap_or_else(|e| panic!("msaa {msaa}, {size:?}: {e}"));
            assert_eq!(image.dimensions(), size);
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn particle_renders_are_deterministic_and_engine_test_passes() {
    let dir = scratch_dir();
    let a = render(Path::new(PARTICLES_SCENE), &dir, 60);
    let b = render(Path::new(PARTICLES_SCENE), &dir, 60);
    assert!(a == b, "two renders of the particle scene differ");
    let c = render(Path::new(PARTICLES_SCENE), &dir, 61);
    assert!(a != c, "the fire should move from one tick to the next");
    Command::cargo_bin("engine")
        .unwrap()
        .args(["test", "--scene", PARTICLES_SCENE, "--format", "json"])
        .assert()
        .success()
        .stdout(predicates::str::contains("\"status\":\"pass\""));
    std::fs::remove_dir_all(&dir).ok();
}

fn inspect_emitter(scene: &Path, ticks: u32) -> serde_json::Value {
    let output = Command::cargo_bin("engine")
        .unwrap()
        .args([
            "inspect",
            "--scene",
            scene.to_str().unwrap(),
            "--ticks",
            &ticks.to_string(),
            "--format",
            "json",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let json: serde_json::Value = serde_json::from_slice(&output).unwrap();
    json["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|e| e["components"].get("ParticleEmitter").cloned())
        .expect("the ParticleEmitter should be in the dump")
}

/// A Lua script lights an idle emitter at tick 30, the way the campsite's
/// fire is lit: the run starts then, from nothing, not pre-warmed.
#[test]
fn a_script_lights_an_idle_emitter_and_it_starts_from_nothing() {
    let dir = scratch_dir();
    let script = dir.join("light.lua");
    std::fs::write(
        &script,
        "function on_tick(components, tick, dt)\n\
         \x20   local e = components.ParticleEmitter\n\
         \x20   if tick >= 30 then e.emitting = true end\n\
         \x20   return { ParticleEmitter = e }\n\
         end\n",
    )
    .unwrap();
    let emitter = format!(
        "rate = 60.0\nlifetime = 2.0\nvelocity = [0.0, 0.6, 0.0]\ncolor_start = [2.0, 1.0, 0.3]\n\
         size_start = 0.3\nemitting = false\n\
         [entity.components.Script]\npath = \"{}\"\nfunction = \"on_tick\"",
        script.display()
    );
    let scene = write_scene(&dir, "lit", &small_scene(None, &emitter, 4));
    let dark = write_scene(&dir, "dark", &small_scene(None, "", 4));

    // Before the script lights it: idle, exactly nothing drawn.
    let before = inspect_emitter(&scene, 20);
    assert_eq!(before["emitting"], false);
    assert_eq!(before["age"], 0.0);
    assert!(render(&scene, &dir, 20) == render(&dark, &dir, 20));

    // Ten ticks after: a run about ten ticks old, not 40.
    let after = inspect_emitter(&scene, 40);
    assert_eq!(after["emitting"], true);
    assert!(after["stopped_at"].is_null(), "{after}");
    let age = after["age"].as_f64().unwrap();
    let dt = 1.0 / 60.0;
    assert!(
        (8.0 * dt..=11.0 * dt).contains(&age),
        "the run should start when lit, age {age}"
    );
    let lit = render(&scene, &dir, 40);
    let center = SIZE / 2;
    assert!(
        luma(&lit, center, center) > luma(&render(&dark, &dir, 40), center, center) + 20.0,
        "the lit emitter should show at the origin"
    );
    // Young particles haven't risen far: nothing near the top yet, though
    // a long-running emitter reaches it.
    let prewarmed = write_scene(
        &dir,
        "prewarmed",
        &small_scene(
            None,
            "rate = 60.0\nlifetime = 2.0\nvelocity = [0.0, 0.6, 0.0]\ncolor_start = [2.0, 1.0, 0.3]\nsize_start = 0.3\nage = 5.0",
            4,
        ),
    );
    let high = SIZE * 30 / 100;
    assert!(luma(&render(&prewarmed, &dir, 40), center, high) > luma(&lit, center, high) + 20.0);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_emitter_round_trips_through_inspect() {
    let emitter = inspect_emitter(Path::new(PARTICLES_SCENE), 60);
    assert_eq!(emitter["shape"], "disc");
    assert_eq!(emitter["seed"], 1);
    assert_eq!(emitter["emitting"], true);
    assert!(emitter["texture"].is_null());
    assert!(emitter["stopped_at"].is_null());
    let color: Vec<f64> = emitter["color_start"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_f64().unwrap())
        .collect();
    for (got, want) in color.iter().zip([1.2, 0.42, 0.09]) {
        assert!((got - want).abs() < 1e-6, "{color:?}");
    }
    // Authored at 2 s; the system advanced it by 60 ticks of 1/60 s.
    assert!(
        (emitter["age"].as_f64().unwrap() - 3.0).abs() < 1e-4,
        "{emitter}"
    );
    // The dump is itself a valid scene component: render a scene built
    // from it, and it must match the original at the same age (one more
    // tick each).
    let dir = scratch_dir();
    let mut table = String::new();
    for (key, value) in emitter.as_object().unwrap() {
        if !value.is_null() {
            table += &format!("{key} = {value}\n");
        }
    }
    let rebuilt = write_scene(&dir, "rebuilt", &small_scene(None, &table, 4));
    let original_table = std::fs::read_to_string(PARTICLES_SCENE)
        .unwrap()
        .split("[entity.components.ParticleEmitter]\n")
        .nth(1)
        .unwrap()
        .split("\n\n")
        .next()
        .unwrap()
        .replace("age = 2.0", &format!("age = {}", emitter["age"]));
    let original = write_scene(&dir, "original", &small_scene(None, &original_table, 4));
    assert!(render(&rebuilt, &dir, 1) == render(&original, &dir, 1));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn bad_emitter_values_fail_loudly_with_stable_codes() {
    let dir = scratch_dir();
    let base = "rate = 10.0\nlifetime = 1.0";
    let with = |line: &str| format!("{base}\n{line}");
    let invalid = "RENDER_INVALID_PARTICLE_EMITTER";
    let parse = "SCENE_COMPONENT_ERROR";
    let cases = [
        // Value-level, checked at render time.
        (
            "negative_rate",
            "rate = -1.0\nlifetime = 1.0".to_string(),
            invalid,
        ),
        (
            "zero_lifetime",
            "rate = 1.0\nlifetime = 0.0".to_string(),
            invalid,
        ),
        ("jitter_one", with("lifetime_jitter = 1.0"), invalid),
        ("negative_radius", with("radius = -0.5"), invalid),
        (
            "negative_spread",
            with("velocity_spread = [0.0, -1.0, 0.0]"),
            invalid,
        ),
        (
            "negative_color",
            with("color_end = [0.0, -0.1, 0.0]"),
            invalid,
        ),
        ("negative_size", with("size_start = -0.1"), invalid),
        ("negative_age", with("age = -2.0"), invalid),
        (
            "too_many",
            "rate = 70000.0\nlifetime = 1.0".to_string(),
            "RENDER_TOO_MANY_PARTICLES",
        ),
        // Parse-level: a missing or misspelled key, a wrong type, an
        // unknown shape, or TOML nan/inf (no JSON form).
        ("missing_rate", "lifetime = 1.0".to_string(), parse),
        ("misspelled", with("colour_start = [1.0, 1.0, 1.0]"), parse),
        (
            "string",
            "rate = \"lots\"\nlifetime = 1.0".to_string(),
            parse,
        ),
        ("cone", with("shape = \"cone\""), parse),
        ("two_component", with("velocity = [0.0, 1.0]"), parse),
        ("nan", "rate = nan\nlifetime = 1.0".to_string(), parse),
        ("infinite", "rate = 10.0\nlifetime = inf".to_string(), parse),
    ];
    for (name, emitter, code) in cases {
        let scene = write_scene(&dir, name, &small_scene(None, &emitter, 4));
        let stderr = render_with(&scene, &dir, (16, 16), 1)
            .err()
            .unwrap_or_else(|| panic!("{name}: `{emitter}` should fail to render"));
        // The last line: some Vulkan drivers print warnings to stderr first.
        let last = stderr.trim().lines().last().unwrap_or_default();
        let json: serde_json::Value = serde_json::from_str(last)
            .unwrap_or_else(|e| panic!("{name}: stderr isn't JSON ({e}): {stderr}"));
        assert_eq!(json["error"]["code"], code, "{name}: {stderr}");
        match code {
            "RENDER_INVALID_PARTICLE_EMITTER" => assert!(
                json["error"]["context"]["entity"].is_string(),
                "{name}: context should name the entity: {stderr}"
            ),
            "RENDER_TOO_MANY_PARTICLES" => {
                assert_eq!(json["error"]["context"]["particles"], 70001, "{stderr}");
                assert_eq!(json["error"]["context"]["max"], 65536, "{stderr}");
            }
            _ => {}
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// Smoke that stays and a flash that goes (ADR-0126), from a scene file:
/// the system keeps the one's track and despawns the other.
#[test]
fn a_world_space_emitter_is_tracked_and_a_one_shot_despawned() {
    let dir = scratch_dir();
    let text = small_scene(None, "rate = 30.0\nlifetime = 0.5\nspace = \"world\"", 1)
        + "\n[[entity]]\nname = \"flash\"\ncomponents.Transform = {}\n\
         components.ParticleEmitter = { rate = 0.0, burst = 12, lifetime = 0.1, despawn = true }\n";
    let scene = write_scene(&dir, "both", &text);
    let inspect = |ticks: &str| -> serde_json::Value {
        let output = Command::cargo_bin("engine")
            .unwrap()
            .args(["inspect", "--scene", scene.to_str().unwrap()])
            .args(["--ticks", ticks, "--format", "json"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    };
    let named = |dump: &serde_json::Value, name: &str| {
        let entities = dump["entities"].as_array().unwrap();
        let found = entities
            .iter()
            .find(|e| e["components"]["SceneName"] == name);
        found.map(|e| e["components"].clone())
    };
    let early = inspect("3");
    assert_eq!(
        named(&early, "flash").unwrap()["ParticleEmitter"]["burst"],
        12
    );
    let late = inspect("20");
    assert!(named(&late, "flash").is_none());
    let emitter = named(&late, "emitter").unwrap();
    assert_eq!(emitter["ParticleEmitter"]["space"], "world");
    assert_eq!(emitter["EmitterTrack"]["points"], 2);
    assert_eq!(late, inspect("20"));
    std::fs::remove_dir_all(&dir).ok();
}
