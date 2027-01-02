pub mod error;
mod format;
mod ground;
mod prefab;
pub mod registry;
mod spawn;

use std::path::{Path, PathBuf};

use engine_core::inspect::ComponentDumper;
use engine_core::sim::Sim;

/// How the loader resolves `prefab_files` entries (ADR-0056): lexically,
/// `.` dropped and `..` folded, without touching the filesystem. Exposed so
/// packaging compares paths the same way.
use engine_core::SceneName;
pub use error::{PrefabUser, SceneError};
pub use ground::settle_on_ground;
pub use prefab::normalize as normalize_path;
pub use registry::{ComponentLoader, ComponentRegistry, SystemRegistry};
pub use spawn::{spawn_prefab, PrefabInstance, Prefabs};

fn dump_scene_name(e: &hecs::EntityRef) -> Option<(&'static str, serde_json::Value)> {
    e.get::<&SceneName>()
        .map(|n| ("SceneName", serde_json::Value::String(n.0.clone())))
}

/// Every entity expanded from a prefab (ADR-0035) carries the prefab's
/// name, dumped as `ScenePrefab`, so `engine inspect` shows which entities
/// share a definition (and where to edit them all at once).
struct ScenePrefab(String);

fn dump_scene_prefab(e: &hecs::EntityRef) -> Option<(&'static str, serde_json::Value)> {
    e.get::<&ScenePrefab>()
        .map(|p| ("ScenePrefab", serde_json::Value::String(p.0.clone())))
}

/// One expanded entity as its components, all of them loaded and checked:
/// what loading a scene and spawning a prefab (ADR-0120) share.
pub(crate) fn build(
    path_str: &str,
    components: &ComponentRegistry,
    fluids: &engine_core::Fluids,
    entity: prefab::Expanded,
) -> Result<hecs::EntityBuilder, SceneError> {
    let mut builder = hecs::EntityBuilder::new();
    builder.add(SceneName(entity.name.clone()));
    if let Some(prefab) = &entity.prefab {
        builder.add(ScenePrefab(prefab.clone()));
    }
    if let Some(anchor) = entity.anchor {
        builder.add(engine_core::GroundAnchor(anchor));
    }
    let names: Vec<String> = entity.components.keys().cloned().collect();
    for (component_name, json) in entity.components {
        let loader =
            components
                .loader(&component_name)
                .ok_or_else(|| SceneError::UnknownComponent {
                    path: path_str.to_string(),
                    entity: entity.name.clone(),
                    prefab: entity.prefab.clone(),
                    component: component_name.clone(),
                })?;
        loader(json, &mut builder).map_err(|e| SceneError::ComponentDeserializeFailed {
            path: path_str.to_string(),
            entity: entity.name.clone(),
            prefab: entity.prefab.clone(),
            component: component_name.clone(),
            source: e,
        })?;
    }
    // By name, after every component has loaded (so a bad value is
    // reported first): an entity missing a companion its components
    // need fails the load (ADR-0064), rather than being skipped by the
    // system that needed both.
    if let Some((component, missing)) =
        components.first_missing(|name| names.iter().any(|n| n == name))
    {
        return Err(SceneError::MissingComponent {
            path: path_str.to_string(),
            entity: entity.name.clone(),
            prefab: entity.prefab.clone(),
            component: component.to_string(),
            missing: missing.into_iter().map(String::from).collect(),
        });
    }
    // A component with one it can't be combined with (ADR-0078), after
    // what's missing, by name.
    if let Some((component, conflicts)) =
        components.first_conflict_in(|name| names.iter().any(|n| n == name), &builder)
    {
        return Err(SceneError::ComponentConflict {
            path: path_str.to_string(),
            entity: entity.name.clone(),
            prefab: entity.prefab.clone(),
            component: component.to_string(),
            conflicts: conflicts.into_iter().map(String::from).collect(),
        });
    }
    // A fluid no profile describes (ADR-0110).
    let decal = builder.get::<&engine_core::Decal>();
    let burst = builder.get::<&engine_core::DropletBurst>();
    let volume = builder.get::<&engine_core::FluidVolume>();
    let stream = builder.get::<&engine_core::Stream>();
    let liquid = builder.get::<&engine_core::LiquidBox>();
    let named = [
        decal.map(|d| d.fluid.clone()),
        burst.map(|b| b.fluid.clone()),
        volume.map(|v| v.fluid.clone()),
        stream.map(|s| s.fluid.clone()),
        liquid.map(|l| l.fluid.clone()),
    ];
    if let Some(fluid) = named
        .into_iter()
        .flatten()
        .find(|name| fluids.get(name).is_none())
    {
        return Err(SceneError::UnknownFluid {
            path: path_str.to_string(),
            entity: entity.name.clone(),
            prefab: entity.prefab.clone(),
            available: fluids.names(),
            fluid,
        });
    }
    Ok(builder)
}

/// Puts every `ChildOf` entity on its parent (ADR-0125), as the scheduler
/// does in a tick.
pub(crate) fn place_children(world: &mut hecs::World, path_str: &str) -> Result<(), SceneError> {
    engine_core::place_children(world).map_err(|source| SceneError::Hierarchy {
        path: path_str.to_string(),
        source,
    })
}

const DEFAULT_DT: f32 = 1.0 / 60.0;

