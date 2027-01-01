use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use engine_core::inspect::ComponentDumper;
use engine_core::rng::EngineRng;
use engine_core::{
    Decal, DropletBurst, FluidEvent, FluidEventQueue, Fluids, Input, KeyCode, MouseButton,
    Resources, SoundEvent, SoundEventQueue,
};
use engine_scene::ComponentRegistry;
use mlua::{HookTriggers, Lua, LuaOptions, LuaSerdeExt, StdLib, VmState};
use rand::Rng;

use crate::error::ScriptError;
use crate::types::Script;

const NO_RANDOM_MESSAGE: &str =
    "math.random/math.randomseed are disabled: scripts have no RNG access yet (see ADR-0006). Use engine.random/engine.random_int instead (see ADR-0012).";

/// Lua VM instructions one script call (or one script file's top level) may
/// run before it fails with `SCRIPT_BUDGET_EXCEEDED`: far past anything a
/// per-tick function needs, and about a tenth of a second of looping.
pub const INSTRUCTION_BUDGET: u64 = 10_000_000;

/// How deep, and how many values in all, a script's returned table may be.
/// Components nest a few levels; decoding a table nested without end would
/// overflow the stack, and one that repeats itself would fill memory.
const MAX_RESULT_DEPTH: u32 = 64;
const MAX_RESULT_VALUES: u32 = 1_000_000;

/// The memory all of a scene's scripts may hold at once, in bytes.
pub const MEMORY_LIMIT: usize = 256 * 1024 * 1024;

/// How often, in instructions, the running total is checked.
const HOOK_INTERVAL: u32 = 1_000;

/// The Lua standard-library allowlist scripts run under. **Not**
/// `StdLib::ALL_SAFE`: that flag set (checked directly against mlua's own
/// source) includes `IO`/`OS`/`PACKAGE`, none of which are safe to expose
/// to content scripts — it only excludes `DEBUG`/`FFI`. `COROUTINE` is
/// included proactively (nothing uses it yet) since it's a pure-language
/// feature with no filesystem/OS access, useful for cutscene/dialogue
/// sequencing in more sophisticated scripts later — extending this set is
/// a one-line change if a concrete future need shows up, same as any other
/// "revisit when" item in this project. Lua's base library (`print`,
/// `pairs`, `pcall`, `error`, `setmetatable`, ...) loads unconditionally
/// regardless of this set; `harden_base_library` then removes the parts of
/// it (and of `string`) that reach the filesystem, bytecode, or past the
/// instruction budget.
fn sandbox_stdlib() -> StdLib {
    StdLib::COROUTINE | StdLib::TABLE | StdLib::STRING | StdLib::UTF8 | StdLib::MATH
}

/// Owns a sandboxed Lua VM and one private environment table per loaded
/// script file, and dispatches per-tick calls into `Script`-tagged
/// entities. See ADR-0006 for why this lives outside
/// `engine-core`/`engine-scene` entirely, and ADR-0012 for why each script
/// gets its own environment rather than sharing the real Lua globals.
pub struct ScriptHost {
    lua: Lua,
    /// Instructions run since the current call began.
    used: Arc<AtomicU64>,
    /// Builds one script's private `_ENV` ([`NEW_ENVIRONMENT`]).
    new_environment: mlua::Function,
    environments: HashMap<PathBuf, mlua::Table>,
}

impl ScriptHost {
    pub fn new() -> Result<Self, ScriptError> {
        let init_error = |e| ScriptError::LoadFailed {
            path: "<sandbox init>".to_string(),
            source: e,
        };
        let lua = Lua::new_with(sandbox_stdlib(), LuaOptions::default()).map_err(init_error)?;
        disable_ambient_randomness(&lua)?;
        let used = Arc::new(AtomicU64::new(0));
        let new_environment = harden_base_library(&lua, &used).map_err(init_error)?;
        lua.set_memory_limit(MEMORY_LIMIT).map_err(init_error)?;
        // Global, so coroutines are counted too.
        let counter = used.clone();
        lua.set_global_hook(
            HookTriggers::new().every_nth_instruction(HOOK_INTERVAL),
            move |_, _| {
                let before = counter.fetch_add(u64::from(HOOK_INTERVAL), Ordering::Relaxed);
                check_budget(before + u64::from(HOOK_INTERVAL))?;
                Ok(VmState::Continue)
            },
        )
        .map_err(init_error)?;
        Ok(Self {
            lua,
            used,
            new_environment,
            environments: HashMap::new(),
        })
    }

    /// Which budget a call just ran past, if either. The instruction count
    /// is checked even for a call that returned normally.
    fn budget_exceeded(&self, error: Option<&mlua::Error>) -> Option<(&'static str, u64)> {
        if self.used.load(Ordering::Relaxed) >= INSTRUCTION_BUDGET {
            Some(("instructions", INSTRUCTION_BUDGET))
        } else if error.is_some_and(is_memory_error) {
            Some(("bytes of memory", MEMORY_LIMIT as u64))
        } else {
            None
        }
    }

    /// Loads (or reloads) the Lua chunk at `path` into its own private
    /// environment table (ADR-0012) — top-level function/variable
    /// definitions land there, not in the real Lua globals, so two scripts
    /// naming a function the same never collide. Reads for anything the
    /// chunk hasn't defined itself (the standard library, and the
    /// per-dispatch `engine.*` table `dispatch_one` injects) fall through
    /// live to the real globals via a metatable `__index`. Idempotent:
    /// reloading the same path builds a brand new environment and replaces
    /// the old one wholesale, so a removed function doesn't linger.
    pub fn load_file(&mut self, path: &Path) -> Result<(), ScriptError> {
        self.load_file_from(path, path)
    }

