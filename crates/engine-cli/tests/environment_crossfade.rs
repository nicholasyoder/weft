//! Environment-map crossfade (ADR-0040), through the real scene/CLI
//! surface: `[environment] map_b` and `map_blend` fade the sky, the
//! diffuse irradiance and the specular reflections from one HDRI to
//! another, a game system can ramp the blend tick by tick, and bad input
//! fails with stable codes. The golden image lives in `render.rs`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;
use engine_cli::Game;
use engine_core::scheduler::{SystemArgs, SystemError};
use engine_scene::SystemRegistry;

const ASSETS_DIR: &str = "tests/fixtures/assets";
const CROSSFADE_SCENE: &str = "tests/fixtures/scenes/render_environment_crossfade.toml";
/// `tests/fixtures/hdr/test_sky.hdr`: blue sky, brown ground, a
/// radiance-50 sun at +X, 25 degrees up.
const DAY_HASH: &str = "fb265f059bc1b2c95cf5f7232dbfedfdbd0ea884d5a92019f9b05c24316863a4";
/// `tests/fixtures/hdr/test_dusk.hdr`: purple zenith, orange horizon, dark
/// ground, a low orange sun at +Z, 8 degrees up.
const DUSK_HASH: &str = "f3175792e14d98c801e79c4bff041ee16541825d9557518960accddf642a0ea6";
/// A plain PNG texture in `ASSETS_DIR` (the Cesium logo).
const PNG_TEXTURE_HASH: &str = "2ee1a0310d92cfcca69dcb3c0380e9612828f47172f8cb3b394ea0ddfb9f11e0";

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "engine-cli-crossfade-test-{}-{n}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A camera at the origin looking along `forward`, optionally a rough
/// white sphere filling the view (so every pixel is lit surface, no sky),
/// a zero-intensity `Light` (all light comes from the environment), and
/// the given `[environment]` body.
fn scene(environment: &str, forward: [f32; 3], sphere: bool) -> String {
    let mut text = format!(
        "[environment]\n{environment}\n\n\
         [[entity]]\nname = \"camera\"\n\
         [entity.components.Transform]\nposition = [0.0, 0.0, 0.0]\n\
         [entity.components.Camera]\ntarget = [{}, {}, {}]\nfov_y_degrees = 30.0\n\n\
         [[entity]]\nname = \"no_sun\"\n\
         [entity.components.Transform]\n\
         [entity.components.Light]\ntype = \"directional\"\ndirection = [0.0, -1.0, 0.0]\n\
         color = [1.0, 1.0, 1.0]\nintensity = 0.0\n",
        forward[0], forward[1], forward[2]
    );
    if sphere {
        text.push_str(&format!(
            "\n[[entity]]\nname = \"ball\"\n\
             [entity.components.Transform]\nposition = [{}, {}, {}]\n\
             [entity.components.MeshRef]\nmesh = \"sphere\"\n\
             [entity.components.Material]\ncolor = [0.9, 0.9, 0.9]\nroughness = 0.6\n",
            forward[0] * 1.2,
            forward[1] * 1.2,
            forward[2] * 1.2,
        ));
    }
    text
}

fn render_command(scene_text: &str) -> (Command, PathBuf) {
    let dir = scratch_dir();
    let scene = dir.join("scene.toml");
    std::fs::write(&scene, scene_text).unwrap();
    let out = dir.join("out.png");
    let mut cmd = Command::cargo_bin("engine").unwrap();
    cmd.env_remove("DISPLAY").args([
        "render",
        scene.to_str().unwrap(),
        "--to",
        out.to_str().unwrap(),
        "--assets-dir",
        ASSETS_DIR,
        "--width",
        "32",
        "--height",
        "32",
        "--format",
        "json",
    ]);
    (cmd, out)
}

fn render(scene_text: &str) -> image::RgbaImage {
    let (mut cmd, out) = render_command(scene_text);
    cmd.assert().success();
    image::open(&out).unwrap().into_rgba8()
}

