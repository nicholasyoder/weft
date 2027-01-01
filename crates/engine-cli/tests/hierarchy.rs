//! Entities that go where another goes (ADR-0125), from a scene and a
//! spawned prefab, through physics, scripts and the picture.

use std::path::{Path, PathBuf};

use engine_cli::{Game, RenderRequest, Response, RunRequest, TestRequest};
use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::sim::Sim;
use engine_core::{entity_named, ChildOf, Transform};
use engine_physics::{BodyType, InitialVelocity, PhysicsState, QueryFilter, RigidBody};
use engine_scene::{spawn_prefab, SystemRegistry};
use glam::{Quat, Vec3};

const SCENE: &str = "tests/fixtures/scenes/drone.toml";

/// Flies the placed drone along x by its `Transform`, turning it, and
/// spins its blades on their ducts.
fn fly(args: &mut SystemArgs) -> Result<(), SystemError> {
    let t = args.tick as f32;
    let chassis = entity_named(args.world, "placed/chassis").unwrap();
    {
        let mut at = args.world.get::<&mut Transform>(chassis).unwrap();
        at.position = Vec3::new(0.1 * t, 1.5, 0.0);
        at.rotation = Quat::from_rotation_y(0.05 * t);
    }
    for side in ["left", "right"] {
        let blades = entity_named(args.world, &format!("placed/{side}/blades")).unwrap();
        let mut link = args.world.get::<&mut ChildOf>(blades).unwrap();
        link.offset.as_mut().unwrap().rotation = Quat::from_rotation_y(t);
    }
    Ok(())
}

/// Sends it forward as a character instead.
fn walk(args: &mut SystemArgs) -> Result<(), SystemError> {
    let chassis = entity_named(args.world, "placed/chassis").unwrap();
    let physics = args.resources.required_mut::<PhysicsState>();
    physics.move_character(chassis, Vec3::X * 0.2)?;
    Ok(())
}

fn systems() -> SystemRegistry {
    let mut systems = engine_cli::registry::systems();
    systems.register("fly", fly);
    systems.register("walk", walk);
    systems
}

fn game() -> Game {
    Game::new("drones", engine_cli::registry::components, systems)
}

/// The scene with `edit` made to its text, in a file of its own.
fn scene(name: &str, edit: impl Fn(String) -> String) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("weft-hierarchy-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.toml"));
    std::fs::write(&path, edit(std::fs::read_to_string(SCENE).unwrap())).unwrap();
    path
}

fn with_system(text: String, system: &str) -> String {
    text.replace(
        "[[system]]\n",
        &format!("[[system]]\nname = \"{system}\"\n[[system]]\n"),
    )
}

fn sim(path: &Path) -> Sim {
    game()
        .build_sim(
            engine_cli::SimSource::Scene(path.into()),
            1,
            Path::new("assets"),
        )
        .unwrap()
}

fn at(sim: &Sim, name: &str) -> Transform {
    let e = entity_named(&sim.world, name).unwrap_or_else(|| panic!("no '{name}'"));
    *sim.world.get::<&Transform>(e).unwrap()
}

#[test]
fn a_prefabs_parts_stand_where_they_were_written_and_follow() {
    let mut sim = sim(&scene("fly", |t| with_system(t, "fly")));
    // Before the first tick.
    let duct = at(&sim, "placed/left/duct");
    assert!(duct.position.abs_diff_eq(Vec3::new(-0.4, 1.55, 0.0), 1e-5));
    assert!(duct.scale.abs_diff_eq(Vec3::new(0.3, 0.06, 0.3), 1e-6));
    assert!((duct.rotation.z - 0.0998334).abs() < 1e-5);
    assert_eq!(at(&sim, "tag").position, Vec3::new(0.0, 2.0, 0.0));
    let parent = |sim: &Sim, name: &str| {
        let e = entity_named(&sim.world, name).unwrap();
        let link = sim.world.get::<&ChildOf>(e).ok();
        link.map(|c| c.parent.clone())
    };
    assert_eq!(parent(&sim, "placed/chassis"), None);
    for (child, on) in [
        ("placed/left/duct", "placed/chassis"),
        ("placed/left/blades", "placed/left/duct"),
        ("placed/right/blades", "placed/right/duct"),
        ("placed/eye", "placed/chassis"),
    ] {
        assert_eq!(parent(&sim, child).as_deref(), Some(on), "{child}");
    }

    sim.run(21).unwrap();
    let turn = Quat::from_rotation_y(1.0);
    let on = |offset: Vec3| Vec3::new(2.0, 1.5, 0.0) + turn * offset;
    let eye = at(&sim, "placed/eye");
    assert!(eye.position.abs_diff_eq(on(Vec3::Z * 0.3), 1e-4));
    let duct = at(&sim, "placed/left/duct");
    assert!(duct
        .position
        .abs_diff_eq(on(Vec3::new(-0.4, 0.05, 0.0)), 1e-4));
    // The blades have turned on the tilted duct.
    let blades = at(&sim, "placed/left/blades");
    let spun = duct.rotation * Quat::from_rotation_y(20.0);
    assert!(blades.rotation.dot(spun).abs() > 1.0 - 1e-5);
    let up = duct.position + duct.rotation * Vec3::Y * 0.05;
    assert!(blades.position.abs_diff_eq(up, 1e-4));

    // Its weak point is hit where it's drawn.
    let physics = sim.resources.required::<PhysicsState>();
    let from = on(Vec3::new(0.0, -5.0, 0.0));
    let shot = physics.cast_ray_filtered(from, Vec3::Y, 50.0, &QueryFilter::new().mask(4));
    let core = entity_named(&sim.world, "placed/core");
    let hit = shot.unwrap().expect("it's over there");
    assert_eq!(Some(hit.entity), core);
    assert!((hit.distance - (5.0 - 0.15 - 0.08)).abs() < 1e-3);
}