    /// Like [`load_file`](Self::load_file), but reads the chunk from `file`
    /// while registering it under `path`, the `Script.path` entities name.
    /// A packaged game (ADR-0044) resolves a scene's relative script paths
    /// against its package directory rather than the working directory, so
    /// the file it reads and the key dispatch looks up differ.
    pub fn load_file_from(&mut self, path: &Path, file: &Path) -> Result<(), ScriptError> {
        let path_str = path.display().to_string();
        let src = std::fs::read_to_string(file).map_err(|e| ScriptError::ReadFailed {
            path: file.display().to_string(),
            source: e,
        })?;
        let env: mlua::Table =
            self.new_environment
                .call(())
                .map_err(|e| ScriptError::LoadFailed {
                    path: path_str.clone(),
                    source: e,
                })?;
        self.used.store(0, Ordering::Relaxed);
        let loaded = self
            .lua
            .load(&src)
            .set_name(&path_str)
            .set_environment(env.clone())
            .exec();
        if let Some((budget, limit)) = self.budget_exceeded(loaded.as_ref().err()) {
            return Err(ScriptError::BudgetExceeded {
                path: path_str,
                during: "while loading".to_string(),
                budget,
                limit,
            });
        }
        loaded.map_err(|e| ScriptError::LoadFailed {
            path: path_str.clone(),
            source: e,
        })?;
        self.environments.insert(path.to_path_buf(), env);
        Ok(())
    }

    /// Distinct script file paths loaded so far, for the CLI's file watcher
    /// to build its watch set from.
    pub fn loaded_paths(&self) -> impl Iterator<Item = &Path> {
        self.environments.keys().map(PathBuf::as_path)
    }

    /// Calls every `Script`-tagged entity's named function once, in a
    /// deterministic order (sorted by entity id — see ADR-0002: Lua call
    /// order is observable via side effects, unlike native systems today).
    /// Each entity's other registered components are passed in as a table
    /// and any fields the function returns are written back through the
    /// same registry loaders scene files use. Errors are collected per
    /// entity rather than aborting the whole dispatch, so one bad script
    /// doesn't hide problems with its siblings.
    pub fn dispatch(
        &mut self,
        mut ctx: DispatchCtx<'_, '_, '_, '_, '_>,
    ) -> Vec<(hecs::Entity, ScriptError)> {
        let mut targets: Vec<(hecs::Entity, Script)> = ctx
            .world
            .query::<&Script>()
            .iter()
            .map(|(e, script)| (e, script.clone()))
            .collect();
        targets.sort_by_key(|(e, _)| e.to_bits());

        let mut errors = Vec::new();
        for (entity, script) in targets {
            // An earlier script this tick may have despawned it.
            if !ctx.world.contains(entity) {
                continue;
            }
            if let Err(e) = self.dispatch_one(&mut ctx, entity, &script) {
                // The rest would likely each burn a whole budget too.
                let over_budget = matches!(e, ScriptError::BudgetExceeded { .. });
                errors.push((entity, e));
                if over_budget {
                    break;
                }
            }
        }
        errors
    }