fn mean_rgb(image: &image::RgbaImage) -> [f64; 3] {
    let mut sum = [0.0; 3];
    for p in image.pixels() {
        for c in 0..3 {
            sum[c] += p[c] as f64;
        }
    }
    let n = (image.width() * image.height()) as f64;
    sum.map(|s| s / n)
}

fn max_channel_diff(a: &image::RgbaImage, b: &image::RgbaImage) -> u8 {
    a.pixels()
        .zip(b.pixels())
        .flat_map(|(p, q)| (0..3).map(move |c| p[c].abs_diff(q[c])))
        .max()
        .unwrap()
}

/// Day at `map`, dusk at `map_b` turned and brightened as in the golden,
/// faded by `blend`.
fn crossfade(blend: f32) -> String {
    format!(
        "map = \"{DAY_HASH}\"\nmap_b = \"{DUSK_HASH}\"\nmap_b_intensity = 1.5\n\
         map_b_rotation = 45.0\nmap_blend = {blend:?}"
    )
}

/// What `crossfade(1.0)` should look like: the dusk map alone, with the
/// same intensity and rotation.
fn dusk_alone() -> String {
    format!("map = \"{DUSK_HASH}\"\nmap_intensity = 1.5\nmap_rotation = 45.0")
}

/// Looking between the two suns, a little up: sky only.
const SKY_VIEW: [f32; 3] = [0.92, 0.3, 0.38];

#[test]
fn a_second_map_at_blend_zero_renders_exactly_like_one_map() {
    for sphere in [false, true] {
        let one = render(&scene(&format!("map = \"{DAY_HASH}\""), SKY_VIEW, sphere));
        let omitted = render(&scene(
            &format!("map = \"{DAY_HASH}\"\nmap_b = \"{DUSK_HASH}\""),
            SKY_VIEW,
            sphere,
        ));
        let zero = render(&scene(&crossfade(0.0), SKY_VIEW, sphere));
        assert_eq!(
            one, omitted,
            "map_b with map_blend omitted (sphere {sphere})"
        );
        assert_eq!(one, zero, "map_b with map_blend = 0 (sphere {sphere})");
    }
}

/// At blend 1 only `map_b` shows, with its own intensity and rotation:
/// the sky and the lighting match the dusk map used on its own (to within
/// rounding, since the arithmetic order differs).
#[test]
fn blend_one_renders_like_the_second_map_alone() {
    for sphere in [false, true] {
        let blended = render(&scene(&crossfade(1.0), SKY_VIEW, sphere));
        let alone = render(&scene(&dusk_alone(), SKY_VIEW, sphere));
        let diff = max_channel_diff(&blended, &alone);
        assert!(
            diff <= 1,
            "blend 1 vs dusk alone differ by {diff} (sphere {sphere})"
        );
    }
}

/// The sky and a surface lit only by the environment both move
/// monotonically from the day map's color toward the dusk map's: less
/// blue, relatively more red, and darker, as the blend goes 0 → 0.25 →
/// 0.5 → 0.75 → 1.
#[test]
fn the_sky_and_its_lighting_fade_together() {
    for sphere in [false, true] {
        let blends = [0.0, 0.25, 0.5, 0.75, 1.0];
        let means: Vec<[f64; 3]> = blends
            .iter()
            .map(|&b| mean_rgb(&render(&scene(&crossfade(b), SKY_VIEW, sphere))))
            .collect();
        for pair in means.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            assert!(
                b[2] < a[2] - 1.0,
                "blue should fall as the blend rises (sphere {sphere}): {means:?}"
            );
            assert!(
                b[0] / b[2] > a[0] / a[2],
                "the red/blue ratio should rise as the blend rises (sphere {sphere}): {means:?}"
            );
        }
    }
}

