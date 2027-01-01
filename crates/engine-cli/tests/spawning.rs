//! Prefabs spawned while the sim runs (ADR-0120), by name and place, from
//! the scene's own library.

use std::path::{Path, PathBuf};

use engine_cli::{Game, RenderRequest, Response, RunRequest, TestRequest};
use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::sim::Sim;
use engine_core::{entity_named, Transform};
use engine_physics::{InitialVelocity, PhysicsState, QueryFilter};
use engine_scene::{spawn_prefab, SystemRegistry};
use glam::{Quat, Vec3};
use serde_json::Value;

const SCENE: &str = "tests/fixtures/scenes/spawning.toml";

/// Throws a grenade every 10 ticks from tick 5, and puts a hound and a
/// beacon down at tick 5.
fn director(args: &mut SystemArgs) -> Result<(), SystemError> {
    if args.tick == 5 {
        let at = Transform::from_position(Vec3::X * -2.0);
        spawn_prefab(args.world, args.resources, "hound", at, Some("rex"))?;
        spawn_prefab(
            args.world,
            args.resources,
            "beacon",
            Transform::default(),
            None,
        )?;
    }
    if args.tick % 10 == 5 {
        let at = Transform::from_position(Vec3::Y * 2.0);
        let grenade = spawn_prefab(args.world, args.resources, "grenade", at, None)?;
        let thrown = InitialVelocity::linear(Vec3::X * 6.0);
        args.world.insert_one(grenade.first(), thrown).unwrap();
    }
    Ok(())
}

fn stray(args: &mut SystemArgs) -> Result<(), SystemError> {
    spawn_prefab(
        args.world,
        args.resources,
        "leg",
        Transform::default(),
        None,
    )?;
    Ok(())
}

fn systems() -> SystemRegistry {
    let mut systems = engine_cli::registry::systems();
    systems.register("director", director);
    systems.register("stray", stray);
    systems
}

fn game() -> Game {
    Game::new("spawner", engine_cli::registry::components, systems)
}

fn sim() -> Sim {
    game()
        .build_sim(
            engine_cli::SimSource::Scene(SCENE.into()),
            1,
            Path::new("assets"),
        )
        .unwrap()
}

/// `SCENE` with `system` before physics, in a directory of its own.
fn scene_with(system: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("weft-spawning-{system}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("scene.toml");
    let text = std::fs::read_to_string(SCENE).unwrap().replace(
        "[[system]]\n",
        &format!("[[system]]\nname = \"{system}\"\n[[system]]\n"),
    );
    std::fs::write(&path, text).unwrap();
    path
}

fn components<'a>(world: &'a Value, name: &str) -> &'a Value {
    &world["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["components"]["SceneName"] == name)
        .unwrap_or_else(|| panic!("no '{name}'"))["components"]
}

#[test]
fn a_spawned_prefab_is_what_the_scene_would_have_placed() {
    let mut sim = sim();
    let at = Transform {
        position: Vec3::new(3.0, 0.0, -2.0),
        rotation: Quat::from_xyzw(0.0, 0.6, 0.0, 0.8),
        scale: Vec3::ONE,
    };
    let hound = spawn_prefab(&mut sim.world, &sim.resources, "hound", at, None).unwrap();
    assert_eq!(hound.name, "hound_1");
    let parts: Vec<&str> = hound.parts().map(|(path, _)| path).collect();
    let paths = [
        "body",
        "core",
        "left/upper",
        "left/foot",
        "right/upper",
        "right/foot",
    ];
    assert_eq!(parts, paths);
    assert_eq!(hound.entities().len(), 6);
    assert_eq!(hound.part("body"), Some(hound.first()));
    assert_eq!(hound.part("left"), None);

    let components = engine_cli::registry::components();
    let dumpers = components.dumpers();
    let dump = |sim: &Sim, entity| {
        let entity = sim.world.entity(entity).unwrap();
        let all: serde_json::Map<String, Value> = dumpers
            .iter()
            .filter_map(|dumper| dumper(&entity))
            .map(|(name, value)| (name.to_string(), value))
            .collect();
        all
    };
    for (path, entity) in hound.parts() {
        // Found by its whole name too.
        assert_eq!(
            entity_named(&sim.world, &format!("hound_1/{path}")),
            Some(entity)
        );
        let twin = entity_named(&sim.world, &format!("placed/{path}")).unwrap();
        let (spawned, placed) = (dump(&sim, entity), dump(&sim, twin));
        assert!(spawned.contains_key("Transform"));
        assert_eq!(spawned, placed, "{path}");
    }

    hound.despawn(&mut sim.world);
    assert_eq!(entity_named(&sim.world, "hound_1/body"), None);
    // Its name isn't handed out again.
    let next = spawn_prefab(&mut sim.world, &sim.resources, "hound", at, None).unwrap();
    assert_eq!(next.name, "hound_2");
}