    fn dispatch_one(
        &mut self,
        ctx: &mut DispatchCtx<'_, '_, '_, '_, '_>,
        entity: hecs::Entity,
        script: &Script,
    ) -> Result<(), ScriptError> {
        let entity_label = engine_core::entity_label(ctx.world, entity);

        let input = {
            let entity_ref = ctx
                .world
                .entity(entity)
                .expect("entity came from this world");
            serde_json::Value::Object(dump_entity(&entity_ref, ctx.dumpers))
        };

        let env = self
            .environments
            .get(Path::new(script.path.as_str()))
            .ok_or_else(|| ScriptError::UnknownFunction {
                path: script.path.clone(),
                function: script.function.clone(),
            })?;
        let func: mlua::Function =
            env.get(script.function.as_str())
                .map_err(|_| ScriptError::UnknownFunction {
                    path: script.path.clone(),
                    function: script.function.clone(),
                })?;

        let input_value: mlua::Value =
            self.lua
                .to_value(&input)
                .map_err(|e| ScriptError::RuntimeFailed {
                    path: script.path.clone(),
                    function: script.function.clone(),
                    entity: entity_label.clone(),
                    source: Box::new(e),
                })?;

        // `engine.*` (random/despawn/query, ADR-0012) is bound fresh for
        // this one call via `Lua::scope`: the bound functions close over
        // `ctx.world`/`ctx.rng`, which only live for this `dispatch()` call,
        // not the whole `ScriptHost`. The `Cell`/`RefCell`s let several
        // scoped closures share access — only one is ever live at a time
        // since Lua calls them synchronously, never concurrently.
        let self_despawned = Cell::new(false);
        let world_cell = RefCell::new(&mut *ctx.world);
        let rng_cell = RefCell::new(&mut *ctx.rng);
        let resources_cell = RefCell::new(&mut *ctx.resources);
        let dumpers = ctx.dumpers;
        let self_id = entity.to_bits().get() as f64;
        let lua = &self.lua;

        let time = engine_physics::water_time(ctx.tick, ctx.dt);

        self.used.store(0, Ordering::Relaxed);
        let called: mlua::Result<mlua::Value> = lua.scope(|scope| {
            let engine_table = lua.create_table()?;

            let random_fn = scope.create_function(|_, (lo, hi): (f64, f64)| {
                if lo >= hi || lo.is_nan() || hi.is_nan() {
                    return Err(mlua::Error::RuntimeError(format!(
                        "engine.random: lo ({lo}) must be less than hi ({hi})"
                    )));
                }
                // rand panics on an infinite bound or a span that
                // overflows to infinity.
                if !(hi - lo).is_finite() {
                    return Err(mlua::Error::RuntimeError(format!(
                        "engine.random: lo ({lo}) and hi ({hi}) must be finite, \
                             and hi - lo too"
                    )));
                }
                Ok(rng_cell.borrow_mut().gen_range(lo..hi))
            })?;
            engine_table.set("random", random_fn)?;

            let random_int_fn = scope.create_function(|_, (lo, hi): (i64, i64)| {
                if lo > hi {
                    return Err(mlua::Error::RuntimeError(format!(
                        "engine.random_int: lo ({lo}) must be <= hi ({hi})"
                    )));
                }
                Ok(rng_cell.borrow_mut().gen_range(lo..=hi))
            })?;
            engine_table.set("random_int", random_int_fn)?;

            let despawn_fn = scope.create_function(|_, id: Option<f64>| {
                let target = match id {
                    None => entity,
                    Some(id) => decode_entity_id(id, "engine.despawn")?,
                };
                if target == entity {
                    self_despawned.set(true);
                }
                Ok(world_cell.borrow_mut().despawn(target).is_ok())
            })?;
            engine_table.set("despawn", despawn_fn)?;

            let query_fn = scope.create_function(|lua_ctx, names: Vec<String>| {
                let world = world_cell.borrow();
                let results = lua_ctx.create_table()?;
                let mut i = 1i64;
                // By entity id, like dispatch and the world dump: hecs
                // iterates in archetype order, which depends on history.
                let mut entities: Vec<hecs::EntityRef> = world.iter().collect();
                entities.sort_by_key(|e| e.entity().to_bits());
                for entity_ref in entities {
                    let dumped = dump_entity(&entity_ref, dumpers);
                    if !names.iter().all(|n| dumped.contains_key(n)) {
                        continue;
                    }
                    let row = lua_ctx.create_table()?;
                    row.set("id", entity_ref.entity().to_bits().get() as f64)?;
                    for name in &names {
                        let value = dumped.get(name).expect("checked present above");
                        row.set(name.as_str(), lua_ctx.to_value(value)?)?;
                    }
                    results.set(i, row)?;
                    i += 1;
                }
                Ok(results)
            })?;
            engine_table.set("query", query_fn)?;

            let overlapping_fn = scope.create_function(|lua_ctx, id: Option<f64>| {
                let target = match id {
                    None => entity,
                    Some(id) => decode_entity_id(id, "engine.overlapping")?,
                };
                let resources = resources_cell.borrow();
                let physics = physics_of(&resources, "engine.overlapping")?;
                let overlaps = physics.overlapping(target).map_err(|e| {
                    physics_error("engine.overlapping", e.named(&world_cell.borrow(), target))
                })?;
                let results = lua_ctx.create_table()?;
                for (i, other) in overlaps.into_iter().enumerate() {
                    results.set(i + 1, other.to_bits().get() as f64)?;
                }
                Ok(results)
            })?;
            engine_table.set("overlapping", overlapping_fn)?;

            let raycast_fn = scope.create_function(
                |lua_ctx, (origin, direction, max_distance): (mlua::Value, mlua::Value, f32)| {
                    let origin: glam::Vec3 = lua_ctx.from_value(origin)?;
                    let direction: glam::Vec3 = lua_ctx.from_value(direction)?;
                    let resources = resources_cell.borrow();
                    let physics = physics_of(&resources, "engine.raycast")?;
                    // The calling entity is skipped when it's a body.
                    let exclude = physics.has_body(entity).then_some(entity);
                    let filter = engine_physics::QueryFilter::new().exclude(exclude.as_slice());
                    let Some(hit) = physics
                        .cast_ray_filtered(origin, direction, max_distance, &filter)
                        .map_err(|e| physics_error("engine.raycast", e))?
                    else {
                        return Ok(mlua::Value::Nil);
                    };
                    let result = lua_ctx.create_table()?;
                    result.set("id", hit.entity.to_bits().get() as f64)?;
                    result.set("distance", hit.distance)?;
                    result.set("point", lua_ctx.to_value(&hit.point)?)?;
                    result.set("normal", lua_ctx.to_value(&hit.normal)?)?;
                    Ok(mlua::Value::Table(result))
                },
            )?;
            engine_table.set("raycast", raycast_fn)?;

            // A sphere or upright capsule swept along a direction
            // (ADR-0090): `engine.shape_cast({kind = "sphere", radius =
            // 0.2}, origin, direction, max_distance)`. Like raycast, the
            // calling entity's body is skipped; sensors never hit.
            let shape_cast_fn = scope.create_function(
                |lua_ctx,
                 (shape, origin, direction, max_distance): (
                    mlua::Value,
                    mlua::Value,
                    mlua::Value,
                    f32,
                )| {
                    let shape: engine_physics::CastShape =
                        lua_ctx.from_value(shape).map_err(|e| {
                            mlua::Error::RuntimeError(format!(
                                "engine.shape_cast: the shape must be {{kind = \"sphere\", radius}} \
                                 or {{kind = \"capsule\", half_height, radius}}: {e}"
                            ))
                        })?;
                    let origin: glam::Vec3 = lua_ctx.from_value(origin)?;
                    let direction: glam::Vec3 = lua_ctx.from_value(direction)?;
                    let resources = resources_cell.borrow();
                    let physics = physics_of(&resources, "engine.shape_cast")?;
                    let exclude = physics.has_body(entity).then_some(entity);
                    let Some(hit) = physics
                        .cast_shape(
                            shape,
                            origin,
                            glam::Quat::IDENTITY,
                            direction,
                            max_distance,
                            exclude,
                        )
                        .map_err(|e| physics_error("engine.shape_cast", e))?
                    else {
                        return Ok(mlua::Value::Nil);
                    };
                    let result = lua_ctx.create_table()?;
                    result.set("id", hit.entity.to_bits().get() as f64)?;
                    result.set("distance", hit.distance)?;
                    result.set("point", lua_ctx.to_value(&hit.point)?)?;
                    result.set("normal", lua_ctx.to_value(&hit.normal)?)?;
                    Ok(mlua::Value::Table(result))
                },
            )?;
            engine_table.set("shape_cast", shape_cast_fn)?;

            let input = ctx.input;
            let key_held_fn = scope.create_function(|_, name: String| {
                let key = KeyCode::from_name(&name).ok_or_else(|| {
                    mlua::Error::RuntimeError(format!(
                        "engine.key_held: '{name}' is not a recognized key name"
                    ))
                })?;
                Ok(input.is_held(key))
            })?;
            engine_table.set("key_held", key_held_fn)?;

            let mouse_held_fn = scope.create_function(|_, name: String| {
                let button = MouseButton::from_name(&name).ok_or_else(|| {
                    mlua::Error::RuntimeError(format!(
                        "engine.mouse_held: '{name}' is not a recognized mouse button name \
                             (Left, Right, Middle, Back, Forward)"
                    ))
                })?;
                Ok(input.is_button_held(button))
            })?;
            engine_table.set("mouse_held", mouse_held_fn)?;

            // This tick's deltas (ADR-0089): the mouse's raw motion, as two
            // numbers (+x right, +y down), and the scroll in lines,
            // positive away from the player. Zero in batch commands.
            let mouse_delta_fn = scope.create_function(|_, ()| {
                let delta = input.mouse_delta();
                Ok((f64::from(delta.dx), f64::from(delta.dy)))
            })?;
            engine_table.set("mouse_delta", mouse_delta_fn)?;
            let scroll_fn = scope.create_function(|_, ()| Ok(f64::from(input.scroll())))?;
            engine_table.set("scroll", scroll_fn)?;

            let play_sound_fn =
                scope.create_function(|_, (clip, volume): (String, Option<f64>)| {
                    let volume = volume.unwrap_or(1.0);
                    if !(volume.is_finite() && volume >= 0.0) {
                        return Err(mlua::Error::RuntimeError(format!(
                            "engine.play_sound: volume ({volume}) must be a finite, \
                                 non-negative number"
                        )));
                    }
                    resources_cell
                        .borrow_mut()
                        .get_or_insert_with(SoundEventQueue::default)
                        .0
                        .push(SoundEvent {
                            entity,
                            clip,
                            volume: volume as f32,
                            position: None,
                            speed: 1.0,
                        });
                    Ok(())
                })?;
            engine_table.set("play_sound", play_sound_fn)?;

            // Fluids (ADR-0110): drops thrown, and marks laid, from the
            // next tick's `fluids` on. Both despawn once they've dried
            // clear, unless told otherwise.
            let burst_fn = scope.create_function(|lua_ctx, table: mlua::Value| {
                let call = "engine.burst";
                let mut fields = fluid_call(lua_ctx, table, call)?;
                let position = take_vec3(&mut fields, "position", call)?.ok_or_else(|| {
                    mlua::Error::RuntimeError(format!("{call}: needs a position = {{x, y, z}}"))
                })?;
                let burst: DropletBurst = fluid_fields(fields, call)?;
                let mut resources = resources_cell.borrow_mut();
                let from = resources
                    .get::<engine_physics::PhysicsState>()
                    .is_some_and(|p| p.has_body(entity))
                    .then_some(entity);
                let event = FluidEvent::Burst {
                    position,
                    from,
                    burst: burst.clone(),
                };
                queue_fluid(&mut resources, &burst.fluid, event, call)
            })?;
            engine_table.set("burst", burst_fn)?;
            let decal_fn = scope.create_function(|lua_ctx, table: mlua::Value| {
                let call = "engine.decal";
                let mut fields = fluid_call(lua_ctx, table, call)?;
                let position = take_vec3(&mut fields, "position", call)?.ok_or_else(|| {
                    mlua::Error::RuntimeError(format!("{call}: needs a position = {{x, y, z}}"))
                })?;
                let normal = take_vec3(&mut fields, "normal", call)?.unwrap_or(glam::Vec3::Y);
                let normal = normal.try_normalize().ok_or_else(|| {
                    mlua::Error::RuntimeError(format!("{call}: normal can't be zero"))
                })?;
                let turn = match fields.remove("turn") {
                    None => 0.0,
                    Some(turn) => turn.as_f64().ok_or_else(|| {
                        mlua::Error::RuntimeError(format!(
                            "{call}: turn must be a number of radians (got {turn})"
                        ))
                    })? as f32,
                };
                // One number for a square or a round one.
                if let Some(side) = fields.get("size").and_then(serde_json::Value::as_f64) {
                    fields.insert("size".to_string(), serde_json::json!([side, side]));
                }
                let decal: Decal = fluid_fields(fields, call)?;
                let transform = engine_core::Transform {
                    position,
                    rotation: glam::Quat::from_rotation_arc(glam::Vec3::Y, normal)
                        * glam::Quat::from_rotation_y(turn),
                    ..Default::default()
                };
                let event = FluidEvent::Decal {
                    transform,
                    decal: decal.clone(),
                };
                queue_fluid(&mut resources_cell.borrow_mut(), &decal.fluid, event, call)
            })?;
            engine_table.set("decal", decal_fn)?;

            // The water over or under a point, as it's drawn after this
            // tick (ADR-0112); nil where there's none.
            let water_at_fn = scope.create_function(|lua_ctx, (x, z): (f32, f32)| {
                let waters = engine_physics::Waters::of(&world_cell.borrow(), time);
                let Some(water) = waters.at(x, z) else {
                    return Ok(mlua::Value::Nil);
                };
                let result = lua_ctx.create_table()?;
                result.set("id", water.entity.to_bits().get() as f64)?;
                result.set("fluid", water.fluid)?;
                result.set("height", water.height)?;
                result.set("bottom", water.bottom)?;
                result.set("rise", water.rise)?;
                result.set("flow", lua_ctx.to_value(&water.flow)?)?;
                result.set("normal", lua_ctx.to_value(&water.normal)?)?;
                Ok(mlua::Value::Table(result))
            })?;
            engine_table.set("water_at", water_at_fn)?;
            let water_height_fn = scope.create_function(|_, (x, z): (f32, f32)| {
                let world = world_cell.borrow();
                Ok(engine_physics::water_height_at(&world, time, x, z))
            })?;
            engine_table.set("water_height", water_height_fn)?;

            // `engine.apply_force(id, {x, y, z}[, point])`: for the next
            // physics step, at the body's middle or a world point of it.
            let apply_force_fn = scope.create_function(
                |lua_ctx, (id, force, point): (Option<f64>, mlua::Value, Option<mlua::Value>)| {
                    let call = "engine.apply_force";
                    let target = match id {
                        None => entity,
                        Some(id) => decode_entity_id(id, call)?,
                    };
                    let read = |value: mlua::Value, name: &str| -> mlua::Result<glam::Vec3> {
                        let v: glam::Vec3 = lua_ctx.from_value(value)?;
                        match v.is_finite() {
                            true => Ok(v),
                            false => Err(mlua::Error::RuntimeError(format!(
                                "{call}: {name} must be three finite numbers (got {v})"
                            ))),
                        }
                    };
                    let force = read(force, "force")?;
                    let point = point.map(|p| read(p, "point")).transpose()?;
                    let mut resources = resources_cell.borrow_mut();
                    physics_of(&resources, call)?;
                    let physics = resources
                        .get_mut::<engine_physics::PhysicsState>()
                        .expect("just found");
                    match point {
                        None => physics.apply_force(target, force, true),
                        Some(point) => physics.apply_force_at_point(target, force, point, true),
                    }
                    .map_err(|e| physics_error(call, e.named(&world_cell.borrow(), target)))
                },
            )?;
            engine_table.set("apply_force", apply_force_fn)?;

            lua.globals().set("engine", engine_table)?;
            func.call((input_value, ctx.tick, ctx.dt, self_id))
        });
        if let Some((budget, limit)) = self.budget_exceeded(called.as_ref().err()) {
            return Err(ScriptError::BudgetExceeded {
                path: script.path.clone(),
                during: format!(
                    "in function '{}' for entity '{entity_label}'",
                    script.function
                ),
                budget,
                limit,
            });
        }
        let result = called.map_err(|e| ScriptError::RuntimeFailed {
            path: script.path.clone(),
            function: script.function.clone(),
            entity: entity_label.clone(),
            source: Box::new(e),
        })?;

        if self_despawned.get() {
            return Ok(());
        }

        let mut values_left = MAX_RESULT_VALUES;
        let output: serde_json::Value =
            check_result_size(&result, MAX_RESULT_DEPTH, &mut values_left)
                .and_then(|()| self.lua.from_value(result))
                .map_err(|e| ScriptError::ResultDecodeFailed {
                    path: script.path.clone(),
                    function: script.function.clone(),
                    entity: entity_label.clone(),
                    source: Box::new(e),
                })?;

        let fields = match output {
            serde_json::Value::Object(map) => map,
            serde_json::Value::Null => return Ok(()),
            other => {
                return Err(ScriptError::ResultDecodeFailed {
                    path: script.path.clone(),
                    function: script.function.clone(),
                    entity: entity_label.clone(),
                    source: Box::new(mlua::Error::RuntimeError(format!(
                        "expected a table of component fields, got {other}"
                    ))),
                })
            }
        };

        // Merged over what the entity has (ADR-0080): each returned field
        // replaces that field whole, the rest keep their values, as a
        // prefab instance's overrides do. A component whose dump isn't
        // what its loader reads (a summary) is replaced whole.
        let serde_json::Value::Object(current) = &input else {
            unreachable!("dump_entity builds an object")
        };
        let mut builder = hecs::EntityBuilder::new();
        let mut written: Vec<String> = Vec::with_capacity(fields.len());
        for (name, value) in fields {
            let value = match (current.get(&name), value) {
                (Some(serde_json::Value::Object(now)), serde_json::Value::Object(fields))
                    if !ctx.components.is_written_whole(&name) =>
                {
                    let mut merged = now.clone();
                    merged.extend(fields);
                    serde_json::Value::Object(merged)
                }
                (_, value) => value,
            };
            written.push(name.clone());
            let loader =
                ctx.components
                    .loader(&name)
                    .ok_or_else(|| ScriptError::UnknownComponent {
                        path: script.path.clone(),
                        function: script.function.clone(),
                        entity: entity_label.clone(),
                        component: name.clone(),
                    })?;
            loader(value, &mut builder).map_err(|e| ScriptError::ComponentDeserializeFailed {
                path: script.path.clone(),
                function: script.function.clone(),
                entity: entity_label.clone(),
                component: name.clone(),
                source: e,
            })?;
        }
        // What the entity would have, checked against the registry as a
        // scene's entities are (ADR-0064, ADR-0078) before anything is
        // written.
        let has = |name: &str| current.contains_key(name) || written.iter().any(|w| w == name);
        if let Some((component, missing)) = ctx.components.first_missing(has) {
            return Err(ScriptError::MissingComponent {
                path: script.path.clone(),
                function: script.function.clone(),
                entity: entity_label,
                component: component.to_string(),
                missing: missing.into_iter().map(String::from).collect(),
            });
        }
        if let Some((component, conflicts)) = ctx.components.first_conflict(has) {
            return Err(ScriptError::ComponentConflict {
                path: script.path.clone(),
                function: script.function.clone(),
                entity: entity_label,
                component: component.to_string(),
                conflicts: conflicts.into_iter().map(String::from).collect(),
            });
        }
        ctx.world
            .insert(entity, builder.build())
            .expect("entity came from this world");
        Ok(())
    }
}

