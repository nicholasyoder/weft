//! Placements settled on the terrain at load (ADR-0074): a `Grounded`
//! entity or prefab placement's height becomes the one at which its feet
//! reach the ground, before the first tick, through the real CLI.
//!
//! The ground is a 64 m square terrain rising 1 m per metre along +X
//! (45°): 0 m at x = -32 and 64 m at x = +32, so the ground's height at
//! `x` is `x + 32`, flat along z.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;
use glam::{Quat, Vec3};
use serde_json::Value;

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "engine-cli-grounded-test-{}-{n}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A store in `dir` holding the 45° ramp's heightmap, and its hash.
fn ramp_store(dir: &Path) -> (PathBuf, String) {
    let side = 65u32;
    let image = image::ImageBuffer::<image::Luma<u16>, Vec<u16>>::from_fn(side, side, |x, _| {
        image::Luma([(x * 65535 / (side - 1)) as u16])
    });
    let png = dir.join("ramp.png");
    image.save(&png).unwrap();
    let assets = dir.join("assets");
    let store = engine_assets::AssetStore::new(&assets);
    let imported = engine_assets::import_heightmap(&png, &store).unwrap();
    (assets, imported.hash)
}

fn terrain(hash: &str, transform: &str) -> String {
    format!(
        r#"[[entity]]
name = "ground"
components.Transform = {transform}
components.Terrain = {{ heightmap = "{hash}", size = [64.0, 64.0], height_range = [0.0, 64.0], layers = [{{}}] }}
"#
    )
}

/// `engine inspect` of `scene` (written to `dir`) over `assets`: the world,
/// or the error envelope.
fn inspect(dir: &Path, assets: &Path, scene: &str) -> Result<Value, Value> {
    let path = dir.join("scene.toml");
    std::fs::write(&path, scene).unwrap();
    let output = Command::cargo_bin("engine")
        .unwrap()
        .args(["inspect", "--scene", path.to_str().unwrap()])
        .args(["--assets-dir", assets.to_str().unwrap()])
        .args(["--ticks", "1", "--format", "json"])
        .output()
        .unwrap();
    if output.status.success() {
        Ok(serde_json::from_slice(&output.stdout).unwrap())
    } else {
        let err: Value = serde_json::from_slice(&output.stderr)
            .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&output.stderr)));
        Err(err["error"].clone())
    }
}

fn transform(world: &Value, name: &str) -> (Vec3, Quat) {
    let c = &world["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["components"]["SceneName"] == name)
        .unwrap_or_else(|| panic!("no '{name}' in {world}"))["components"];
    let v = |key: &str| -> Vec<f32> {
        c["Transform"][key]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap() as f32)
            .collect()
    };
    let (p, r) = (v("position"), v("rotation"));
    (
        Vec3::new(p[0], p[1], p[2]),
        Quat::from_xyzw(r[0], r[1], r[2], r[3]),
    )
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-3
}