/// Both maps' own rotations apply: looking toward the dusk sun after the
/// golden's 45 degree turn (its sun at atan2(z, x) = 45 degrees) shows it
/// at blend 1, and the same view without the turn doesn't. The dusk sun
/// (radiance 40) only shows in the sky with `map_b_lighting_clamp` above
/// it; at the default 16 it's taken out of the sky (ADR-0042).
#[test]
fn map_b_rotation_turns_only_the_second_map() {
    let toward = [0.6929, 0.1405, 0.6929]; // 45 degrees around, 8 up.
    let center = |environment: &str| {
        render(&scene(environment, toward, false))
            .get_pixel(16, 16)
            .0
    };
    let turned = center(&format!("{}\nmap_b_lighting_clamp = 100.0", crossfade(1.0)));
    let unturned = center(&format!(
        "map = \"{DAY_HASH}\"\nmap_b = \"{DUSK_HASH}\"\nmap_b_intensity = 1.5\nmap_blend = 1.0\n\
         map_b_lighting_clamp = 100.0"
    ));
    assert!(
        turned[0] > 240 && turned[1] > 200,
        "the turned dusk sun should be at the center: {turned:?}"
    );
    assert!(
        unturned[0] < 240,
        "without map_b_rotation the dusk sun is elsewhere: {unturned:?}"
    );
}