/// Fails on a result too deep or too big to decode, a table that contains
/// itself included.
fn check_result_size(
    value: &mlua::Value,
    depth_left: u32,
    values_left: &mut u32,
) -> mlua::Result<()> {
    let mlua::Value::Table(table) = value else {
        return Ok(());
    };
    let too_big = |what| {
        Err(mlua::Error::RuntimeError(format!(
            "the returned table {what}"
        )))
    };
    if depth_left == 0 {
        return too_big("is nested too deeply, or contains itself");
    }
    for pair in table.pairs::<mlua::Value, mlua::Value>() {
        let (_, value) = pair?;
        match values_left.checked_sub(1) {
            Some(left) => *values_left = left,
            None => return too_big("has too many values"),
        }
        check_result_size(&value, depth_left - 1, values_left)?;
    }
    Ok(())
}

/// Dumps every registered component `dumpers` finds on `entity_ref` into one
/// JSON object, keyed by component name. Shared by the self-input table
/// `dispatch_one` builds and by `engine.query`'s per-entity results (ADR-0012)
/// — both are "everything this entity has, per the same dumper list."
fn dump_entity(
    entity_ref: &hecs::EntityRef,
    dumpers: &[ComponentDumper],
) -> serde_json::Map<String, serde_json::Value> {
    let mut map = serde_json::Map::new();
    for dumper in dumpers {
        if let Some((name, value)) = dumper(entity_ref) {
            map.insert(name.to_string(), value);
        }
    }
    map
}