/// A body moved by `move_character` is only there after the step: its
/// children's bodies arrive in the same one.
#[test]
fn a_hitbox_isnt_a_tick_behind_a_walking_parent() {
    let mut sim = sim(&scene("walk", |t| with_system(t, "walk")));
    for _ in 0..5 {
        sim.step().unwrap();
        let chassis = at(&sim, "placed/chassis").position;
        let physics = sim.resources.required::<PhysicsState>();
        let down = chassis - Vec3::Y * 3.0;
        let filter = QueryFilter::new().mask(4);
        let hit = physics.cast_ray_filtered(down, Vec3::Y, 9.0, &filter);
        // Straight up into its lowest point.
        let hit = hit.unwrap().expect("the core is under the chassis");
        assert!((hit.distance - (3.0 - 0.15 - 0.08)).abs() < 1e-4);
    }
    assert!((at(&sim, "placed/chassis").position.x - 1.0).abs() < 1e-4);
}

#[test]
fn a_spawned_one_loses_a_part_and_then_goes_whole() {
    let mut sim = sim(Path::new(SCENE));
    sim.step().unwrap();
    let to = Transform::from_position(Vec3::new(5.0, 3.0, 0.0));
    let drone = spawn_prefab(&mut sim.world, &sim.resources, "drone", to, Some("d")).unwrap();
    // In place from the moment it's spawned.
    assert_eq!(at(&sim, "d/right/duct").position, Vec3::new(5.4, 3.05, 0.0));
    let chassis = drone.part("chassis").unwrap();
    sim.world.get::<&mut Transform>(chassis).unwrap().position.x = 6.0;
    sim.step().unwrap();
    assert!((at(&sim, "d/right/blades").position.x - 6.4).abs() < 1e-4);

    // Its core shot off, in the tick after it was last placed: it falls
    // from there.
    let core = drone.part("core").unwrap();
    sim.world.remove_one::<ChildOf>(core).unwrap();
    sim.world.get::<&mut RigidBody>(core).unwrap().body_type = BodyType::Dynamic;
    let thrown = InitialVelocity::linear(Vec3::X * 2.0);
    sim.world.insert_one(core, thrown).unwrap();
    sim.run(30).unwrap();
    let fell = at(&sim, "d/core").position;
    assert!((fell.x - 7.0).abs() < 0.02 && fell.y < 2.0, "{fell}");

    // The rest goes with the chassis; the core and the other drone stay.
    sim.world.despawn(chassis).unwrap();
    sim.step().unwrap();
    for (path, entity) in drone.parts() {
        assert_eq!(sim.world.contains(entity), path == "core", "{path}");
    }
    at(&sim, "placed/left/blades");
}

#[test]
fn a_script_moves_a_parent_and_its_children_in_one_tick() {
    let scene = scene("script", |t| {
        let script = std::env::temp_dir().join(format!("weft-lift-{}.lua", std::process::id()));
        std::fs::write(
            &script,
            "function on_tick(c)\n  local p = c.Transform.position\n  \
             return { Transform = { position = { p[1], p[2] + 1, p[3] } } }\nend\n",
        )
        .unwrap();
        t.replace(
            "components.Transform = { scale = [0.5, 0.12, 0.5] }\n",
            &format!(
                "components.Transform = {{ scale = [0.5, 0.12, 0.5] }}\n\
                 components.Script = {{ path = {script:?}, function = \"on_tick\" }}\n"
            ),
        )
    });
    let request = RunRequest {
        scene: Some(scene.clone()),
        ticks: Some(3),
        ..Default::default()
    };
    let run = game().run_op(request).unwrap().into_json();
    let entities = run["world"]["entities"].as_array().unwrap();
    let up = |name: &str| {
        let mut all = entities.iter().map(|e| &e["components"]);
        let found = all.find(|c| c["SceneName"] == name).unwrap();
        found["Transform"]["position"][1].as_f64().unwrap()
    };
    assert_eq!(up("placed/chassis"), 4.5);
    assert!((up("tag") - 5.0).abs() < 1e-5);

    let test = game().test_op(TestRequest {
        scene: Some(scene),
        ticks: Some(20),
        ..Default::default()
    });
    assert_eq!(test.unwrap().into_json()["status"], "pass");
}