/// The golden scene is deterministic through `engine test`, and `engine
/// inspect` shows its entities and, as the top-level `environment` key
/// (ADR-0041), the `[environment]` it authored with every default filled
/// in.
#[test]
fn the_crossfade_scene_is_deterministic_and_inspectable() {
    Command::cargo_bin("engine")
        .unwrap()
        .args(["test", "--scene", CROSSFADE_SCENE, "--ticks", "3"])
        .assert()
        .success();
    let output = Command::cargo_bin("engine")
        .unwrap()
        .args([
            "inspect",
            "--scene",
            CROSSFADE_SCENE,
            "--ticks",
            "1",
            "--format",
            "json",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let json: serde_json::Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(json["entities"].as_array().unwrap().len(), 5, "{json}");
    let environment = &json["environment"];
    assert_eq!(environment["map"], DAY_HASH, "{environment}");
    assert_eq!(environment["map_b"], DUSK_HASH);
    assert_eq!(environment["map_blend"], 0.5);
    assert_eq!(environment["map_b_intensity"], 1.5);
    assert_eq!(environment["map_b_rotation"], 45.0);
    assert_eq!(environment["map_intensity"], 1.0);
    assert_eq!(environment["map_b_lighting_clamp"], 16.0);
    assert_eq!(
        json["audio"],
        serde_json::json!({"master": 1.0, "music": 1.0, "sfx": 1.0})
    );

    let dir = scratch_dir();
    let render_twice: Vec<Vec<u8>> = (0..2)
        .map(|i| {
            let out = dir.join(format!("{i}.png"));
            Command::cargo_bin("engine")
                .unwrap()
                .env_remove("DISPLAY")
                .args([
                    "render",
                    CROSSFADE_SCENE,
                    "--to",
                    out.to_str().unwrap(),
                    "--assets-dir",
                    ASSETS_DIR,
                    "--width",
                    "64",
                    "--height",
                    "64",
                ])
                .assert()
                .success();
            std::fs::read(&out).unwrap()
        })
        .collect();
    assert_eq!(render_twice[0], render_twice[1]);
    std::fs::remove_dir_all(&dir).ok();
}

/// A game's day cycle, in miniature: fades `map_blend` from 0 to 1 over
/// 40 ticks by writing the `EnvironmentSettings` resource, which the
/// renderer re-reads every frame.
fn dusk_fade(args: &mut SystemArgs) -> Result<(), SystemError> {
    let environment = args
        .resources
        .get_mut::<engine_core::EnvironmentSettings>()
        .expect("scenes always have EnvironmentSettings");
    environment.map_blend = (args.tick as f32 / 40.0).min(1.0);
    Ok(())
}

fn fading_game() -> Game {
    fn systems() -> SystemRegistry {
        let mut systems = engine_cli::registry::systems();
        systems.register("dusk_fade", dusk_fade);
        systems
    }
    Game::new("crossfade-test", engine_cli::registry::components, systems)
}

/// A system ramping `map_blend` drives the crossfade: rendering the
/// fading scene after N ticks is byte-identical to rendering the static
/// scene at the blend the system had reached.
#[test]
fn a_game_system_can_fade_the_environment() {
    let dir = scratch_dir();
    let fading = write_fading_scene(&dir);
    let static_text = std::fs::read_to_string(CROSSFADE_SCENE).unwrap();
    let game = fading_game();
    let render_fading = |ticks: u64| {
        let out = dir.join(format!("fading-{ticks}.png"));
        game.render_scene(&fading, 1, ticks, 64, 64, Path::new(ASSETS_DIR), &out)
            .unwrap();
        std::fs::read(&out).unwrap()
    };
    let render_static = |blend: &str| {
        let scene = dir.join(format!("static-{blend}.toml"));
        std::fs::write(
            &scene,
            static_text.replace("map_blend = 0.5", &format!("map_blend = {blend}")),
        )
        .unwrap();
        let out = dir.join(format!("static-{blend}.png"));
        game.render_scene(&scene, 1, 0, 64, 64, Path::new(ASSETS_DIR), &out)
            .unwrap();
        std::fs::read(&out).unwrap()
    };
    // The scheduler passes the tick being stepped, starting at 0, so after
    // N ticks the last write was (N - 1) / 40.
    assert_eq!(render_fading(0), render_static("0.0"));
    assert_eq!(render_fading(21), render_static("0.5"));
    assert_eq!(render_fading(60), render_static("1.0"));
    std::fs::remove_dir_all(&dir).ok();
}

/// The fading scene: the golden one, starting at blend 0, with
/// `dusk_fade` attached.
fn write_fading_scene(dir: &Path) -> PathBuf {
    let fading = dir.join("fading.toml");
    let static_text = std::fs::read_to_string(CROSSFADE_SCENE).unwrap();
    std::fs::write(
        &fading,
        format!(
            "{}\n[[system]]\nname = \"dusk_fade\"\n",
            static_text.replace("map_blend = 0.5", "map_blend = 0.0")
        ),
    )
    .unwrap();
    fading
}

/// A system's write to `EnvironmentSettings` is in the world dump
/// (ADR-0041) at exactly the tick it happened, the same dump `engine
/// inspect`/`run`/`test` and `weft_inspect` print.
#[test]
fn a_system_fading_the_environment_shows_in_inspect() {
    let dir = scratch_dir();
    let fading = write_fading_scene(&dir);
    let game = fading_game();
    let blend_after = |ticks: u64| {
        let world = game
            .run_and_dump(
                engine_cli::SimSource::Scene(fading.clone()),
                1,
                ticks,
                Path::new(ASSETS_DIR),
            )
            .unwrap();
        assert_eq!(world["tick"], ticks);
        assert_eq!(world["environment"]["map_b"], DUSK_HASH);
        world["environment"]["map_blend"].as_f64().unwrap()
    };
    // The last write after N ticks was (N - 1) / 40, capped at 1.
    assert_eq!(blend_after(1), 0.0);
    assert_eq!(blend_after(11), 0.25);
    assert_eq!(blend_after(21), 0.5);
    assert_eq!(blend_after(60), 1.0);
    std::fs::remove_dir_all(&dir).ok();
}

/// Bumped on every call, across runs in one process: two runs of the same
/// scene see different values, which is exactly a nondeterministic system.
static CALLS: AtomicU64 = AtomicU64::new(0);

/// Writes a blend that depends on hidden process state, not on the seed
/// or the tick: the kind of bug `engine test` exists to catch.
fn leaky_fade(args: &mut SystemArgs) -> Result<(), SystemError> {
    let calls = CALLS.fetch_add(1, Ordering::Relaxed);
    args.resources
        .get_mut::<engine_core::EnvironmentSettings>()
        .expect("scenes always have EnvironmentSettings")
        .map_blend = (calls % 7) as f32 / 8.0;
    Ok(())
}

fn leaky_game() -> Game {
    fn systems() -> SystemRegistry {
        let mut systems = engine_cli::registry::systems();
        systems.register("dusk_fade", leaky_fade);
        systems
    }
    Game::new(
        "leaky-crossfade-test",
        engine_cli::registry::components,
        systems,
    )
}

/// `engine test` (and `weft_test`, which shares `verify_determinism`)
/// catches a system writing the environment nondeterministically, though
/// no entity changes: the two runs differ only in `environment`. The same
/// scene with the deterministic `dusk_fade` passes.
#[test]
fn engine_test_catches_a_nondeterministic_environment_write() {
    let dir = scratch_dir();
    let fading = write_fading_scene(&dir);
    let source = || engine_cli::SimSource::Scene(fading.clone());
    let assets = Path::new(ASSETS_DIR);

    fading_game()
        .verify_determinism(source(), 1, 5, assets)
        .unwrap_or_else(|_| panic!("dusk_fade is deterministic"));

    match leaky_game().verify_determinism(source(), 1, 5, assets) {
        Err(engine_cli::DeterminismResult::Mismatch(fail)) => {
            assert_eq!(fail.json_a["entities"], fail.json_b["entities"]);
            assert_eq!(fail.json_a["audio"], fail.json_b["audio"]);
            assert_ne!(
                fail.json_a["environment"]["map_blend"],
                fail.json_b["environment"]["map_blend"]
            );
        }
        Err(engine_cli::DeterminismResult::Error(e)) => panic!("unexpected error: {e:?}"),
        Ok(_) => panic!("a nondeterministic environment write must fail `engine test`"),
    }

    // Through the CLI entry point itself, `engine test` exits non-zero.
    let scene = fading.to_str().unwrap();
    let args = [
        "leaky", "test", "--scene", scene, "--ticks", "5", "--format", "json",
    ];
    assert_eq!(
        engine_cli::cli::run_from(&leaky_game(), args),
        std::process::ExitCode::FAILURE
    );
    let args = [
        "fading", "test", "--scene", scene, "--ticks", "5", "--format", "json",
    ];
    assert_eq!(
        engine_cli::cli::run_from(&fading_game(), args),
        std::process::ExitCode::SUCCESS
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// The dumped environment written back as `[environment]` reloads to the
/// same settings, once the keys the dump fills in for the inactive mode
/// are dropped: `null` maps (TOML has none), and the hemisphere fields
/// beside a map, which ADR-0031 rejects as silently unused (ADR-0041).
/// The haze (ADR-0071) goes back as an inline table, its `color` as
/// written.
#[test]
fn the_dumped_environment_round_trips_into_a_scene() {
    let dir = scratch_dir();
    let fading = write_fading_scene(&dir);
    let text = std::fs::read_to_string(&fading).unwrap();
    let at = text.find("[[entity]]").unwrap();
    let haze =
        "[environment.haze]\ndensity = 0.002\nstart_distance = 10.0\ncolor = [0.5, 0.6, 0.7]\n\n";
    std::fs::write(&fading, format!("{}{haze}{}", &text[..at], &text[at..])).unwrap();
    let game = fading_game();
    let assets = Path::new(ASSETS_DIR);
    let dumped = game
        .run_and_dump(engine_cli::SimSource::Scene(fading.clone()), 1, 21, assets)
        .unwrap()["environment"]
        .clone();

    let mut table = String::from("[environment]\n");
    for (key, value) in dumped.as_object().unwrap() {
        let hemisphere = matches!(key.as_str(), "sky_color" | "ground_color" | "intensity");
        if let Some(fields) = value.as_object() {
            let fields: Vec<String> = fields.iter().map(|(k, v)| format!("{k} = {v}")).collect();
            table += &format!("{key} = {{ {} }}\n", fields.join(", "));
        } else if !value.is_null() && !hemisphere {
            table += &format!("{key} = {value}\n");
        }
    }
    let static_text = std::fs::read_to_string(CROSSFADE_SCENE).unwrap();
    let entities = &static_text[static_text.find("[[entity]]").unwrap()..];
    let rebuilt = dir.join("rebuilt.toml");
    std::fs::write(&rebuilt, format!("{table}\n{entities}")).unwrap();

    let reloaded = game
        .run_and_dump(engine_cli::SimSource::Scene(rebuilt), 1, 1, assets)
        .unwrap()["environment"]
        .clone();
    assert_eq!(reloaded, dumped);
    assert_eq!(reloaded["map_blend"], 0.5);
    assert_eq!(reloaded["haze"]["start_distance"], 10.0);
    std::fs::remove_dir_all(&dir).ok();
}

/// Every bad crossfade input fails loudly with a stable code, never a
/// silent fallback to one map.
#[test]
fn bad_crossfade_input_fails_with_stable_codes() {
    let missing = "00".repeat(32);
    let both = format!("map = \"{DAY_HASH}\"\nmap_b = \"{DUSK_HASH}\"");
    let cases: Vec<(String, &str, &str)> = vec![
        // Values, checked at render time (a system can write them too).
        (
            format!("{both}\nmap_blend = 1.5"),
            "RENDER_INVALID_ENVIRONMENT",
            "map_blend",
        ),
        (
            format!("{both}\nmap_blend = -0.5"),
            "RENDER_INVALID_ENVIRONMENT",
            "map_blend",
        ),
        (
            format!("{both}\nmap_blend = nan"),
            "RENDER_INVALID_ENVIRONMENT",
            "map_blend",
        ),
        (
            format!("{both}\nmap_blend = inf"),
            "RENDER_INVALID_ENVIRONMENT",
            "map_blend",
        ),
        (
            format!("{both}\nmap_b_intensity = -1.0"),
            "RENDER_INVALID_ENVIRONMENT",
            "map_b_intensity",
        ),
        (
            format!("{both}\nmap_b_rotation = inf"),
            "RENDER_INVALID_ENVIRONMENT",
            "map_b_rotation",
        ),
        (
            format!("{both}\nmap_b_lighting_clamp = 0.0"),
            "RENDER_INVALID_ENVIRONMENT",
            "map_b_lighting_clamp",
        ),
        // The second map itself: a texture, or nothing at that hash. Both
        // fail even at blend 0, since `map_b` is loaded up front.
        (
            format!("map = \"{DAY_HASH}\"\nmap_b = \"{PNG_TEXTURE_HASH}\""),
            "RENDER_ASSET_ERROR",
            "not an environment map",
        ),
        (
            format!("map = \"{DAY_HASH}\"\nmap_b = \"{missing}\""),
            "RENDER_ASSET_ERROR",
            &missing,
        ),
        // Keys that need something absent, at load.
        (
            format!("map_b = \"{DUSK_HASH}\""),
            "SCENE_PARSE_ERROR",
            "map_b",
        ),
        (
            format!("map = \"{DAY_HASH}\"\nmap_blend = 0.5"),
            "SCENE_PARSE_ERROR",
            "map_blend",
        ),
        (
            format!("map = \"{DAY_HASH}\"\nmap_b_intensity = 2.0"),
            "SCENE_PARSE_ERROR",
            "map_b_intensity",
        ),
        (
            format!("{both}\nsky_color = [1.0, 1.0, 1.0]"),
            "SCENE_PARSE_ERROR",
            "sky_color",
        ),
        (
            format!("{both}\nmap_bb = 1.0"),
            "SCENE_PARSE_ERROR",
            "map_bb",
        ),
        (
            format!("{both}\nmap_blend = \"half\""),
            "SCENE_PARSE_ERROR",
            "map_blend",
        ),
    ];
    for (environment, code, mention) in cases {
        let (mut cmd, _) = render_command(&scene(&environment, SKY_VIEW, false));
        let output = cmd.assert().failure().get_output().clone();
        let stderr = String::from_utf8_lossy(&output.stderr);
        // The last line: some Vulkan drivers print warnings to stderr first.
        let last = stderr.trim().lines().last().unwrap_or_default();
        let json: serde_json::Value = serde_json::from_str(last)
            .unwrap_or_else(|e| panic!("{environment}: stderr isn't JSON ({e}): {stderr}"));
        assert_eq!(json["error"]["code"], code, "{environment}: {stderr}");
        assert!(
            last.contains(mention),
            "{environment}: the error should mention `{mention}`: {last}"
        );
    }
}