/// The scene's physics, for `engine.overlapping`/`engine.raycast`/
/// `engine.shape_cast`: an error
/// in a scene without the `physics` system (ADR-0080), which would answer
/// every query with nothing.
fn physics_of<'a>(
    resources: &'a Resources,
    context: &str,
) -> mlua::Result<&'a engine_physics::PhysicsState> {
    resources
        .get::<engine_physics::PhysicsState>()
        .ok_or_else(|| {
            mlua::Error::RuntimeError(format!(
                "{context}: the scene has no physics (add the \"physics\" system)"
            ))
        })
}

/// The table `engine.burst` and `engine.decal` take, which despawns what it
/// makes unless it says otherwise.
fn fluid_call(
    lua: &mlua::Lua,
    table: mlua::Value,
    call: &str,
) -> mlua::Result<serde_json::Map<String, serde_json::Value>> {
    let mut left = MAX_RESULT_VALUES;
    check_result_size(&table, MAX_RESULT_DEPTH, &mut left)?;
    match lua.from_value(table)? {
        serde_json::Value::Object(mut fields) => {
            fields
                .entry("despawn")
                .or_insert(serde_json::Value::Bool(true));
            Ok(fields)
        }
        other => Err(mlua::Error::RuntimeError(format!(
            "{call}: takes one table of fields (got {other})"
        ))),
    }
}