/// Parses the scene file at `path`, spawns its entities (in file order,
/// prefab instances expanded in place, ADR-0035) and attaches its systems
/// into a fresh `Sim` seeded with `seed`, and returns the dumper list
/// `engine_core::inspect::sim_to_json` needs to render it.
pub fn load(
    path: &Path,
    seed: u64,
    components: &ComponentRegistry,
    systems: &SystemRegistry,
) -> Result<(Sim, Vec<ComponentDumper>), SceneError> {
    load_with_files(path, seed, components, systems).map(|(sim, dumpers, _)| (sim, dumpers))
}

/// Like [`load`], but also returns the prefab files the scene read, as
/// resolved paths, so `engine run --watch` can rerun on edits to them too.
/// That's every library the scene reached, through other libraries' own
/// `prefab_files` too (ADR-0056), once each, in the order they were first
/// read.
pub fn load_with_files(
    path: &Path,
    seed: u64,
    components: &ComponentRegistry,
    systems: &SystemRegistry,
) -> Result<(Sim, Vec<ComponentDumper>, Vec<PathBuf>), SceneError> {
    let mut files = Vec::new();
    let (sim, dumpers) = load_reaching(path, seed, components, systems, &mut files)?;
    Ok((sim, dumpers, files))
}

/// Like [`load_with_files`], but the prefab files go into `reached`, and
/// they do even when the load fails: every library the scene reached
/// before the failure, the one that failed to read or parse included. So
/// `engine run --watch` watches a broken library, or one not written yet,
/// and reruns when it's fixed.
pub fn load_reaching(
    path: &Path,
    seed: u64,
    components: &ComponentRegistry,
    systems: &SystemRegistry,
    reached: &mut Vec<PathBuf>,
) -> Result<(Sim, Vec<ComponentDumper>), SceneError> {
    let path_str = path.display().to_string();
    let text = std::fs::read_to_string(path).map_err(|e| SceneError::ReadFailed {
        path: path_str.clone(),
        source: e,
    })?;
    let mut scene: format::SceneDef =
        toml::from_str(&text).map_err(|e| SceneError::ParseFailed {
            path: path_str.clone(),
            source: e,
        })?;

    // Expanded up front, before anything is spawned: a prefab error fails
    // the load the same way a bad component does, with no partial world.
    let library = prefab::Library::gather(path, &path_str, &mut scene, reached)?;
    let mut entities = Vec::with_capacity(scene.entities.len());
    for entity in &scene.entities {
        entities.extend(library.expand(&path_str, entity)?);
    }

    let mut sim = Sim::new(seed, scene.meta.dt.unwrap_or(DEFAULT_DT));
    sim.resources.insert(engine_core::AudioSettings {
        master: scene.audio.master,
        music: scene.audio.music,
        sfx: scene.audio.sfx,
        ambience: scene.audio.ambience,
        muffled: scene.audio.muffled,
        muffled_cutoff: scene.audio.muffled_cutoff,
        muffled_volume: scene.audio.muffled_volume,
        reverb: scene.audio.reverb,
        reverb_room: scene.audio.reverb_room,
        reverb_damping: scene.audio.reverb_damping,
    });
    sim.resources.insert(engine_core::EnvironmentSettings {
        sky_color: scene.environment.sky_color,
        ground_color: scene.environment.ground_color,
        intensity: scene.environment.intensity,
        map: scene.environment.map,
        map_intensity: scene.environment.map_intensity,
        map_rotation: scene.environment.map_rotation,
        map_lighting_clamp: scene.environment.map_lighting_clamp,
        map_b: scene.environment.map_b,
        map_b_intensity: scene.environment.map_b_intensity,
        map_b_rotation: scene.environment.map_b_rotation,
        map_b_lighting_clamp: scene.environment.map_b_lighting_clamp,
        map_blend: scene.environment.map_blend,
        sun_disc_size: scene.environment.sun_disc_size,
        sun_disc_intensity: scene.environment.sun_disc_intensity,
        ground_albedo: scene.environment.ground_albedo,
        haze: scene.environment.haze,
        wind: scene.environment.wind,
        ambient_occlusion: scene.environment.ambient_occlusion,
    });
    let mut fluids = engine_core::Fluids::default();
    for (name, fields) in &scene.fluids {
        let defined = serde_json::to_value(fields)
            .map_err(|e| e.to_string())
            .and_then(|fields| fluids.define(name, &fields));
        defined.map_err(|reason| SceneError::InvalidFluid {
            path: path_str.clone(),
            fluid: name.clone(),
            reason,
        })?;
    }

    for entity in entities {
        let mut builder = build(&path_str, components, &fluids, entity)?;
        sim.world.spawn(builder.build());
    }
    place_children(&mut sim.world, &path_str)?;
    let prefabs = Prefabs::new(
        path_str.clone(),
        library,
        components,
        &fluids,
        scene.spawnable,
    )?;
    sim.resources.insert(prefabs);
    sim.resources.insert(fluids);

    for system in &scene.systems {
        let f = systems
            .find(&system.name)
            .ok_or_else(|| SceneError::UnknownSystem {
                path: path_str.clone(),
                system: system.name.clone(),
            })?;
        sim.scheduler_mut().add_system(system.name.clone(), f);
        if let Some(hook) = systems.find_tick_start(&system.name) {
            sim.scheduler_mut()
                .add_tick_start(system.name.clone(), hook);
        }
    }

    let mut dumpers = vec![
        dump_scene_name as ComponentDumper,
        dump_scene_prefab as ComponentDumper,
    ];
    dumpers.extend(components.dumpers());
    Ok((sim, dumpers))
}