#[test]
fn a_child_is_drawn_where_the_same_thing_alone_would_be() {
    let dir = std::env::temp_dir();
    let draw = |name: &str, edit: &dyn Fn(String) -> String| {
        let to = dir.join(format!("weft-drone-{name}-{}.png", std::process::id()));
        let request = RenderRequest {
            scene: Some(scene(name, |t| edit(with_system(t, "fly")))),
            to: to.clone(),
            ticks: Some(6),
            ..Default::default()
        };
        game().render_op(request).unwrap();
        let image = image::open(&to).unwrap().to_rgba8();
        std::fs::remove_file(&to).unwrap();
        image
    };
    let child = draw("child", &|t| t);
    let link = "components.ChildOf = { parent = \"placed/chassis\", offset = { position = [0.0, \
                0.5, 0.0], scale = [0.1, 0.1, 0.1] }, inherit_scale = false }\n";
    let alone = draw("alone", &|t| {
        let free = t.replace(link, "");
        let half = 0.05f32 * 5.0 * 0.5;
        let there = format!(
            "components.Transform = {{ position = [0.5, 2.0, 0.0], rotation = [0.0, {}, 0.0, {}], \
             scale = [0.1, 0.1, 0.1] }}\n",
            half.sin(),
            half.cos()
        );
        let (before, tag) = free.split_once("name = \"tag\"\n").unwrap();
        let tag = tag.replacen("components.Transform = {}\n", &there, 1);
        format!("{before}name = \"tag\"\n{tag}")
    });
    let green = |p: &&image::Rgba<u8>| p[1] > p[0].saturating_add(60);
    assert!(child.pixels().filter(green).count() > 20);
    let apart = child.pixels().zip(alone.pixels());
    let most = apart
        .flat_map(|(a, b)| {
            a.0.iter()
                .zip(b.0)
                .map(|(a, b)| a.abs_diff(b))
                .collect::<Vec<_>>()
        })
        .max();
    assert!(most <= Some(1), "{most:?}");
}

#[test]
fn what_cant_be_a_child_fails_naming_it() {
    let fails = |name: &str, from: &str, to: &str| {
        let scene = scene(name, |t| {
            assert!(t.contains(from), "{from}");
            t.replace(from, to)
        });
        let request = RunRequest {
            scene: Some(scene),
            ticks: Some(2),
            ..Default::default()
        };
        let error = game().run_op(request).expect_err("it can't run");
        let error = serde_json::to_value(&error).unwrap();
        (
            error["code"].as_str().unwrap().to_string(),
            error["context"]["entity"].as_str().unwrap().to_string(),
            error["message"].as_str().unwrap().to_string(),
        )
    };
    let (code, entity, message) = fails("part", "parent = \"duct\"", "parent = \"dukt\"");
    assert_eq!(code, "SCENE_PREFAB_INSTANCE_ERROR");
    assert_eq!(entity, "placed");
    assert!(message.contains("duct, blades"), "{message}");

    let (code, entity, _) = fails("whole", "parent = \"placed/chassis\"", "parent = \"gone\"");
    assert_eq!((&*code, &*entity), ("HIERARCHY_UNKNOWN_PARENT", "tag"));

    // Tilted on a chassis that's flat.
    let (code, _, message) = fails(
        "shear",
        "ChildOf = { parent = \"chassis\", inherit_scale = false }",
        "ChildOf = { parent = \"chassis\" }",
    );
    assert_eq!(code, "HIERARCHY_INVALID_OFFSET", "{message}");

    let (code, entity, _) = fails(
        "falling",
        "components.Transform = { position = [0.0, -0.15, 0.0] }\ncomponents.RigidBody = { body_type = \"kinematic_position_based\" }",
        "components.Transform = { position = [0.0, -0.15, 0.0] }\ncomponents.RigidBody = { body_type = \"dynamic\" }",
    );
    assert_eq!(
        (&*code, &*entity),
        ("PHYSICS_BODY_NOT_KINEMATIC", "placed/core")
    );

    let (code, _, message) = fails(
        "two",
        "name = \"tag\"\n",
        "name = \"tag\"\ncomponents.AttachedTo = { animator = \"a\", joint = \"b\" }\n",
    );
    assert_eq!(code, "SCENE_COMPONENT_CONFLICT", "{message}");
}