/// Takes `name` out of a call's fields as a finite vector, if it's there.
fn take_vec3(
    fields: &mut serde_json::Map<String, serde_json::Value>,
    name: &str,
    call: &str,
) -> mlua::Result<Option<glam::Vec3>> {
    let Some(value) = fields.remove(name) else {
        return Ok(None);
    };
    serde_json::from_value::<glam::Vec3>(value.clone())
        .ok()
        .filter(|v| v.is_finite())
        .map(Some)
        .ok_or_else(|| {
            mlua::Error::RuntimeError(format!(
                "{call}: {name} must be three finite numbers (got {value})"
            ))
        })
}

/// What's left of a call's fields as the component they're named after.
fn fluid_fields<T: serde::de::DeserializeOwned>(
    fields: serde_json::Map<String, serde_json::Value>,
    call: &str,
) -> mlua::Result<T> {
    serde_json::from_value(serde_json::Value::Object(fields))
        .map_err(|e| mlua::Error::RuntimeError(format!("{call}: {e}")))
}

/// Queues `event` for the `fluids` system, if the scene has one and the
/// fluid.
fn queue_fluid(
    resources: &mut Resources,
    fluid: &str,
    event: FluidEvent,
    call: &str,
) -> mlua::Result<()> {
    let fluids = resources.required::<Fluids>();
    if fluids.get(fluid).is_none() {
        let unknown = fluids.unknown(fluid);
        return Err(mlua::Error::RuntimeError(format!("{call}: {unknown}")));
    }
    let Some(queue) = resources.get_mut::<FluidEventQueue>() else {
        return Err(mlua::Error::RuntimeError(format!(
            "{call}: the scene has no fluids (add the \"fluids\" system)"
        )));
    };
    queue.0.push(event);
    Ok(())
}