#[test]
fn a_spawned_body_is_in_physics_and_its_weak_point_can_be_shot() {
    let mut sim = sim();
    sim.run(3).unwrap();
    let at = Transform::from_position(Vec3::X * -4.0);
    let rex = spawn_prefab(&mut sim.world, &sim.resources, "hound", at, Some("rex")).unwrap();
    sim.step().unwrap();
    let physics = sim.resources.get::<PhysicsState>().unwrap();
    let shot = |filter: QueryFilter| {
        physics
            .cast_ray_filtered(Vec3::new(-4.0, 0.7, 8.0), Vec3::NEG_Z, 50.0, &filter)
            .unwrap()
            .map(|hit| hit.entity)
    };
    assert_eq!(shot(QueryFilter::new()), rex.part("body"));
    assert_eq!(shot(QueryFilter::new().mask(1 | 4)), rex.part("core"));
    let all_of_it = QueryFilter::new().exclude(rex.entities());
    assert_eq!(shot(all_of_it), None);

    rex.despawn(&mut sim.world);
    sim.step().unwrap();
    let physics = sim.resources.get::<PhysicsState>().unwrap();
    assert!(!physics.has_body(rex.first()));
}

#[test]
fn a_system_spawns_and_throws_and_it_all_runs_the_same_twice() {
    let scene = scene_with("director");
    let request = |ticks| RunRequest {
        scene: Some(scene.clone()),
        ticks: Some(ticks),
        ..Default::default()
    };
    // Spawned at tick 5, before physics: one tick on its way in that
    // tick's dump, and the beacon's script has run.
    let run = game().run_op(request(6)).unwrap().into_json();
    let world = &run["world"];
    let x = components(world, "grenade_2")["Transform"]["position"][0]
        .as_f64()
        .unwrap();
    assert!((x - 0.1).abs() < 1e-3, "{x}");
    assert_eq!(components(world, "rex/body")["ScenePrefab"], "hound");
    let up = |world: &Value| {
        components(world, "beacon_1")["Transform"]["position"][1]
            .as_f64()
            .unwrap()
    };
    assert_eq!(up(world), 1.0);
    let run = game().run_op(request(30)).unwrap().into_json();
    assert_eq!(up(&run["world"]), 25.0);
    components(&run["world"], "grenade_4");

    let test = game().test_op(TestRequest {
        scene: Some(scene.clone()),
        ticks: Some(40),
        ..Default::default()
    });
    assert!(test.is_ok(), "{:?}", test.err());
    std::fs::remove_dir_all(scene.parent().unwrap()).unwrap();
}

#[test]
fn what_is_spawned_is_drawn() {
    let scene = scene_with("director");
    let to = scene.with_file_name("shot.png");
    let drawables = |ticks| {
        let shot = game()
            .render_op(RenderRequest {
                to: to.clone(),
                scene: Some(scene.clone()),
                ticks: Some(ticks),
                ..Default::default()
            })
            .unwrap()
            .into_json();
        shot["stats"]["drawables"].as_u64().unwrap()
    };
    let before = drawables(5);
    // The hound's five meshes and a grenade.
    assert_eq!(drawables(6), before + 6);
    std::fs::remove_dir_all(scene.parent().unwrap()).unwrap();
}

#[test]
fn a_spawn_that_cannot_be_says_why_and_spawns_nothing() {
    let mut sim = sim();
    let count = sim.world.len();
    let here = Transform::default();
    let mut spawn = |prefab: &str, at: Transform, name: Option<&str>| {
        let error = spawn_prefab(&mut sim.world, &sim.resources, prefab, at, name).unwrap_err();
        assert_eq!(sim.world.len(), count, "{error}");
        (error.code(), error.to_string())
    };
    let (code, message) = spawn("leg", here, None);
    assert_eq!(code, "SCENE_PREFAB_NOT_SPAWNABLE");
    assert!(
        message.contains("listed: beacon, grenade, hound"),
        "{message}"
    );
    let (code, message) = spawn("hond", here, None);
    assert_eq!(code, "SCENE_UNKNOWN_PREFAB");
    assert!(message.contains("the game spawned"), "{message}");
    for (at, name) in [
        (here, Some("placed")),
        (here, Some("camera")),
        (here, Some("")),
        (Transform::from_position(Vec3::NAN), None),
        (
            Transform {
                rotation: Quat::from_xyzw(0.0, 0.0, 0.0, 0.0),
                ..here
            },
            None,
        ),
    ] {
        let (code, message) = spawn("hound", at, name);
        assert_eq!(code, "SCENE_PREFAB_INSTANCE_ERROR", "{message}");
    }

    // A sim with no scene has none to spawn.
    let mut bare = Sim::new(1, 1.0 / 60.0);
    let error = spawn_prefab(&mut bare.world, &bare.resources, "hound", here, None).unwrap_err();
    assert_eq!(error.code(), "SCENE_UNKNOWN_PREFAB");
}

