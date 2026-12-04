//! Light probes (ADR-0054), through the real scene text format →
//! `engine render`/`inspect` path: a room seen through its front wall is
//! lit inside by its probe, not the open sky, while the ground outside
//! the box renders exactly as without one; two probes crossfade across
//! their overlap; a box-projected reflection lands where a mirror's would;
//! rendering is deterministic; a script can move a probe; and bad values
//! fail loudly.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;

const ROOM: &str = "tests/fixtures/scenes/render_light_probes.toml";
const BLEND: &str = "tests/fixtures/scenes/render_light_probe_blend.toml";
const PARALLAX: &str = "tests/fixtures/scenes/render_light_probe_parallax.toml";
const SIZE: u32 = 256;

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "engine-cli-light-probe-test-{}-{n}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn engine() -> Command {
    let mut command = Command::cargo_bin("engine").unwrap();
    command.env_remove("DISPLAY");
    command
}

fn render(scene: &Path) -> Result<image::RgbaImage, serde_json::Value> {
    let out = scratch_dir().join("frame.png");
    let output = engine()
        .args([
            "render",
            scene.to_str().unwrap(),
            "--to",
            out.to_str().unwrap(),
            "--width",
            &SIZE.to_string(),
            "--height",
            &SIZE.to_string(),
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    if !output.status.success() {
        return Err(error_json(&output.stderr)["error"].clone());
    }
    let image = image::open(&out).unwrap().into_rgba8();
    std::fs::remove_dir_all(out.parent().unwrap()).ok();
    Ok(image)
}

/// The `{"error": ...}` line of a failed command's stderr (a GPU driver
/// may print warnings before it).
fn error_json(stderr: &[u8]) -> serde_json::Value {
    let text = String::from_utf8_lossy(stderr);
    text.lines()
        .rev()
        .find_map(|line| serde_json::from_str(line).ok())
        .unwrap_or_else(|| panic!("no JSON error in stderr: {text}"))
}

/// Writes `text` as a scene in `dir`.
fn write_scene(dir: &Path, name: &str, text: &str) -> PathBuf {
    let path = dir.join(format!("{name}.toml"));
    std::fs::write(&path, text).unwrap();
    path
}

/// A fixture scene's text with its probes, the entities from the first
/// one on (they're last in every fixture), left out.
fn without_probes(scene: &str) -> String {
    let text = std::fs::read_to_string(scene).unwrap();
    let start = text.find("[[entity]]\nname = \"probe").unwrap();
    text[..start].to_string()
}

/// Mean luminance (the channels' mean) of the pixels in `x` × `y`.
fn mean(image: &image::RgbaImage, x: std::ops::Range<u32>, y: std::ops::Range<u32>) -> f64 {
    let mut sum = 0.0;
    let mut count = 0.0;
    for py in y {
        for px in x.clone() {
            let p = image.get_pixel(px, py).0;
            sum += (f64::from(p[0]) + f64::from(p[1]) + f64::from(p[2])) / 3.0;
            count += 1.0;
        }
    }
    sum / count
}

/// Inside the probe's box, the room is lit by what the probe sees (the
/// sky through the window, the sunlit floor, the walls), not by the open
/// sky: its back wall and floor are far darker than with no probe. Outside
/// the box the environment lights as before: the ground in front of the
/// room (the bottom of the frame, past the 0.2 m the box reaches beyond
/// the front wall) is byte for byte what it is without one.
#[test]
fn a_room_is_lit_by_its_probe_and_the_ground_outside_by_the_sky() {
    let dir = scratch_dir();
    let with = render(Path::new(ROOM)).unwrap();
    let without = render(&write_scene(&dir, "no_probe", &without_probes(ROOM))).unwrap();
    for (name, x, y) in [
        ("back wall", 130..150, 75..100),
        ("floor", 150..200, 175..195),
        ("ceiling", 100..160, 25..40),
    ] {
        let (lit, open) = (mean(&with, x.clone(), y.clone()), mean(&without, x, y));
        assert!(
            lit < 0.6 * open,
            "{name}: {lit} with the probe, {open} without"
        );
    }
    for y in 240..SIZE {
        for x in 0..SIZE {
            assert_eq!(with.get_pixel(x, y), without.get_pixel(x, y), "({x}, {y})");
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// Two probes that overlap by about their blend distance crossfade: along
/// the back wall, the floor and the ceiling the light changes from the
/// window's half to the far half in small steps, where the same boxes
/// with no blend, meeting edge to edge, change it in one.
#[test]
fn two_probes_crossfade_across_their_overlap() {
    let dir = scratch_dir();
    let blended = render(Path::new(BLEND)).unwrap();
    let text = std::fs::read_to_string(BLEND).unwrap();
    let hard = text
        .replace("position = [-1.7, 1.5, 0]", "position = [-2.0, 1.5, 0]")
        .replace("position = [1.7, 1.5, 0]", "position = [2.0, 1.5, 0]")
        .replace(
            "size = [4.6, 3.4, 6.4]\nblend_distance = [1.0, 0.2, 0.2]",
            "size = [4.0, 3.4, 6.4]\nblend_distance = [0.0, 0.2, 0.2]",
        );
    assert_ne!(hard, text);
    let hard = render(&write_scene(&dir, "hard", &hard)).unwrap();
    let luminance = |image: &image::RgbaImage, x: u32, y: u32| mean(image, x..x + 1, y..y + 1);
    for (name, y) in [("back wall", 95), ("floor", 200)] {
        let step = |image: &image::RgbaImage| {
            (75..214)
                .map(|x| (luminance(image, x + 1, y) - luminance(image, x, y)).abs())
                .fold(0.0, f64::max)
        };
        let range = (75..215)
            .map(|x| luminance(&blended, x, y))
            .fold((f64::MAX, 0.0f64), |(lo, hi), l| (lo.min(l), hi.max(l)));
        assert!(range.1 - range.0 > 30.0, "{name}: {range:?}");
        assert!(step(&blended) < 6.0, "{name}: {}", step(&blended));
        assert!(step(&hard) > 30.0, "{name}: {}", step(&hard));
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// Where the floor reflects the orange panel on the back wall: the mean
/// column of the frame's lower part's strongly orange pixels, and how many
/// there are.
fn reflection(image: &image::RgbaImage) -> (f64, usize) {
    let mut columns = Vec::new();
    for y in 150..SIZE {
        for x in 0..SIZE {
            let p = image.get_pixel(x, y).0;
            if i32::from(p[0]) - i32::from(p[2]) > 100 {
                columns.push(f64::from(x));
            }
        }
    }
    (
        columns.iter().sum::<f64>() / columns.len().max(1) as f64,
        columns.len(),
    )
}

/// With box projection, the polished floor reflects the panel straight
/// below it, where a mirror would, though the probe sees the panel from
/// the room's centre (the panel spans columns 144 to 179); without, the
/// reflection is where the probe's view of it points, far to the right.
#[test]
fn a_box_projected_reflection_lands_where_a_mirrors_would() {
    let dir = scratch_dir();
    let projected = render(Path::new(PARALLAX)).unwrap();
    let text = std::fs::read_to_string(PARALLAX).unwrap().replace(
        "blend_distance = [0.2, 0.2, 0.2]\n",
        "blend_distance = [0.2, 0.2, 0.2]\nbox_projection = false\n",
    );
    let unprojected = render(&write_scene(&dir, "unprojected", &text)).unwrap();
    let (column, pixels) = reflection(&projected);
    assert!((column - 161.5).abs() < 6.0, "{column}");
    assert!(pixels > 500, "{pixels}");
    let (column, pixels) = reflection(&unprojected);
    assert!(column > 185.0 || pixels < 300, "{column}, {pixels}");
    std::fs::remove_dir_all(&dir).ok();
}

/// A capture is a pure function of the scene: two renders are byte for
/// byte the same.
#[test]
fn rendering_a_scene_with_probes_is_deterministic() {
    let a = render(Path::new(BLEND)).unwrap();
    let b = render(Path::new(BLEND)).unwrap();
    assert!(a == b, "two renders of the same scene differ");
}

/// A script can change a probe like any component: shrinking it to a box
/// that holds the room renders as the room's authored probe, and it's
/// recaptured from what it sees then.
#[test]
fn a_script_can_change_a_probe() {
    let dir = scratch_dir();
    let script = dir.join("grow.lua");
    std::fs::write(
        &script,
        "function on_tick(components, tick, dt)\n\
         \x20   local probe = components.LightProbe\n\
         \x20   if tick >= 5 then\n\
         \x20       probe.size = { 6.4, 3.4, 6.4 }\n\
         \x20   end\n\
         \x20   return { LightProbe = probe }\n\
         end\n",
    )
    .unwrap();
    let text = std::fs::read_to_string(ROOM).unwrap();
    let scripted = text.replace("size = [6.4, 3.4, 6.4]", "size = [1.0, 1.0, 1.0]")
        + &format!(
            "[entity.components.Script]\npath = \"{}\"\nfunction = \"on_tick\"\n",
            script.display()
        );
    let scripted = render(&write_scene(&dir, "scripted", &scripted)).unwrap();
    let authored = render(Path::new(ROOM)).unwrap();
    assert!(
        scripted == authored,
        "the scripted probe renders differently"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// `inspect` shows a `LightProbe` with its defaults (no blend, box
/// projection on).
#[test]
fn inspect_shows_a_light_probe_with_its_defaults() {
    let dir = scratch_dir();
    let text = without_probes(ROOM)
        + "[[entity]]\nname = \"probe\"\n\n[entity.components.Transform]\n\
           position = [0.0, 1.5, 0.0]\n\n[entity.components.LightProbe]\n\
           size = [6.4, 3.4, 6.4]\n";
    let scene = write_scene(&dir, "inspect", &text);
    let output = engine()
        .args([
            "inspect",
            "--scene",
            scene.to_str().unwrap(),
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let world: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let probe = world["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["components"]["SceneName"] == "probe")
        .unwrap();
    let probe = &probe["components"]["LightProbe"];
    let size: Vec<f64> = probe["size"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    assert!(
        size.iter()
            .zip([6.4, 3.4, 6.4])
            .all(|(a, b)| (a - b).abs() < 1e-6),
        "{size:?}"
    );
    assert_eq!(probe["blend_distance"], serde_json::json!([0.0, 0.0, 0.0]));
    assert_eq!(probe["box_projection"], serde_json::json!(true));
    std::fs::remove_dir_all(&dir).ok();
}

/// A misspelled or mistyped key fails to load; a bad value fails to
/// render with `RENDER_INVALID_LIGHT_PROBE` naming the entity; a 17th
/// probe is `RENDER_TOO_MANY_LIGHT_PROBES`.
#[test]
fn bad_light_probes_fail_loudly() {
    let dir = scratch_dir();
    let room = without_probes(ROOM);
    let probe = |table: &str| {
        format!(
            "{room}[[entity]]\nname = \"probe\"\n\n[entity.components.Transform]\n\
             position = [0.0, 1.5, 0.0]\n\n[entity.components.LightProbe]\n{table}\n"
        )
    };
    for (name, table) in [
        (
            "typo",
            "size = [1.0, 1.0, 1.0]\nblend_distanc = [0.1, 0.1, 0.1]",
        ),
        ("scalar", "size = [1.0, 1.0, 1.0]\nblend_distance = 0.1"),
        ("missing", "blend_distance = [0.1, 0.1, 0.1]"),
    ] {
        let scene = write_scene(&dir, name, &probe(table));
        let output = engine()
            .args(["inspect", "--scene", scene.to_str().unwrap()])
            .args(["--format", "json"])
            .output()
            .unwrap();
        assert!(!output.status.success(), "{name}");
        let error = &error_json(&output.stderr)["error"];
        assert_eq!(error["code"], "SCENE_COMPONENT_ERROR", "{name}: {error}");
        assert_eq!(error["context"]["component"], "LightProbe", "{name}");
    }
    for (name, table, field) in [
        ("flat", "size = [6.4, 0.0, 6.4]", "size"),
        (
            "wide_blend",
            "size = [6.4, 3.4, 6.4]\nblend_distance = [0.2, 2.0, 0.2]",
            "blend_distance",
        ),
    ] {
        let error = render(&write_scene(&dir, name, &probe(table))).unwrap_err();
        assert_eq!(
            error["code"], "RENDER_INVALID_LIGHT_PROBE",
            "{name}: {error}"
        );
        assert!(error["context"]["entity"].is_string(), "{name}: {error}");
        assert!(
            error["message"].as_str().unwrap().contains(field),
            "{error}"
        );
    }
    let turned = probe("size = [6.4, 3.4, 6.4]").replace(
        "position = [0.0, 1.5, 0.0]\n\n[entity.components.LightProbe]",
        "position = [0.0, 1.5, 0.0]\nrotation = [0.0, 0.3826834, 0.0, 0.9238795]\n\n\
         [entity.components.LightProbe]",
    );
    let error = render(&write_scene(&dir, "turned", &turned)).unwrap_err();
    assert_eq!(error["code"], "RENDER_INVALID_LIGHT_PROBE");
    assert!(error["message"].as_str().unwrap().contains("rotation"));
    let mut many = room.clone();
    for i in 0..17 {
        many += &format!(
            "[[entity]]\nname = \"probe_{i}\"\n\n[entity.components.Transform]\n\
             position = [{i}.0, 1.5, 0.0]\n\n[entity.components.LightProbe]\n\
             size = [1.0, 1.0, 1.0]\n\n"
        );
    }
    let error = render(&write_scene(&dir, "many", &many)).unwrap_err();
    assert_eq!(error["code"], "RENDER_TOO_MANY_LIGHT_PROBES");
    assert_eq!(error["context"]["probes"], 17);
    assert_eq!(error["context"]["max"], 16);
    std::fs::remove_dir_all(&dir).ok();
}
