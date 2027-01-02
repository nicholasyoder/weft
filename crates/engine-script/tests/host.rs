use engine_core::inspect::ComponentDumper;
use engine_core::rng::EngineRng;
use engine_scene::ComponentRegistry;
use engine_script::{DispatchCtx, Script, ScriptError, ScriptHost};
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, PartialEq)]
struct Counter {
    value: i64,
}

fn load_counter(
    v: serde_json::Value,
    b: &mut hecs::EntityBuilder,
) -> Result<(), serde_json::Error> {
    b.add(serde_json::from_value::<Counter>(v)?);
    Ok(())
}

fn dump_counter(e: &hecs::EntityRef) -> Option<(&'static str, serde_json::Value)> {
    e.get::<&Counter>()
        .map(|c| ("Counter", serde_json::to_value(&*c).unwrap()))
}

fn registry() -> ComponentRegistry {
    let mut registry = ComponentRegistry::new();
    registry.register("Counter", load_counter, dump_counter);
    registry
}

const DUMPERS: &[ComponentDumper] = &[dump_counter];
const COUNTER_SCRIPT: &str = "tests/fixtures/counter.lua";

#[test]
fn dispatch_calls_the_named_function_and_writes_back_its_result() {
    let mut world = hecs::World::new();
    let entity = world.spawn((
        Counter { value: 41 },
        Script {
            path: COUNTER_SCRIPT.to_string(),
            function: "on_tick".to_string(),
        },
    ));

    let mut host = ScriptHost::new().unwrap();
    host.load_file(COUNTER_SCRIPT.as_ref()).unwrap();

    let registry = registry();
    let mut rng = engine_core::rng::seeded(1);
    let input = engine_core::Input::default();
    let mut resources = engine_core::Resources::new();
    let errors = host.dispatch(DispatchCtx {
        world: &mut world,
        components: &registry,
        dumpers: DUMPERS,
        rng: &mut rng,
        input: &input,
        resources: &mut resources,
        tick: 0,
        dt: 1.0 / 60.0,
    });
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");

    assert_eq!(world.get::<&Counter>(entity).unwrap().value, 42);
}