/// A physics call's failure as the script's runtime error, its code first.
fn physics_error(context: &str, error: engine_physics::PhysicsError) -> mlua::Error {
    mlua::Error::RuntimeError(format!("{context}: [{}] {error}", error.code()))
}

/// Decodes a Lua-side entity id (an `Entity::to_bits()` `NonZeroU64`, passed
/// through Lua as an f64 — safe up to 2^53, far past any realistic entity
/// count here; see ADR-0012) back into a real `Entity`.
fn decode_entity_id(id: f64, context: &str) -> mlua::Result<hecs::Entity> {
    if id <= 0.0 || id.fract() != 0.0 || id > (1u64 << 53) as f64 {
        return Err(mlua::Error::RuntimeError(format!(
            "{context}: '{id}' is not a valid entity id"
        )));
    }
    hecs::Entity::from_bits(id as u64).ok_or_else(|| {
        mlua::Error::RuntimeError(format!("{context}: '{id}' is not a valid entity id"))
    })
}

/// Bundles what `ScriptHost::dispatch` needs from the caller's `Sim` into
/// one borrow, keeping the method's argument count sane.
pub struct DispatchCtx<'w, 'd, 'r, 'i, 'e> {
    pub world: &'w mut hecs::World,
    pub components: &'d ComponentRegistry,
    pub dumpers: &'d [ComponentDumper],
    pub rng: &'r mut EngineRng,
    pub input: &'i Input,
    /// Where `engine.play_sound()` queues its `SoundEvent`s (see
    /// ADR-0016) — the only reason `DispatchCtx` needs `Resources` access
    /// at all, since `audio_step` (a system, running before this tick's
    /// script dispatch) is what actually drains the queue.
    pub resources: &'e mut Resources,
    /// The tick being stepped, the same number its systems saw: 0 on the
    /// first (ADR-0073).
    pub tick: u64,
    pub dt: f32,
}

/// Lua source run once at sandbox init, with [`check_budget`] as its
/// argument. `dofile`/`loadfile` read files, `string.dump` makes bytecode,
/// `collectgarbage` tunes the collector for every script, and `__gc`
/// finalizers run where the instruction hook can't stop them: so they go.
/// `pcall` and its relatives catch the budget's own error, so each checks
/// the budget again on the way out (`xpcall`'s handler runs after the
/// unwind, where the hook still counts). The string metatable is locked:
/// it reaches the `string` table every script's method calls use.
const HARDEN_BASE_LIBRARY: &str = r##"
local check = ...
dofile = nil
loadfile = nil
collectgarbage = nil
string.dump = nil
getmetatable("").__metatable = false

local raw_pcall, raw_setmetatable = pcall, setmetatable
local raw_resume, raw_close = coroutine.resume, coroutine.close
local function checked(...)
  check()
  return ...
end
pcall = function(...) return checked(raw_pcall(...)) end
xpcall = function(f, handler, ...)
  local function handle(ok, ...)
    if ok then return true, ... end
    return false, handler((...))
  end
  return handle(pcall(f, ...))
end
coroutine.resume = function(...) return checked(raw_resume(...)) end
coroutine.close = function(...) return checked(raw_close(...)) end
setmetatable = function(t, metatable)
  if type(metatable) == "table" and rawget(metatable, "__gc") ~= nil then
    error("__gc metamethods are disabled", 2)
  end
  return raw_setmetatable(t, metatable)
end

-- `pairs` and `next` in a fixed order (ADR-0073): Lua's own order follows
-- string hashes seeded per VM from the clock and addresses, so it differs
-- between runs. Numbers ascending, then strings by bytes, then false, true.
local raw_next, raw_pairs, raw_type, raw_rawget = next, pairs, type, rawget
local raw_sort, raw_error = table.sort, error
local function sorted_keys(t)
  -- Usually every key is a number or every key a string: one sort.
  local keys, n, numbers, strings, others = {}, 0, 0, 0, nil
  local key = raw_next(t)
  while key ~= nil do
    local kind = raw_type(key)
    if kind == "number" then
      numbers = numbers + 1
    elseif kind == "string" then
      strings = strings + 1
    elseif kind == "boolean" then
      others = others or {}
      others[key] = true
    else
      raw_error("pairs/next over a table with a " .. kind .. " key: its order differs "
        .. "between runs, so key the table by numbers or strings", 3)
    end
    if kind ~= "boolean" then
      n = n + 1
      keys[n] = key
    end
    key = raw_next(t, key)
  end
  if numbers > 0 and strings > 0 then
    local numbered, stringed = {}, {}
    for i = 1, n do
      local k = keys[i]
      if raw_type(k) == "number" then numbered[#numbered + 1] = k else stringed[#stringed + 1] = k end
    end
    raw_sort(numbered)
    raw_sort(stringed)
    for i = 1, strings do numbered[numbers + i] = stringed[i] end
    keys = numbered
  elseif n > 1 then
    raw_sort(keys)
  end
  if others then
    if others[false] then n = n + 1; keys[n] = false end
    if others[true] then n = n + 1; keys[n] = true end
  end
  return keys
end
pairs = function(t)
  local f, s, c = raw_pairs(t)
  -- A __pairs metamethod keeps its own order; a non-table fails as usual.
  if f ~= raw_next or raw_type(s) ~= "table" then return f, s, c end
  local keys, i = sorted_keys(s), 0
  return function(tbl)
    while true do
      i = i + 1
      local key = keys[i]
      if key == nil then return nil end
      local value = raw_rawget(tbl, key)
      if value ~= nil then return key, value end
    end
  end, s, nil
end
-- `next` called directly keeps each table's sorted keys (and each key's
-- place in them) from the call that began its traversal, `next(t, nil)`.
local traversals = raw_setmetatable({}, { __mode = "k" })
next = function(t, k)
  if raw_type(t) ~= "table" or raw_next(t) == nil then return raw_next(t, k) end
  local traversal = k ~= nil and traversals[t]
  local i = traversal and traversal.place[k]
  if k == nil or not i then
    local keys = sorted_keys(t)
    local place = {}
    for j = 1, #keys do place[keys[j]] = j end
    traversal = { keys = keys, place = place }
    traversals[t] = traversal
    if k == nil then i = 0 else i = place[k] end
    if not i then raw_error("invalid key to 'next'", 2) end
  end
  local keys = traversal.keys
  while true do
    i = i + 1
    local key = keys[i]
    if key == nil then return nil end
    local value = raw_rawget(t, key)
    if value ~= nil then return key, value end
  end