#[test]
fn a_systems_failed_spawn_fails_the_tick() {
    let scene = scene_with("stray");
    let error = game()
        .run_op(RunRequest {
            scene: Some(scene.clone()),
            ticks: Some(1),
            ..Default::default()
        })
        .err()
        .unwrap();
    assert_eq!(error.code, "SCENE_PREFAB_NOT_SPAWNABLE");
    assert_eq!(error.context["system"], "stray");
    std::fs::remove_dir_all(scene.parent().unwrap()).unwrap();
}

#[test]
fn a_spawnable_prefab_is_checked_when_the_scene_loads() {
    let dir = std::env::temp_dir().join(format!("weft-spawnable-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("scene.toml");
    let load = |scene: &str| {
        std::fs::write(&path, scene).unwrap();
        let request = RunRequest {
            scene: Some(path.clone()),
            ticks: Some(1),
            ..Default::default()
        };
        game().run_op(request).err().map(|e| (e.code, e.message))
    };
    let bad = "[prefab.orb.components]\nMeshRef = { mesh = \"sphere\" }\n";
    // Unlisted and unplaced, it isn't looked into.
    assert!(load(bad).is_none());
    let (code, message) = load(&format!("spawnable = [\"orb\"]\n{bad}")).unwrap();
    assert_eq!(code, "SCENE_MISSING_COMPONENT", "{message}");
    let (code, message) = load(&format!("spawnable = [\"orc\"]\n{bad}")).unwrap();
    assert_eq!(code, "SCENE_UNKNOWN_PREFAB");
    assert!(message.contains("`spawnable` lists"), "{message}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_grounded_prefab_is_settled_where_it_is_spawned() {
    // Ground rising 1 m per metre along +X: x + 32 high.
    let dir = std::env::temp_dir().join(format!("weft-spawn-ground-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let image = image::ImageBuffer::<image::Luma<u16>, Vec<u16>>::from_fn(65, 65, |x, _| {
        image::Luma([(x * 65535 / 64) as u16])
    });
    let png = dir.join("ramp.png");
    image.save(&png).unwrap();
    let assets = dir.join("assets");
    let store = engine_assets::AssetStore::new(&assets);
    let hash = engine_assets::import_heightmap(&png, &store).unwrap().hash;
    let scene = dir.join("scene.toml");
    std::fs::write(
        &scene,
        format!(
            r#"spawnable = ["post"]
[prefab.post]
components.Grounded = {{ sink = 0.5 }}
[[prefab.post.part]]
name = "foot"
components.Transform = {{}}
[[prefab.post.part]]
name = "top"
components.Transform = {{ position = [0.0, 2.0, 0.0] }}
[[entity]]
name = "ground"
components.Transform = {{}}
components.Terrain = {{ heightmap = "{hash}", size = [64.0, 64.0], height_range = [0.0, 64.0], layers = [{{}}] }}
"#
        ),
    )
    .unwrap();
    let mut sim = game()
        .build_sim(engine_cli::SimSource::Scene(scene), 1, &assets)
        .unwrap();
    for x in [3.0, -7.0] {
        let at = Transform::from_position(Vec3::new(x, 99.0, 1.0));
        let post = spawn_prefab(&mut sim.world, &sim.resources, "post", at, None).unwrap();
        let y = |part: &str| {
            let entity = post.part(part).unwrap();
            sim.world.get::<&Transform>(entity).unwrap().position.y
        };
        assert!((y("foot") - (x + 31.5)).abs() < 1e-2, "{}", y("foot"));
        assert!((y("top") - y("foot") - 2.0).abs() < 1e-3);
    }
    let count = sim.world.len();
    let off = Transform::from_position(Vec3::X * 90.0);
    let error = spawn_prefab(&mut sim.world, &sim.resources, "post", off, None).unwrap_err();
    assert_eq!(error.code(), "SCENE_GROUND_OFF_TERRAIN");
    assert_eq!(sim.world.len(), count);
    std::fs::remove_dir_all(&dir).unwrap();
}