/// A plain entity settles its own Transform: the origin on the ground,
/// `sink` below it, the lowest of its feet's grounds when it has feet
/// (scaled and turned with it), and its x, z, turn and scale kept.
#[test]
fn a_grounded_entity_settles_its_feet_on_the_terrain() {
    let dir = scratch_dir();
    let (assets, hash) = ramp_store(&dir);
    let scene = format!(
        r#"{}
[[entity]]
name = "origin"
components.Transform = {{ position = [3.0, 100.0, -5.0] }}
components.Grounded = {{}}

[[entity]]
name = "sunk"
components.Transform = {{ position = [3.0, -40.0, -5.0] }}
components.Grounded = {{ sink = 0.5 }}

# Feet a metre either side along the slope: the downhill one, at x = 2,
# reaches the ground (34 m); the uphill one is buried.
[[entity]]
name = "across"
components.Transform = {{ position = [3.0, 0.0, 0.0] }}
components.Grounded = {{ feet = [[1.0, 0.0, 0.0], [-1.0, 0.0, 0.0]] }}

# A foot 0.2 m up the thing: the thing sits 0.2 m lower to reach.
[[entity]]
name = "raised_foot"
components.Transform = {{ position = [3.0, 0.0, 0.0] }}
components.Grounded = {{ feet = [[0.0, 0.2, 1.0]] }}

# Turned a half turn about Y and doubled, the foot at +X lands 2 m
# downhill, at x = 1.
[[entity]]
name = "turned"
components.Transform = {{ position = [3.0, 0.0, 0.0], rotation = [0.0, 1.0, 0.0, 0.0], scale = [2.0, 2.0, 2.0] }}
components.Grounded = {{ feet = [[1.0, 0.0, 0.0]] }}

# Laid along the slope: its up is the ground's normal.
[[entity]]
name = "log"
components.Transform = {{ position = [3.0, 0.0, 0.0] }}
components.Grounded = {{ align = 1.0 }}
"#,
        terrain(&hash, "{}")
    );
    let world = inspect(&dir, &assets, &scene).unwrap();
    let (p, r) = transform(&world, "origin");
    assert!(close(p.y, 35.0) && p.x == 3.0 && p.z == -5.0, "{p}");
    assert_eq!(r, Quat::IDENTITY);
    assert!(close(transform(&world, "sunk").0.y, 34.5));
    assert!(close(transform(&world, "across").0.y, 34.0));
    assert!(close(transform(&world, "raised_foot").0.y, 34.8));
    assert!(close(transform(&world, "turned").0.y, 33.0));
    let (p, r) = transform(&world, "log");
    assert!(close(p.y, 35.0), "{p}");
    let up = r * Vec3::Y;
    let normal = Vec3::new(-1.0, 1.0, 0.0).normalize();
    assert!((up - normal).length() < 1e-4, "{up}");
    // Settling consumes the component: the dump has the settled Transform.
    let log = world["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["components"]["SceneName"] == "log")
        .unwrap();
    assert!(log["components"].get("Grounded").is_none(), "{log}");
    std::fs::remove_dir_all(&dir).ok();
}

/// A multi-part prefab instance settles as one: its parts move together,
/// keeping their places on it, and a prefab's own `Grounded` is the
/// default its instances override field by field.
#[test]
fn a_prefab_placement_settles_as_one() {
    let dir = scratch_dir();
    let (assets, hash) = ramp_store(&dir);
    let scene = format!(
        r#"{}
[[prefab.post.part]]
name = "base"
components.Transform = {{}}
[[prefab.post.part]]
name = "top"
components.Transform = {{ position = [0.0, 2.0, 0.0] }}

[[entity]]
name = "post"
prefab = "post"
components.Transform = {{ position = [3.0, 0.0, 0.0] }}
components.Grounded = {{ feet = [[-1.0, 0.0, 0.0]] }}

[[entity]]
name = "leaning"
prefab = "post"
components.Transform = {{ position = [3.0, 0.0, 6.0] }}
components.Grounded = {{ align = 1.0 }}

# A library-style prefab carrying its own Grounded, placed as a part of a
# group (as the trail's woodland is), one placement overriding its sink.
[prefab.stone]
components.Transform = {{}}
components.Grounded = {{ feet = [[1.0, 0.0, 0.0]], sink = 0.25 }}

[[prefab.stones.part]]
name = "a"
prefab = "stone"
components.Transform = {{ position = [-10.0, 0.0, 0.0] }}
[[prefab.stones.part]]
name = "b"
prefab = "stone"
components.Transform = {{ position = [10.0, 0.0, 0.0] }}
components.Grounded = {{ sink = 1.0 }}

[[entity]]
name = "stones"
prefab = "stones"
components.Transform = {{ position = [0.0, 50.0, 4.0] }}
"#,
        terrain(&hash, "{}")
    );
    let world = inspect(&dir, &assets, &scene).unwrap();
    // The foot at x = 2 reaches the ground (34 m); the top stays 2 m up.
    assert!(close(transform(&world, "post/base").0.y, 34.0));
    assert!(close(transform(&world, "post/top").0.y, 36.0));
    // Tilted about the base, the top leans downhill with it.
    let (base, r) = transform(&world, "leaning/base");
    let (top, _) = transform(&world, "leaning/top");
    assert!(close(base.y, 35.0), "{base}");
    let lean = Vec3::new(-1.0, 1.0, 0.0).normalize() * 2.0;
    assert!((top - base - lean).length() < 1e-3, "{base} {top}");
    assert!((r * Vec3::Y - lean / 2.0).length() < 1e-4);
    // The stones: feet at x = -9 and x = 11, under the group's y of 50.
    assert!(close(transform(&world, "stones/a").0.y, 23.0 - 0.25));
    assert!(close(transform(&world, "stones/b").0.y, 43.0 - 1.0));
    std::fs::remove_dir_all(&dir).ok();
}

/// The terrain's own placement counts: moved and turned a quarter turn,
/// its rise is along -Z.
#[test]
fn a_moved_and_turned_terrain_is_the_ground() {
    let dir = scratch_dir();
    let (assets, hash) = ramp_store(&dir);
    let half = std::f32::consts::FRAC_1_SQRT_2;
    let scene = format!(
        r#"{}
[[entity]]
name = "thing"
components.Transform = {{ position = [100.0, 0.0, -3.0] }}
components.Grounded = {{}}
"#,
        terrain(
            &hash,
            &format!("{{ position = [100.0, 5.0, 0.0], rotation = [0.0, {half}, 0.0, {half}] }}"),
        )
    );
    let world = inspect(&dir, &assets, &scene).unwrap();
    // Local +X is world -Z: z = -3 is 3 m up the ramp from its middle.
    assert!(close(transform(&world, "thing").0.y, 5.0 + 35.0));
    std::fs::remove_dir_all(&dir).ok();
}

/// Every way settling can fail is a structured error naming the entity.
#[test]
fn grounding_failures_are_structured_errors() {
    let dir = scratch_dir();
    let (assets, hash) = ramp_store(&dir);
    let thing = |grounded: &str, x: f32| {
        format!(
            "[[entity]]\nname = \"thing\"\ncomponents.Transform = {{ position = [{x:.1}, 0.0, 0.0] }}\ncomponents.Grounded = {grounded}\n"
        )
    };
    let ground = terrain(&hash, "{}");
    let missing = terrain(&"ab".repeat(32), "{}");
    let cases = [
        (thing("{}", 0.0), "SCENE_GROUND_NO_TERRAIN"),
        (
            format!("{ground}{}", thing("{}", 40.0)),
            "SCENE_GROUND_OFF_TERRAIN",
        ),
        (
            format!("{ground}{}", thing("{ feet = [[0.0, 0.0, 40.0]] }", 0.0)),
            "SCENE_GROUND_OFF_TERRAIN",
        ),
        (
            format!("{missing}{}", thing("{}", 0.0)),
            "SCENE_GROUND_HEIGHTMAP_ERROR",
        ),
        (
            format!("{ground}{}", thing("{ align = 2.0 }", 0.0)),
            "SCENE_COMPONENT_ERROR",
        ),
        (
            format!("{ground}{}", thing("{ feet = [] }", 0.0)),
            "SCENE_COMPONENT_ERROR",
        ),
        (
            format!("{ground}[[entity]]\nname = \"thing\"\ncomponents.Grounded = {{}}\n"),
            "SCENE_MISSING_COMPONENT",
        ),
        (
            format!(
                "{ground}[[prefab.pair.part]]\nname = \"a\"\ncomponents.Transform = {{}}\n\
                 [[entity]]\nname = \"thing\"\nprefab = \"pair\"\ncomponents.Transform = {{}}\n\
                 [entity.parts.a.components.Grounded]\nsink = 1.0\n"
            ),
            "SCENE_PREFAB_INSTANCE_ERROR",
        ),
    ];
    for (scene, code) in cases {
        let err = inspect(&dir, &assets, &scene).expect_err(&scene);
        assert_eq!(err["code"], code, "{scene}\n{err}");
        if code.starts_with("SCENE_GROUND") {
            assert!(err["context"]["path"].is_string(), "{err}");
        }
        match code {
            "SCENE_GROUND_NO_TERRAIN" => assert_eq!(err["context"]["entity"], "thing"),
            "SCENE_GROUND_OFF_TERRAIN" => {
                assert_eq!(err["context"]["entity"], "thing");
                assert!(err["context"]["point"].is_array(), "{err}");
            }
            "SCENE_GROUND_HEIGHTMAP_ERROR" => {
                assert_eq!(err["context"]["terrain"], "ground");
                assert_eq!(err["context"]["cause"], "ASSET_NOT_FOUND", "{err}");
            }
            _ => {}
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// A scene loaded in Rust settles with `engine_scene::settle_on_ground`
/// once its `AssetsDir` is in; without one, it says so.
#[test]
fn settling_from_rust_needs_the_asset_store() {
    let dir = scratch_dir();
    let (assets, hash) = ramp_store(&dir);
    let path = dir.join("rust.toml");
    std::fs::write(
        &path,
        format!(
            "{}[[entity]]\nname = \"thing\"\ncomponents.Transform = {{ position = [0.0, 9.0, 0.0] }}\ncomponents.Grounded = {{}}\n",
            terrain(&hash, "{}")
        ),
    )
    .unwrap();
    let components = engine_cli::registry::components();
    let systems = engine_cli::registry::systems();
    let (mut sim, _) = engine_scene::load(&path, 1, &components, &systems).unwrap();
    let err = engine_scene::settle_on_ground(&mut sim, &path).unwrap_err();
    assert_eq!(err.code(), "SCENE_GROUND_NO_ASSET_STORE");
    sim.resources.insert(engine_core::AssetsDir(assets));
    engine_scene::settle_on_ground(&mut sim, &path).unwrap();
    // Settled once: again changes nothing.
    engine_scene::settle_on_ground(&mut sim, &path).unwrap();
    let y = sim
        .world
        .query::<&engine_core::Transform>()
        .iter()
        .map(|(_, t)| t.position.y)
        .fold(f32::NEG_INFINITY, f32::max);
    assert!(close(y, 32.0), "{y}");
    std::fs::remove_dir_all(&dir).ok();
}