end
"##;

/// Lua source returning the function that builds one script's `_ENV`
/// (ADR-0012). Reads fall through, live, to the real globals; writes stay
/// on the environment, `_G` included. Each environment gets its own copy
/// of the library tables, so `math.floor = ...` changes only its own, and
/// its own `load`, whose chunks default to that environment (the real one
/// has none). `load` takes text only: a binary chunk runs unverified
/// bytecode, which can crash the VM.
const NEW_ENVIRONMENT: &str = r##"
local check = ...
local globals, raw_load = _G, load
load = nil
local function checked(...)
  check()
  return ...
end
return function()
  local env = {}
  env._G = env
  for _, name in ipairs({ "coroutine", "math", "string", "table", "utf8" }) do
    local copy = {}
    for key, value in pairs(globals[name]) do copy[key] = value end
    env[name] = copy
  end
  env.load = function(chunk, chunkname, _, ...)
    if select("#", ...) > 0 then
      return checked(raw_load(chunk, chunkname, "t", ...))
    end
    return checked(raw_load(chunk, chunkname, "t", env))
  end
  return setmetatable(env, { __index = globals, __metatable = false })
end
"##;

/// Fails once `used` instructions have spent the budget.
fn check_budget(used: u64) -> mlua::Result<()> {
    if used < INSTRUCTION_BUDGET {
        return Ok(());
    }
    Err(mlua::Error::RuntimeError(format!(
        "ran past its budget of {INSTRUCTION_BUDGET} instructions"
    )))
}

/// Whether `error` is, or wraps, a failed allocation.
fn is_memory_error(error: &mlua::Error) -> bool {
    match error {
        mlua::Error::MemoryError(_) => true,
        mlua::Error::CallbackError { cause, .. } => is_memory_error(cause),
        mlua::Error::WithContext { cause, .. } => is_memory_error(cause),
        _ => false,
    }
}

/// Applies [`HARDEN_BASE_LIBRARY`], sends `print` to stderr (stdout carries
/// `--format json` output and the MCP server's JSON-RPC stream, which a
/// script's `print` would corrupt), and returns [`NEW_ENVIRONMENT`]'s
/// function.
fn harden_base_library(lua: &Lua, used: &Arc<AtomicU64>) -> mlua::Result<mlua::Function> {
    let counter = used.clone();
    let check = lua.create_function(move |_, ()| check_budget(counter.load(Ordering::Relaxed)))?;
    lua.load(HARDEN_BASE_LIBRARY)
        .set_name("<sandbox init>")
        .call::<()>(check.clone())?;
    let tostring: mlua::Function = lua.globals().get("tostring")?;
    let print = lua.create_function(move |_, args: mlua::Variadic<mlua::Value>| {
        let parts = args
            .into_iter()
            .map(|value| tostring.call::<String>(value))
            .collect::<mlua::Result<Vec<String>>>()?;
        eprintln!("{}", parts.join("\t"));
        Ok(())
    })?;
    lua.globals().set("print", print)?;
    lua.load(NEW_ENVIRONMENT)
        .set_name("<sandbox init>")
        .call(check)
}

fn disable_ambient_randomness(lua: &Lua) -> Result<(), ScriptError> {
    let math: mlua::Table = lua
        .globals()
        .get("math")
        .map_err(|e| ScriptError::LoadFailed {
            path: "<sandbox init>".to_string(),
            source: e,
        })?;
    let deny = lua
        .create_function(|_, _: mlua::Variadic<mlua::Value>| -> mlua::Result<()> {
            Err(mlua::Error::RuntimeError(NO_RANDOM_MESSAGE.to_string()))
        })
        .map_err(|e| ScriptError::LoadFailed {
            path: "<sandbox init>".to_string(),
            source: e,
        })?;
    math.set("random", deny.clone())
        .and_then(|_| math.set("randomseed", deny))
        .map_err(|e| ScriptError::LoadFailed {
            path: "<sandbox init>".to_string(),
            source: e,
        })
}
