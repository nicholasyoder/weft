//! A dumped `environment` writes back as `[environment]` (AGENTS.md,
//! "Output shape"): drop its `null` keys, write the rest as they are
//! (`haze`, `wind` and `ambient_occlusion` as subtables), and the scene loads to the same dump.
//! The dump prints every key, the map-only and hemisphere ones included,
//! so those load at their defaults whichever side of `map` they're on.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use engine_cli::SimSource;

const DAY: &str = "fb265f059bc1b2c95cf5f7232dbfedfdbd0ea884d5a92019f9b05c24316863a4";
const DUSK: &str = "f3175792e14d98c801e79c4bff041ee16541825d9557518960accddf642a0ea6";

fn write_scene(environment: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "engine-cli-environment-round-trip-{}-{n}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("scene.toml");
    std::fs::write(
        &path,
        format!(
            "{environment}\n\n[[entity]]\nname = \"camera\"\n\
             components.Transform = {{ position = [0.0, 1.0, 5.0] }}\n\
             components.Camera = {{ target = [0.0, 0.0, 0.0] }}\n"
        ),
    )
    .unwrap();
    path
}

fn dump(scene: &Path) -> serde_json::Value {
    engine_cli::testbed::game()
        .run_and_dump(
            SimSource::Scene(scene.to_path_buf()),
            1,
            1,
            "assets".as_ref(),
        )
        .unwrap_or_else(|e| panic!("{}: {e:?}", scene.display()))
}

/// AGENTS.md's recipe: drop the `null` keys, keep everything else.
fn written_back(environment: &serde_json::Value) -> String {
    let mut table = environment.as_object().unwrap().clone();
    table.retain(|_, v| !v.is_null());
    let value = toml::Value::try_from(serde_json::Value::Object(table)).unwrap();
    let mut document = toml::Table::new();
    document.insert("environment".into(), value);
    toml::to_string(&document).unwrap()
}

#[test]
fn a_dumped_environment_loads_back_to_the_same_dump() {
    let cases = [
        // No table at all: every key dumps at its default.
        String::new(),
        // The hemisphere fallback with haze and wind.
        "[environment]\nsky_color = [0.2, 0.3, 0.5]\nground_color = [0.1, 0.1, 0.05]\n\
         intensity = 0.6\n\
         [environment.haze]\ndensity = 0.002\nheight_falloff = 0.01\ncolor = [0.5, 0.6, 0.7]\n\
         sun_scatter = 0.3\n\
         [environment.wind]\nstrength = 0.4\ndirection = [0.6, 0.8]\ngust_size = 25.0\n\
         [environment.ambient_occlusion]\nstrength = 1.5\nradius = 0.8\nquality = \"high\""
            .to_string(),
        // One map, its settings and the sun disc.
        format!(
            "[environment]\nmap = \"{DAY}\"\nmap_intensity = 1.5\nmap_rotation = 30.0\n\
             map_lighting_clamp = 8.0\nsun_disc_size = 1.2\nsun_disc_intensity = 0.5\n\
             ground_albedo = [0.2, 0.18, 0.15]"
        ),
        // Two maps crossfading.
        format!(
            "[environment]\nmap = \"{DAY}\"\nmap_b = \"{DUSK}\"\nmap_b_intensity = 0.7\n\
             map_b_rotation = 90.0\nmap_b_lighting_clamp = 4.0\nmap_blend = 0.25\n\
             [environment.haze]\ndensity = 0.001\ncolor = \"sky\""
        ),
    ];
    for environment in cases {
        let first = dump(&write_scene(&environment));
        let text = written_back(&first["environment"]);
        let second = dump(&write_scene(&text));
        assert_eq!(
            first["environment"], second["environment"],
            "{environment}\n--- written back as ---\n{text}"
        );
    }
}

/// Accepting the dump's defaults doesn't let a value that would do
/// nothing through: off the default, each still fails to load.
#[test]
fn a_key_without_what_it_applies_to_still_fails_off_its_default() {
    let cases = [
        ("map_intensity = 2.0", "map_intensity"),
        ("map_rotation = 1.0", "map_rotation"),
        ("map_lighting_clamp = 8.0", "map_lighting_clamp"),
        ("sun_disc_size = 1.0", "sun_disc_size"),
        ("sun_disc_intensity = 0.5", "sun_disc_intensity"),
        ("ground_albedo = [0.2, 0.2, 0.2]", "ground_albedo"),
        ("map_b_intensity = 2.0", "map_b_intensity"),
        ("map_blend = 0.5", "map_blend"),
        (&format!("map = \"{DAY}\"\nintensity = 0.5"), "intensity"),
        (
            &format!("map = \"{DAY}\"\nsky_color = [1.0, 1.0, 1.0]"),
            "sky_color",
        ),
        (
            &format!("map = \"{DAY}\"\nmap_b_rotation = 10.0"),
            "map_b_rotation",
        ),
    ];
    for (body, key) in cases {
        let scene = write_scene(&format!("[environment]\n{body}"));
        let err = engine_cli::testbed::game()
            .run_and_dump(SimSource::Scene(scene), 1, 1, "assets".as_ref())
            .expect_err(body);
        assert_eq!(err.code, "SCENE_PARSE_ERROR", "{body}");
        assert!(err.message.contains(key), "{body}: {}", err.message);
    }
}