#[test]
fn load_failed_error_names_the_file_and_line() {
    let dir = std::env::temp_dir().join(format!("engine-script-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("broken.lua");
    std::fs::write(&path, "function on_tick(x\n  return x\nend\n").unwrap();

    let mut host = ScriptHost::new().unwrap();
    let err = host.load_file(&path).unwrap_err();
    assert_eq!(err.code(), "SCRIPT_LOAD_ERROR");
    let message = err.to_string();
    assert!(
        message.contains("broken.lua"),
        "error should name the file: {message}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn math_random_is_disabled_not_ambiently_available() {
    let dir = std::env::temp_dir().join(format!("engine-script-test-rng-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("uses_random.lua");
    std::fs::write(
        &path,
        "function on_tick(components, tick, dt)\n  return { Counter = { value = math.random(1, 10) } }\nend\n",
    )
    .unwrap();

    let mut world = hecs::World::new();
    world.spawn((
        Counter { value: 0 },
        Script {
            path: path.display().to_string(),
            function: "on_tick".to_string(),
        },
    ));

    let mut host = ScriptHost::new().unwrap();
    host.load_file(&path).unwrap();

    let registry = registry();
    let mut rng = engine_core::rng::seeded(1);
    let input = engine_core::Input::default();
    let mut resources = engine_core::Resources::new();
    let errors = host.dispatch(DispatchCtx {
        world: &mut world,
        components: &registry,
        dumpers: DUMPERS,
        rng: &mut rng,
        input: &input,
        resources: &mut resources,
        tick: 0,
        dt: 1.0 / 60.0,
    });
    assert_eq!(errors.len(), 1);
    assert!(matches!(errors[0].1, ScriptError::RuntimeFailed { .. }));

    std::fs::remove_dir_all(&dir).ok();
}

fn write_script(dir: &std::path::Path, name: &str, src: &str) -> std::path::PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, src).unwrap();
    path
}

fn dispatch_once(
    world: &mut hecs::World,
    registry: &ComponentRegistry,
    rng: &mut EngineRng,
    host: &mut ScriptHost,
    tick: u64,
) -> Vec<(hecs::Entity, ScriptError)> {
    dispatch_once_with_input(
        world,
        registry,
        rng,
        host,
        tick,
        &engine_core::Input::default(),
    )
}

fn dispatch_once_with_input(
    world: &mut hecs::World,
    registry: &ComponentRegistry,
    rng: &mut EngineRng,
    host: &mut ScriptHost,
    tick: u64,
    input: &engine_core::Input,
) -> Vec<(hecs::Entity, ScriptError)> {
    let mut resources = engine_core::Resources::new();
    host.dispatch(DispatchCtx {
        world,
        components: registry,
        dumpers: DUMPERS,
        rng,
        input,
        resources: &mut resources,
        tick,
        dt: 1.0 / 60.0,
    })
}

#[test]
fn engine_random_is_deterministic_for_the_same_seed_and_varies_for_different_seeds() {
    let dir = std::env::temp_dir().join(format!("engine-script-test-erand-{}", std::process::id()));
    let path = write_script(
        &dir,
        "uses_engine_random.lua",
        "function on_tick(components, tick, dt)\n  return { Counter = { value = engine.random_int(1, 1000000) } }\nend\n",
    );
    let registry = registry();

    let run = |seed: u64| -> i64 {
        let mut world = hecs::World::new();
        world.spawn((
            Counter { value: 0 },
            Script {
                path: path.display().to_string(),
                function: "on_tick".to_string(),
            },
        ));
        let mut host = ScriptHost::new().unwrap();
        host.load_file(&path).unwrap();
        let mut rng = engine_core::rng::seeded(seed);
        let errors = dispatch_once(&mut world, &registry, &mut rng, &mut host, 0);
        assert!(errors.is_empty(), "unexpected errors: {errors:?}");
        let value = world.query::<&Counter>().iter().next().unwrap().1.value;
        value
    };

    let a1 = run(7);
    let a2 = run(7);
    let b = run(8);
    assert_eq!(a1, a2, "same seed should draw the same value");
    assert_ne!(
        a1, b,
        "different seeds should (almost always) draw different values"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn engine_despawn_with_no_args_despawns_self_and_skips_write_back() {
    let dir =
        std::env::temp_dir().join(format!("engine-script-test-despawn-{}", std::process::id()));
    let path = write_script(
        &dir,
        "self_despawn.lua",
        "function on_tick(components, tick, dt)\n  engine.despawn()\n  return { Counter = { value = 999 } }\nend\n",
    );

    let mut world = hecs::World::new();
    let entity = world.spawn((
        Counter { value: 1 },
        Script {
            path: path.display().to_string(),
            function: "on_tick".to_string(),
        },
    ));

    let registry = registry();
    let mut host = ScriptHost::new().unwrap();
    host.load_file(&path).unwrap();
    let mut rng = engine_core::rng::seeded(1);
    let errors = dispatch_once(&mut world, &registry, &mut rng, &mut host, 0);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    assert!(
        !world.contains(entity),
        "self-despawned entity should be gone"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn engine_despawn_by_id_removes_another_entity_found_via_query() {
    let dir = std::env::temp_dir().join(format!(
        "engine-script-test-despawnid-{}",
        std::process::id()
    ));
    let path = write_script(
        &dir,
        "despawn_target.lua",
        r#"
function on_tick(components, tick, dt, self_id)
  local targets = engine.query({"Counter"})
  for _, t in ipairs(targets) do
    if t.id ~= self_id and t.Counter.value == 5 then
      engine.despawn(t.id)
    end
  end
  return nil
end
"#,
    );

    let mut world = hecs::World::new();
    let controller = world.spawn((
        Counter { value: 0 },
        Script {
            path: path.display().to_string(),
            function: "on_tick".to_string(),
        },
    ));
    let target = world.spawn((Counter { value: 5 },));
    let bystander = world.spawn((Counter { value: 6 },));

    let registry = registry();
    let mut host = ScriptHost::new().unwrap();
    host.load_file(&path).unwrap();
    let mut rng = engine_core::rng::seeded(1);
    let errors = dispatch_once(&mut world, &registry, &mut rng, &mut host, 0);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");

    assert!(world.contains(controller));
    assert!(
        !world.contains(target),
        "value-5 entity should be despawned"
    );
    assert!(
        world.contains(bystander),
        "value-6 entity should be untouched"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn engine_query_filters_by_required_component_names() {
    let dir = std::env::temp_dir().join(format!("engine-script-test-query-{}", std::process::id()));
    let path = write_script(
        &dir,
        "counts_matches.lua",
        r#"
function on_tick(components, tick, dt)
  local matches = engine.query({"Counter"})
  return { Counter = { value = #matches } }
end
"#,
    );

    let mut world = hecs::World::new();
    world.spawn((
        Counter { value: 0 },
        Script {
            path: path.display().to_string(),
            function: "on_tick".to_string(),
        },
    ));
    world.spawn((Counter { value: 1 },));
    world.spawn((Counter { value: 2 },));
    world.spawn(()); // no Counter — must not match

    let registry = registry();
    let mut host = ScriptHost::new().unwrap();
    host.load_file(&path).unwrap();
    let mut rng = engine_core::rng::seeded(1);
    let errors = dispatch_once(&mut world, &registry, &mut rng, &mut host, 0);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");

    // 3 entities carry Counter: the scripted one (still 0 at dispatch time),
    // plus the two plain ones.
    let mut binding = world.query::<(&Counter, &Script)>();
    let (_, (counter, _)) = binding.iter().next().unwrap();
    assert_eq!(counter.value, 3);

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn two_scripts_with_the_same_function_name_do_not_collide() {
    // Regression test for the bug ADR-0012 surfaced but didn't fix: before
    // per-script environments (ADR-0012's follow-up), two loaded scripts
    // both defining `on_tick` collided in the shared Lua globals table —
    // the second-loaded script's function silently overwrote the first's,
    // so the first entity ran the *wrong* script's logic.
    let dir =
        std::env::temp_dir().join(format!("engine-script-test-collide-{}", std::process::id()));
    let path_a = write_script(
        &dir,
        "a.lua",
        "function on_tick(components, tick, dt)\n  return { Counter = { value = 111 } }\nend\n",
    );
    let path_b = write_script(
        &dir,
        "b.lua",
        "function on_tick(components, tick, dt)\n  return { Counter = { value = 222 } }\nend\n",
    );

    let mut world = hecs::World::new();
    let entity_a = world.spawn((
        Counter { value: 0 },
        Script {
            path: path_a.display().to_string(),
            function: "on_tick".to_string(),
        },
    ));
    let entity_b = world.spawn((
        Counter { value: 0 },
        Script {
            path: path_b.display().to_string(),
            function: "on_tick".to_string(),
        },
    ));

    let registry = registry();
    let mut host = ScriptHost::new().unwrap();
    // Load b.lua *after* a.lua: under the old shared-globals design this
    // ordering is exactly what made b's `on_tick` overwrite a's.
    host.load_file(&path_a).unwrap();
    host.load_file(&path_b).unwrap();
    let mut rng = engine_core::rng::seeded(1);
    let errors = dispatch_once(&mut world, &registry, &mut rng, &mut host, 0);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");

    assert_eq!(
        world.get::<&Counter>(entity_a).unwrap().value,
        111,
        "entity_a should run a.lua's on_tick, not b.lua's"
    );
    assert_eq!(
        world.get::<&Counter>(entity_b).unwrap().value,
        222,
        "entity_b should run b.lua's on_tick, not a.lua's"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn engine_key_held_observes_the_live_input_a_script_is_dispatched_with() {
    // ADR-0013: `engine.key_held` reads whatever `Input` `DispatchCtx` was
    // built with — `live::play` threads its real, live `Input` through;
    // this proves the Lua binding itself observes it correctly without
    // needing a real window.
    let dir =
        std::env::temp_dir().join(format!("engine-script-test-keyheld-{}", std::process::id()));
    let path = write_script(
        &dir,
        "reads_input.lua",
        "function on_tick(components, tick, dt)\n  return { Counter = { value = engine.key_held(\"W\") and 1 or 0 } }\nend\n",
    );

    let mut world = hecs::World::new();
    let entity = world.spawn((
        Counter { value: 0 },
        Script {
            path: path.display().to_string(),
            function: "on_tick".to_string(),
        },
    ));

    let registry = registry();
    let mut host = ScriptHost::new().unwrap();
    host.load_file(&path).unwrap();
    let mut rng = engine_core::rng::seeded(1);

    let released = engine_core::Input::default();
    let errors = dispatch_once_with_input(&mut world, &registry, &mut rng, &mut host, 0, &released);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    assert_eq!(world.get::<&Counter>(entity).unwrap().value, 0);

    let mut held = engine_core::Input::default();
    held.set_held(engine_core::KeyCode::W, true);
    let errors = dispatch_once_with_input(&mut world, &registry, &mut rng, &mut host, 1, &held);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    assert_eq!(world.get::<&Counter>(entity).unwrap().value, 1);

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn engine_play_sound_queues_a_sound_event_for_audio_step_to_drain() {
    // ADR-0016: `engine.play_sound` doesn't play anything itself — it just
    // queues a `SoundEvent` into `Resources`' `SoundEventQueue`, which
    // `engine-audio`'s `audio_step` (a system, running before the *next*
    // tick's dispatch) drains. This proves the Lua binding side of that
    // contract without needing `engine-audio` at all.
    let dir = std::env::temp_dir().join(format!(
        "engine-script-test-playsound-{}",
        std::process::id()
    ));
    let path = write_script(
        &dir,
        "plays_sound.lua",
        "function on_tick(components, tick, dt)\n  engine.play_sound(\"abc123\", 0.5)\n  return nil\nend\n",
    );

    let mut world = hecs::World::new();
    let entity = world.spawn((
        Counter { value: 0 },
        Script {
            path: path.display().to_string(),
            function: "on_tick".to_string(),
        },
    ));

    let registry = registry();
    let mut host = ScriptHost::new().unwrap();
    host.load_file(&path).unwrap();
    let mut rng = engine_core::rng::seeded(1);
    let mut resources = engine_core::Resources::new();
    let errors = host.dispatch(DispatchCtx {
        world: &mut world,
        components: &registry,
        dumpers: DUMPERS,
        rng: &mut rng,
        input: &engine_core::Input::default(),
        resources: &mut resources,
        tick: 0,
        dt: 1.0 / 60.0,
    });
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");

    let queued = &resources.get::<engine_core::SoundEventQueue>().unwrap().0;
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].entity, entity);
    assert_eq!(queued[0].clip, "abc123");
    assert_eq!(queued[0].volume, 0.5);

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn engine_overlapping_with_no_args_reports_sensor_overlaps_for_the_calling_entity() {
    // `colliders`/`entity_by_collider` (what `PhysicsState::overlapping`
    // reads) are only `pub(crate)` inside `engine-physics` — an external
    // crate's test can't hand-build a `PhysicsState`, so this goes through
    // a real `Sim` + `engine_physics::physics_step`, same as
    // `engine-physics`'s own `queries.rs` tests.
    let dir =
        std::env::temp_dir().join(format!("engine-script-test-overlap-{}", std::process::id()));
    let path = write_script(
        &dir,
        "reports_overlap.lua",
        "function on_tick(components, tick, dt)\n  local hits = engine.overlapping()\n  return { Counter = { value = #hits } }\nend\n",
    );

    let mut sim = engine_core::sim::Sim::new(0, 1.0 / 60.0);
    sim.scheduler_mut()
        .add_system("physics", engine_physics::physics_step);

    // The scripted entity IS the sensor — Script + Counter (for write-back)
    // + a sensor Collider/Fixed RigidBody/Transform all on one entity, so
    // engine.overlapping()'s no-arg self-default targets it directly.
    let sensor = sim.world.spawn((
        Counter { value: 0 },
        Script {
            path: path.display().to_string(),
            function: "on_tick".to_string(),
        },
        engine_physics::RigidBody {
            body_type: engine_physics::BodyType::Fixed,
            linear_damping: 0.0,
            angular_damping: 0.0,
        },
        engine_physics::Collider {
            shape: engine_physics::ColliderShape::Sphere { radius: 2.0 },
            restitution: 0.0,
            friction: 0.5,
            sensor: true,
            membership: 1,
            filter: u32::MAX,
            offset: glam::Vec3::ZERO,
            surface: None,
        },
        engine_core::Transform::from_position(glam::Vec3::ZERO),
    ));

    // A solid body overlapping the sensor.
    sim.world.spawn((
        engine_physics::RigidBody {
            body_type: engine_physics::BodyType::Fixed,
            linear_damping: 0.0,
            angular_damping: 0.0,
        },
        engine_physics::Collider {
            shape: engine_physics::ColliderShape::Sphere { radius: 0.3 },
            restitution: 0.0,
            friction: 0.5,
            sensor: false,
            membership: 1,
            filter: u32::MAX,
            offset: glam::Vec3::ZERO,
            surface: None,
        },
        engine_core::Transform::from_position(glam::Vec3::new(1.0, 0.0, 0.0)),
    ));

    // physics_step must register + step BEFORE the script dispatch that
    // reads PhysicsState — same first-tick-registration ordering
    // apply_force's own engine-physics tests rely on.
    sim.step().unwrap();

    let registry = registry();
    let mut host = ScriptHost::new().unwrap();
    host.load_file(&path).unwrap();
    let errors = host.dispatch(DispatchCtx {
        world: &mut sim.world,
        components: &registry,
        dumpers: DUMPERS,
        rng: &mut sim.rng,
        input: &engine_core::Input::default(),
        resources: &mut sim.resources,
        tick: sim.tick,
        dt: sim.dt,
    });
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");

    assert_eq!(
        sim.world.get::<&Counter>(sensor).unwrap().value,
        1,
        "expected exactly the one overlapping solid body to be reported"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn engine_raycast_reports_a_hit_and_always_excludes_the_caller() {
    // Same rationale as `engine_overlapping_with_no_args_...`: `bodies`/
    // `entity_by_collider` are only `pub(crate)` inside `engine-physics`, so
    // this goes through a real `Sim` + `engine_physics::physics_step`.
    let dir =
        std::env::temp_dir().join(format!("engine-script-test-raycast-{}", std::process::id()));
    let path = write_script(
        &dir,
        "reports_raycast.lua",
        // origin/direction cross the boundary as glam::Vec3's own wire
        // format — a 3-element sequence `[x, y, z]`, not a `{x=,y=,z=}`
        // map (glam's serde impl serializes/deserializes Vec3 as a tuple
        // of 3, same as Transform.position already appears to any script
        // reading it via engine.query).
        "function on_tick(components, tick, dt)\n  local hit = engine.raycast({0, 5, 0}, {0, -1, 0}, 100)\n  if hit == nil then\n    return { Counter = { value = -1 } }\n  end\n  return { Counter = { value = math.floor(hit.distance + 0.5) } }\nend\n",
    );

    let mut sim = engine_core::sim::Sim::new(0, 1.0 / 60.0);
    sim.scheduler_mut()
        .add_system("physics", engine_physics::physics_step);

    // The scripted entity sits well off the ray's path, so `engine.raycast`
    // always excluding the caller doesn't itself explain a hit/miss here —
    // the box below is the only thing the ray can possibly find.
    let scripted = sim.world.spawn((
        Counter { value: 0 },
        Script {
            path: path.display().to_string(),
            function: "on_tick".to_string(),
        },
        engine_core::Transform::from_position(glam::Vec3::new(50.0, 50.0, 50.0)),
    ));

    sim.world.spawn((
        engine_physics::RigidBody {
            body_type: engine_physics::BodyType::Fixed,
            linear_damping: 0.0,
            angular_damping: 0.0,
        },
        engine_physics::Collider {
            shape: engine_physics::ColliderShape::Box {
                half_extents: glam::Vec3::ONE,
            },
            restitution: 0.0,
            friction: 0.5,
            sensor: false,
            membership: 1,
            filter: u32::MAX,
            offset: glam::Vec3::ZERO,
            surface: None,
        },
        engine_core::Transform::from_position(glam::Vec3::ZERO),
    ));

    sim.step().unwrap(); // registers both bodies before the script's raycast

    let registry = registry();
    let mut host = ScriptHost::new().unwrap();
    host.load_file(&path).unwrap();
    let errors = host.dispatch(DispatchCtx {
        world: &mut sim.world,
        components: &registry,
        dumpers: DUMPERS,
        rng: &mut sim.rng,
        input: &engine_core::Input::default(),
        resources: &mut sim.resources,
        tick: sim.tick,
        dt: sim.dt,
    });
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");

    assert_eq!(
        sim.world.get::<&Counter>(scripted).unwrap().value,
        4,
        "expected the raycast to hit the box at distance 4 (origin y=5 to box top y=1)"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// ADR-0090: `engine.shape_cast` sweeps a sphere or an upright capsule,
/// skipping the caller's own body and every sensor; a bad shape fails the
/// call with `PHYSICS_INVALID_QUERY` in its message.
#[test]
fn engine_shape_cast_sweeps_a_sphere_and_a_capsule_past_the_caller() {
    let dir = std::env::temp_dir().join(format!(
        "engine-script-test-shapecast-{}",
        std::process::id()
    ));
    // The caller is a body standing right on the sweep's line: it is
    // skipped. The sphere (0.5) touches the box's top (y = 1) after 3.5
    // m; the capsule (0.5 + 0.3 below its centre) after 3.2 m.
    let path = write_script(
        &dir,
        "sweeps.lua",
        "function on_tick(components, tick, dt)\n  local ball = engine.shape_cast({kind = \"sphere\", radius = 0.5}, {0, 5, 0}, {0, -1, 0}, 100)\n  local pill = engine.shape_cast({kind = \"capsule\", half_height = 0.5, radius = 0.3}, {0, 5, 0}, {0, -2, 0}, 100)\n  local miss = engine.shape_cast({kind = \"sphere\", radius = 0.5}, {0, 5, 0}, {0, 1, 0}, 100)\n  local v = math.floor(ball.distance * 10 + 0.5) * 1000 + math.floor(pill.distance * 10 + 0.5)\n  if miss ~= nil then v = -1 end\n  return { Counter = { value = v } }\nend\n",
    );
    let bad = write_script(
        &dir,
        "bad_shape.lua",
        "function on_tick(components, tick, dt)\n  engine.shape_cast({kind = \"sphere\", radius = 0}, {0, 5, 0}, {0, -1, 0}, 100)\n  return {}\nend\n",
    );
    let unknown = write_script(
        &dir,
        "unknown_shape.lua",
        "function on_tick(components, tick, dt)\n  engine.shape_cast({kind = \"box\"}, {0, 5, 0}, {0, -1, 0}, 100)\n  return {}\nend\n",
    );

    let mut sim = engine_core::sim::Sim::new(0, 1.0 / 60.0);
    sim.scheduler_mut()
        .add_system("physics", engine_physics::physics_step);
    let body = |shape| {
        (
            engine_physics::RigidBody {
                body_type: engine_physics::BodyType::Fixed,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            engine_physics::Collider::new(shape),
        )
    };
    let scripted = sim.world.spawn((
        Counter { value: 0 },
        Script {
            path: path.display().to_string(),
            function: "on_tick".to_string(),
        },
        engine_core::Transform::from_position(glam::Vec3::new(0.0, 3.0, 0.0)),
    ));
    sim.world
        .insert(
            scripted,
            body(engine_physics::ColliderShape::Sphere { radius: 0.3 }),
        )
        .unwrap();
    let ground = sim
        .world
        .spawn((engine_core::Transform::from_position(glam::Vec3::ZERO),));
    sim.world
        .insert(
            ground,
            body(engine_physics::ColliderShape::Box {
                half_extents: glam::Vec3::ONE,
            }),
        )
        .unwrap();
    // A sensor across the line: a sweep goes through it.
    let mut sensor =
        engine_physics::Collider::new(engine_physics::ColliderShape::Sphere { radius: 0.4 });
    sensor.sensor = true;
    sim.world.spawn((
        engine_core::Transform::from_position(glam::Vec3::new(0.0, 2.0, 0.0)),
        engine_physics::RigidBody {
            body_type: engine_physics::BodyType::Fixed,
            linear_damping: 0.0,
            angular_damping: 0.0,
        },
        sensor,
    ));
    for script in [&bad, &unknown] {
        sim.world.spawn((
            Counter { value: 0 },
            Script {
                path: script.display().to_string(),
                function: "on_tick".to_string(),
            },
        ));
    }
    sim.step().unwrap();

    let registry = registry();
    let mut host = ScriptHost::new().unwrap();
    for script in [&path, &bad, &unknown] {
        host.load_file(script).unwrap();
    }
    let errors = host.dispatch(DispatchCtx {
        world: &mut sim.world,
        components: &registry,
        dumpers: DUMPERS,
        rng: &mut sim.rng,
        input: &engine_core::Input::default(),
        resources: &mut sim.resources,
        tick: sim.tick,
        dt: sim.dt,
    });
    let messages: Vec<String> = errors.iter().map(|(_, e)| e.to_string()).collect();
    assert_eq!(
        sim.world.get::<&Counter>(scripted).unwrap().value,
        35032,
        "{messages:?}"
    );
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert!(
        messages[0].contains("[PHYSICS_INVALID_QUERY]"),
        "{messages:?}"
    );
    assert!(
        messages[1].contains("engine.shape_cast: the shape must be"),
        "{messages:?}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn engine_mouse_held_observes_the_buttons_a_script_is_dispatched_with() {
    // ADR-0063: `engine.mouse_held` reads the same `Input` as
    // `engine.key_held`, one button at a time.
    let dir = std::env::temp_dir().join(format!(
        "engine-script-test-mouseheld-{}",
        std::process::id()
    ));
    let path = write_script(
        &dir,
        "reads_buttons.lua",
        "function on_tick(components, tick, dt)\n  local v = 0\n  if engine.mouse_held(\"Left\") then v = v + 1 end\n  if engine.mouse_held(\"Right\") then v = v + 2 end\n  if engine.mouse_held(\"Middle\") then v = v + 4 end\n  return { Counter = { value = v } }\nend\n",
    );

    let mut world = hecs::World::new();
    let entity = world.spawn((
        Counter { value: 0 },
        Script {
            path: path.display().to_string(),
            function: "on_tick".to_string(),
        },
    ));

    let registry = registry();
    let mut host = ScriptHost::new().unwrap();
    host.load_file(&path).unwrap();
    let mut rng = engine_core::rng::seeded(1);

    let released = engine_core::Input::default();
    let errors = dispatch_once_with_input(&mut world, &registry, &mut rng, &mut host, 0, &released);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    assert_eq!(world.get::<&Counter>(entity).unwrap().value, 0);

    let mut clicked = engine_core::Input::default();
    clicked.set_button_held(engine_core::MouseButton::Left, true);
    clicked.set_button_held(engine_core::MouseButton::Middle, true);
    // A held key isn't a held button.
    clicked.set_held(engine_core::KeyCode::E, true);
    let errors = dispatch_once_with_input(&mut world, &registry, &mut rng, &mut host, 1, &clicked);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    assert_eq!(world.get::<&Counter>(entity).unwrap().value, 5);

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn engine_mouse_delta_and_scroll_read_the_ticks_deltas() {
    // ADR-0089: the tick's mouse motion and scroll, from the same `Input`
    // as `engine.key_held`; zero with no input.
    let dir = std::env::temp_dir().join(format!(
        "engine-script-test-mousedelta-{}",
        std::process::id()
    ));
    let path = write_script(
        &dir,
        "reads_deltas.lua",
        "function on_tick(components, tick, dt)\n  local dx, dy = engine.mouse_delta()\n  return { Counter = { value = math.floor(dx * 100 + dy * 10 + engine.scroll() * 2) } }\nend\n",
    );

    let mut world = hecs::World::new();
    let entity = world.spawn((
        Counter { value: 7 },
        Script {
            path: path.display().to_string(),
            function: "on_tick".to_string(),
        },
    ));

    let registry = registry();
    let mut host = ScriptHost::new().unwrap();
    host.load_file(&path).unwrap();
    let mut rng = engine_core::rng::seeded(1);

    let errors = dispatch_once(&mut world, &registry, &mut rng, &mut host, 0);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    assert_eq!(world.get::<&Counter>(entity).unwrap().value, 0);

    let mut moved = engine_core::Input::default();
    moved.set_mouse_delta(engine_core::MouseDelta { dx: 3.0, dy: -2.0 });
    moved.set_scroll(1.5);
    let errors = dispatch_once_with_input(&mut world, &registry, &mut rng, &mut host, 1, &moved);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    assert_eq!(world.get::<&Counter>(entity).unwrap().value, 283);

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn engine_mouse_held_rejects_an_unrecognized_button_name() {
    let dir = std::env::temp_dir().join(format!(
        "engine-script-test-mouseheld-bad-{}",
        std::process::id()
    ));
    let path = write_script(
        &dir,
        "bad_button_name.lua",
        "function on_tick(components, tick, dt)\n  return { Counter = { value = engine.mouse_held(\"left\") and 1 or 0 } }\nend\n",
    );

    let mut world = hecs::World::new();
    world.spawn((
        Counter { value: 0 },
        Script {
            path: path.display().to_string(),
            function: "on_tick".to_string(),
        },
    ));

    let registry = registry();
    let mut host = ScriptHost::new().unwrap();
    host.load_file(&path).unwrap();
    let mut rng = engine_core::rng::seeded(1);
    let errors = dispatch_once(&mut world, &registry, &mut rng, &mut host, 0);
    assert_eq!(errors.len(), 1);
    assert!(matches!(errors[0].1, ScriptError::RuntimeFailed { .. }));
    let message = errors[0].1.to_string();
    assert!(message.contains("engine.mouse_held: 'left'"), "{message}");

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn engine_key_held_rejects_an_unrecognized_key_name() {
    let dir = std::env::temp_dir().join(format!(
        "engine-script-test-keyheld-bad-{}",
        std::process::id()
    ));
    let path = write_script(
        &dir,
        "bad_key_name.lua",
        "function on_tick(components, tick, dt)\n  return { Counter = { value = engine.key_held(\"NotAKey\") and 1 or 0 } }\nend\n",
    );

    let mut world = hecs::World::new();
    world.spawn((
        Counter { value: 0 },
        Script {
            path: path.display().to_string(),
            function: "on_tick".to_string(),
        },
    ));

    let registry = registry();
    let mut host = ScriptHost::new().unwrap();
    host.load_file(&path).unwrap();
    let mut rng = engine_core::rng::seeded(1);
    let errors = dispatch_once(&mut world, &registry, &mut rng, &mut host, 0);
    assert_eq!(errors.len(), 1);
    assert!(matches!(errors[0].1, ScriptError::RuntimeFailed { .. }));

    std::fs::remove_dir_all(&dir).ok();
}

/// Confirms the sandbox actually sandboxes: `io`/`os`/`package`/`require`
/// must not be reachable from a script's environment. Regression test for
/// the 2026-09-02 finding that `StdLib::ALL_SAFE` (the previous setting)
/// actually includes `IO`/`OS`/`PACKAGE` — see the corrected ADR-0006.
#[test]
fn io_os_and_package_are_not_reachable_from_scripts() {
    let dir = std::env::temp_dir().join(format!(
        "engine-script-test-sandbox-escape-{}",
        std::process::id()
    ));
    for (name, src) in [
        (
            "tries_io.lua",
            "function on_tick(components, tick, dt)\n  io.open(\"/tmp/should-not-exist\", \"w\")\n  return nil\nend\n",
        ),
        (
            "tries_os.lua",
            "function on_tick(components, tick, dt)\n  os.execute(\"true\")\n  return nil\nend\n",
        ),
        (
            "tries_require.lua",
            "function on_tick(components, tick, dt)\n  require(\"anything\")\n  return nil\nend\n",
        ),
    ] {
        let path = write_script(&dir, name, src);
        let mut world = hecs::World::new();
        world.spawn((
            Counter { value: 0 },
            Script {
                path: path.display().to_string(),
                function: "on_tick".to_string(),
            },
        ));

        let registry = registry();
        let mut host = ScriptHost::new().unwrap();
        host.load_file(&path).unwrap();
        let mut rng = engine_core::rng::seeded(1);
        let errors = dispatch_once(&mut world, &registry, &mut rng, &mut host, 0);
        assert_eq!(errors.len(), 1, "{name} should have failed to run");
        let message = errors[0].1.to_string();
        assert!(
            message.contains("nil value"),
            "{name} should fail because the global doesn't exist, got: {message}"
        );
    }

    std::fs::remove_dir_all(&dir).ok();
}

/// `coroutine` is included in the sandbox's stdlib allowlist proactively
/// (nothing in-repo uses it yet) since it's a pure-language feature useful
/// for future cutscene/dialogue-sequencing scripts — this proves it's
/// actually usable, not dead weight.
#[test]
fn coroutines_are_usable_inside_a_script() {
    let dir = std::env::temp_dir().join(format!(
        "engine-script-test-coroutine-{}",
        std::process::id()
    ));
    let path = write_script(
        &dir,
        "uses_coroutine.lua",
        "function on_tick(components, tick, dt)\n  local co = coroutine.create(function()\n    coroutine.yield(1)\n    return 2\n  end)\n  local ok1, v1 = coroutine.resume(co)\n  local ok2, v2 = coroutine.resume(co)\n  return { Counter = { value = v1 * 10 + v2 } }\nend\n",
    );

    let mut world = hecs::World::new();
    let entity = world.spawn((
        Counter { value: 0 },
        Script {
            path: path.display().to_string(),
            function: "on_tick".to_string(),
        },
    ));

    let registry = registry();
    let mut host = ScriptHost::new().unwrap();
    host.load_file(&path).unwrap();
    let mut rng = engine_core::rng::seeded(1);
    let errors = dispatch_once(&mut world, &registry, &mut rng, &mut host, 0);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    assert_eq!(world.get::<&Counter>(entity).unwrap().value, 12);

    std::fs::remove_dir_all(&dir).ok();
}

/// Runs `src` (an `on_tick` script) on one scripted `Counter` entity once,
/// returning the dispatch errors' messages and the entity's counter after.
fn run_one(name: &str, src: &str) -> (Vec<String>, i64) {
    let dir =
        std::env::temp_dir().join(format!("engine-script-test-{name}-{}", std::process::id()));
    let path = write_script(&dir, &format!("{name}.lua"), src);
    let mut world = hecs::World::new();
    let entity = world.spawn((
        Counter { value: 0 },
        Script {
            path: path.display().to_string(),
            function: "on_tick".to_string(),
        },
    ));
    let registry = registry();
    let mut host = ScriptHost::new().unwrap();
    host.load_file(&path).unwrap();
    let mut rng = engine_core::rng::seeded(1);
    let errors = dispatch_once(&mut world, &registry, &mut rng, &mut host, 0);
    std::fs::remove_dir_all(&dir).ok();
    let value = world.get::<&Counter>(entity).unwrap().value;
    (errors.iter().map(|(_, e)| e.to_string()).collect(), value)
}

/// One script despawning another scripted entity that would dispatch later
/// in the same tick skips it, rather than panicking.
#[test]
fn a_scripted_entity_despawned_earlier_in_the_tick_is_skipped() {
    let dir = std::env::temp_dir().join(format!(
        "engine-script-test-despawn-scripted-{}",
        std::process::id()
    ));
    let path = write_script(
        &dir,
        "despawns_others.lua",
        r#"
function on_tick(components, tick, dt, self_id)
  for _, t in ipairs(engine.query({"Counter"})) do
    if t.id ~= self_id then engine.despawn(t.id) end
  end
  return { Counter = { value = components.Counter.value + 1 } }
end
"#,
    );
    let script = || Script {
        path: path.display().to_string(),
        function: "on_tick".to_string(),
    };
    let mut world = hecs::World::new();
    let first = world.spawn((Counter { value: 0 }, script()));
    let second = world.spawn((Counter { value: 0 }, script()));

    let registry = registry();
    let mut host = ScriptHost::new().unwrap();
    host.load_file(&path).unwrap();
    let mut rng = engine_core::rng::seeded(1);
    let errors = dispatch_once(&mut world, &registry, &mut rng, &mut host, 0);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    assert_eq!(world.get::<&Counter>(first).unwrap().value, 1);
    assert!(!world.contains(second));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn engine_random_rejects_bounds_rand_would_panic_on() {
    for (name, call) in [
        ("random_inf", "engine.random(0, math.huge)"),
        ("random_ninf", "engine.random(-math.huge, 0)"),
        ("random_overflow", "engine.random(-1e308, 1e308)"),
    ] {
        let src = format!("function on_tick(c)\n  {call}\n  return nil\nend\n");
        let (errors, _) = run_one(name, &src);
        assert_eq!(errors.len(), 1, "{call}");
        assert!(
            errors[0].contains("must be finite"),
            "{call}: {}",
            errors[0]
        );
    }
}

#[test]
fn engine_play_sound_rejects_a_nan_or_negative_volume() {
    for (name, volume) in [
        ("vol_nan", "0/0"),
        ("vol_neg", "-1"),
        ("vol_inf", "math.huge"),
    ] {
        let src = format!(
            "function on_tick(c)\n  engine.play_sound(\"abc\", {volume})\n  return nil\nend\n"
        );
        let (errors, _) = run_one(name, &src);
        assert_eq!(errors.len(), 1, "{volume}");
        assert!(errors[0].contains("volume"), "{volume}: {}", errors[0]);
    }
}

/// `engine.query` returns entities by id, not in hecs' archetype order.
#[test]
fn engine_query_returns_entities_in_id_order() {
    let dir = std::env::temp_dir().join(format!(
        "engine-script-test-query-order-{}",
        std::process::id()
    ));
    let path = write_script(
        &dir,
        "query_order.lua",
        r#"
function on_tick(components)
  local n = 0
  for _, t in ipairs(engine.query({"Counter"})) do n = n * 10 + t.Counter.value end
  return { Counter = { value = n } }
end
"#,
    );
    let mut world = hecs::World::new();
    // Ids 0, 1, 2, but archetypes [Counter, u8] (0 and 2) then
    // [Counter, Script] (1): archetype order would be 2, 3, 1.
    world.spawn((Counter { value: 2 }, 0u8));
    let scripted = world.spawn((
        Counter { value: 1 },
        Script {
            path: path.display().to_string(),
            function: "on_tick".to_string(),
        },
    ));
    world.spawn((Counter { value: 3 }, 0u8));

    let registry = registry();
    let mut host = ScriptHost::new().unwrap();
    host.load_file(&path).unwrap();
    let mut rng = engine_core::rng::seeded(1);
    let errors = dispatch_once(&mut world, &registry, &mut rng, &mut host, 0);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    assert_eq!(world.get::<&Counter>(scripted).unwrap().value, 213);
    std::fs::remove_dir_all(&dir).ok();
}

/// `dofile`, `loadfile` and `string.dump` are gone, and `load` takes text
/// only (a binary chunk is unverified bytecode), keeping an explicit env.
#[test]
fn dofile_loadfile_dump_and_binary_load_are_not_reachable_from_scripts() {
    for (name, call) in [
        ("tries_dofile", "dofile(\"/etc/hostname\")"),
        ("tries_loadfile", "loadfile(\"/etc/hostname\")"),
        ("tries_dump", "string.dump(on_tick)"),
    ] {
        let src = format!("function on_tick(c)\n  {call}\n  return nil\nend\n");
        let (errors, _) = run_one(name, &src);
        assert_eq!(errors.len(), 1, "{name} should have failed to run");
        assert!(errors[0].contains("nil value"), "{name}: {}", errors[0]);
    }
    let (errors, value) = run_one(
        "load_text_only",
        r#"
function on_tick(c)
  local f, err = load("\27Lua")
  assert(f == nil and err:find("binary"), tostring(err))
  local g = load("return 40 + x", "chunk", "b", { x = 2 })
  return { Counter = { value = g() } }
end
"#,
    );
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(value, 42);
}

/// `print` still works, but writes to stderr: stdout is `--format json`
/// output and the MCP server's JSON-RPC stream.
#[test]
fn print_still_works_from_scripts() {
    let (errors, value) = run_one(
        "prints",
        "function on_tick(c)\n  print(\"hello\", 1, nil, {})\n  return { Counter = { value = 7 } }\nend\n",
    );
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(value, 7);
}

/// Loads `source` as a script and dispatches its `on_tick` once.
fn dispatch_source(name: &str, source: &str) -> Vec<ScriptError> {
    let path = write_temp(name, source);
    let mut host = ScriptHost::new().unwrap();
    if let Err(e) = host.load_file(&path) {
        return vec![e];
    }
    let mut world = hecs::World::new();
    world.spawn((
        Counter { value: 0 },
        Script {
            path: path.display().to_string(),
            function: "on_tick".to_string(),
        },
    ));
    dispatch(&mut host, &mut world)
}

fn write_temp(name: &str, source: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("engine-script-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("script.lua");
    std::fs::write(&path, source).unwrap();
    path
}

fn dispatch(host: &mut ScriptHost, world: &mut hecs::World) -> Vec<ScriptError> {
    let registry = registry();
    let mut rng = engine_core::rng::seeded(1);
    let input = engine_core::Input::default();
    let mut resources = engine_core::Resources::new();
    host.dispatch(DispatchCtx {
        world,
        components: &registry,
        dumpers: DUMPERS,
        rng: &mut rng,
        input: &input,
        resources: &mut resources,
        tick: 0,
        dt: 1.0 / 60.0,
    })
    .into_iter()
    .map(|(_, e)| e)
    .collect()
}

#[test]
fn a_script_that_never_returns_runs_out_of_budget() {
    let spin = "local function spin() while true do end end\n";
    for (name, body) in [
        ("plain", "spin()"),
        ("pcall", "while true do pcall(spin) end"),
        ("xpcall", "xpcall(spin, spin) while true do end"),
        (
            "coroutine",
            "while true do coroutine.resume(coroutine.create(spin)) end",
        ),
        ("wrap", "coroutine.wrap(spin)()"),
        ("load", "while true do load(spin) end"),
    ] {
        let source = format!("{spin}function on_tick() {body} end\n");
        let errors = dispatch_source(name, &source);
        assert_eq!(errors.len(), 1, "{name}: {errors:?}");
        assert_eq!(
            errors[0].code(),
            "SCRIPT_BUDGET_EXCEEDED",
            "{name}: {errors:?}"
        );
    }
}

#[test]
fn a_top_level_that_never_returns_fails_the_load() {
    let errors = dispatch_source("top-level", "while true do end\n");
    assert_eq!(errors[0].code(), "SCRIPT_BUDGET_EXCEEDED", "{errors:?}");
}

#[test]
fn a_script_that_hoards_memory_runs_out_of_budget() {
    let errors = dispatch_source(
        "memory",
        "function on_tick() local s = 'x' while true do s = s .. s end end\n",
    );
    assert_eq!(errors[0].code(), "SCRIPT_BUDGET_EXCEEDED", "{errors:?}");
    assert!(errors[0].to_string().contains("memory"), "{errors:?}");
}

#[test]
fn the_budget_is_per_call_not_for_the_hosts_lifetime() {
    let path = write_temp(
        "per-call",
        "function on_tick() for i = 1, 3000000 do end end\n",
    );
    let mut host = ScriptHost::new().unwrap();
    host.load_file(&path).unwrap();
    let mut world = hecs::World::new();
    world.spawn((Script {
        path: path.display().to_string(),
        function: "on_tick".to_string(),
    },));
    for _ in 0..8 {
        let errors = dispatch(&mut host, &mut world);
        assert!(errors.is_empty(), "{errors:?}");
    }
}

#[test]
fn one_script_cannot_overwrite_what_another_reads() {
    let vandal = write_temp(
        "vandal",
        r#"
function on_tick()
  math.floor = nil
  string.upper = nil
  _G.tostring = nil
  _G.math = nil
  load("table.insert = nil; type = nil")()
  assert(getmetatable("") == false)
  assert(getmetatable(_G) == false)
  assert(not pcall(setmetatable, {}, { __gc = function() end }))
  assert(collectgarbage == nil)
end
"#,
    );
    let reader = write_temp(
        "reader",
        r#"
function on_tick()
  local t = {}
  table.insert(t, math.floor(1.5))
  assert(("a"):upper() == "A" and string.upper("a") == "A")
  assert(tostring(t[1]) == "1" and type(t) == "table")
  return { Counter = { value = 7 } }
end
"#,
    );
    let mut host = ScriptHost::new().unwrap();
    let mut world = hecs::World::new();
    let mut spawn = |path: &std::path::Path, host: &mut ScriptHost| {
        host.load_file(path).unwrap();
        world.spawn((
            Counter { value: 0 },
            Script {
                path: path.display().to_string(),
                function: "on_tick".to_string(),
            },
        ))
    };
    spawn(&vandal, &mut host);
    let read = spawn(&reader, &mut host);
    let errors = dispatch(&mut host, &mut world);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(world.get::<&Counter>(read).unwrap().value, 7);
}

#[test]
fn a_returned_table_too_deep_or_big_to_decode_is_an_error() {
    for (name, body) in [
        ("deep", "local t = {} for i = 1, 200000 do t = { t } end"),
        ("cycle", "local t = {} t[1] = t"),
        ("repeats", "local t = {} for i = 1, 60 do t = { t, t } end"),
    ] {
        let source = format!("function on_tick() {body} return {{ Counter = t }} end\n");
        let errors = dispatch_source(name, &source);
        assert_eq!(errors.len(), 1, "{name}: {errors:?}");
        assert_eq!(
            errors[0].code(),
            "SCRIPT_RESULT_ERROR",
            "{name}: {errors:?}"
        );
    }
}

/// Fails the script with `what` unless `actual` is `expected`, else sets the
/// counter to 1: the shape of every `pairs`/`next` order test below.
const EXPECT_ORDER: &str = r#"
local function expect(what, actual, expected)
  if actual ~= expected then error(what .. ": got '" .. actual .. "'", 2) end
end
local function keys_of(iterate, t)
  local out = {}
  for k in iterate(t) do out[#out + 1] = tostring(k) end
  return table.concat(out, " ")
end
local function next_keys(t)
  local out, k = {}, next(t)
  while k ~= nil do out[#out + 1] = tostring(k); k = next(t, k) end
  return table.concat(out, " ")
end
local MIXED = { b = 1, a = 2, [3] = 3, [1.5] = 4, [-2] = 5, [true] = 6, [false] = 7, B = 8, [1] = 9 }
local SORTED = "-2 1 1.5 3 B a b false true"
"#;

/// Lua's own `pairs` order follows string hashes seeded per VM from the
/// clock and addresses (ADR-0073); the sandbox's is sorted.
#[test]
fn pairs_and_next_walk_keys_in_sorted_order() {
    let (errors, value) = run_one(
        "pairs-sorted",
        &format!(
            "{EXPECT_ORDER}
function on_tick(components)
  expect('pairs', keys_of(pairs, MIXED), SORTED)
  expect('next', next_keys(MIXED), SORTED)
  expect('components', keys_of(pairs, components), 'Counter')
  local nested = {{}}
  for k in pairs({{ x = 1, y = 2 }}) do
    for k2 in pairs({{ x = 1, y = 2 }}) do nested[#nested + 1] = k .. k2 end
  end
  expect('nested', table.concat(nested, ' '), 'xx xy yx yy')
  -- Clearing fields while walking is allowed, as in Lua.
  local t = {{ a = 1, b = 2, c = 3 }}
  local seen = {{}}
  for k in pairs(t) do seen[#seen + 1] = k; t[k] = nil; t.c = nil end
  expect('cleared', table.concat(seen, ' '), 'a b')
  expect('empty', tostring(next({{}})), 'nil')
  return {{ Counter = {{ value = 1 }} }}
end
"
        ),
    );
    assert_eq!((errors, value), (vec![], 1));
}

#[test]
fn pairs_keeps_a_pairs_metamethods_own_order() {
    let (errors, value) = run_one(
        "pairs-metamethod",
        &format!(
            "{EXPECT_ORDER}
function on_tick()
  local backwards = setmetatable({{}}, {{ __pairs = function()
    local i = 4
    return function() i = i - 1; if i > 0 then return i end end
  end }})
  expect('__pairs', keys_of(pairs, backwards), '3 2 1')
  return {{ Counter = {{ value = 1 }} }}
end
"
        ),
    );
    assert_eq!((errors, value), (vec![], 1));
}

/// A table or function key has no order that holds between runs, so
/// walking a table with one fails rather than diverging.
#[test]
fn pairs_over_a_table_keyed_by_tables_fails() {
    for (name, walk) in [
        ("pairs-table-key", "for _ in pairs(t) do end"),
        ("next-table-key", "next(t)"),
    ] {
        let (errors, _) = run_one(
            name,
            &format!("function on_tick()\n  local t = {{ [{{}}] = 1 }}\n  {walk}\nend\n"),
        );
        assert_eq!(errors.len(), 1, "{name}");
        assert!(
            errors[0].contains("with a table key: its order differs between runs"),
            "{name}: {}",
            errors[0]
        );
    }
    // Looking keys up is fine; only the walk has no order.
    let (errors, value) = run_one(
        "table-key-lookup",
        "function on_tick()\n  local k = {}\n  local t = { [k] = 5 }\n  return { Counter = { value = t[k] } }\nend\n",
    );
    assert_eq!((errors, value), (vec![], 5));
}

#[test]
fn next_with_a_key_not_in_the_table_fails_as_in_lua() {
    let (errors, _) = run_one(
        "next-bad-key",
        "function on_tick()\n  next({ a = 1 }, 'zz')\nend\n",
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].contains("invalid key to 'next'"), "{}", errors[0]);
}
