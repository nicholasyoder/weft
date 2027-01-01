//! Spawning prefabs while the sim runs (ADR-0120): the loaded scene's
//! library, kept as a resource, and the prefabs it says may be spawned.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use engine_core::{Fluids, Grounded, Resources, SceneName, Transform};

use crate::error::{PrefabUser, SceneError};
use crate::format::EntityDef;
use crate::ground::{settle, Grids};
use crate::prefab::{Expanded, Library};
use crate::registry::ComponentRegistry;

/// A scene's prefabs at run time (ADR-0120), a resource [`crate::load`]
/// puts in every sim. [`spawn_prefab`] spawns from it.
pub struct Prefabs {
    /// The scene's, for errors.
    path: String,
    library: Library,
    components: ComponentRegistry,
    /// What the scene's `spawnable` lists, sorted, each once.
    spawnable: Vec<String>,
    /// One of each of `spawnable`, at the origin.
    samples: hecs::World,
    /// How many instances were given a name so far.
    named: Cell<u64>,
    /// The terrains `Grounded` instances have settled on.
    grids: RefCell<Grids>,
}

/// What [`spawn_prefab`] spawned: an entity for each of the prefab's parts
/// (a nested prefab's too), or one for a prefab without parts. Each
/// has its own `Transform`, as a scene's do: what moves one moves only it and
/// its children, the parts with a `ChildOf` naming it (ADR-0125).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrefabInstance {
    /// The instance's name: the entities' `SceneName`s are this, or
    /// `<name>/<part>`.
    pub name: String,
    entities: Vec<hecs::Entity>,
    /// Each entity's part path, `""` for a prefab without parts.
    parts: Vec<String>,
}

impl PrefabInstance {
    /// Every entity, in the order the prefab's parts are written.
    pub fn entities(&self) -> &[hecs::Entity] {
        &self.entities
    }

    /// The one entity of a prefab without parts, or the first part's.
    pub fn first(&self) -> hecs::Entity {
        self.entities[0]
    }

    /// The entity of the part at `path`: `"head"`, or `"arm/hand"` through
    /// a nested prefab. `None` if the prefab has no such part.
    pub fn part(&self, path: &str) -> Option<hecs::Entity> {
        let at = self.parts.iter().position(|p| p == path)?;
        Some(self.entities[at])
    }

    /// Every part's path with its entity, in order.
    pub fn parts(&self) -> impl Iterator<Item = (&str, hecs::Entity)> {
        let paths = self.parts.iter().map(String::as_str);
        paths.zip(self.entities.iter().copied())
    }

    /// Despawns what's left of it.
    pub fn despawn(&self, world: &mut hecs::World) {
        for &entity in &self.entities {
            let _ = world.despawn(entity);
        }
    }
}

impl Prefabs {
    /// Checks that every prefab in `spawnable` exists and that one of each
    /// loads, so a spawn that would fail for what the file says fails the
    /// scene instead.
    pub(crate) fn new(
        path: String,
        library: Library,
        components: &ComponentRegistry,
        fluids: &Fluids,
        mut spawnable: Vec<String>,
    ) -> Result<Self, SceneError> {
        spawnable.sort();
        spawnable.dedup();
        let mut prefabs = Self {
            path,
            library,
            components: components.clone(),
            spawnable,
            samples: hecs::World::new(),
            named: Cell::new(0),
            grids: RefCell::default(),
        };
        let mut samples = hecs::World::new();
        for prefab in &prefabs.spawnable {
            let at = &Transform::default();
            for expanded in prefabs.expand(prefab, prefab, at, PrefabUser::Spawnable)? {
                let mut entity =
                    crate::build(&prefabs.path, &prefabs.components, fluids, expanded)?;
                samples.spawn(entity.build());
            }
        }
        crate::place_children(&mut samples, &prefabs.path)?;
        prefabs.samples = samples;
        Ok(prefabs)
    }

    /// The prefabs that can be spawned: the scene's `spawnable`, sorted.
    pub fn spawnable(&self) -> &[String] {
        &self.spawnable
    }

    /// One of each spawnable prefab at the origin, named after the prefab,
    /// in a world of their own that never runs. For what has to know
    /// beforehand what a spawn may bring: the scripts to load, the assets
    /// to package.
    pub fn samples(&self) -> &hecs::World {
        &self.samples
    }

    fn expand(
        &self,
        prefab: &str,
        name: &str,
        at: &Transform,
        used_by: PrefabUser,
    ) -> Result<Vec<Expanded>, SceneError> {
        let at = toml::Value::try_from(at).expect("a Transform is a table");
        let instance = EntityDef {
            name: name.to_string(),
            prefab: Some(prefab.to_string()),
            components: BTreeMap::from([("Transform".to_string(), at)]),
            parts: BTreeMap::new(),
        };
        self.library
            .expand(&self.path, &instance)
            .map_err(|e| match e {
                SceneError::UnknownPrefab {
                    path,
                    prefab,
                    available,
                    ..
                } => SceneError::UnknownPrefab {
                    path,
                    used_by,
                    prefab,
                    available,
                },
                e => e,
            })
    }

    /// `given`, if no entity has it, or the next free `<prefab>_<n>`.
    fn name(
        &self,
        world: &hecs::World,
        prefab: &str,
        given: Option<&str>,
    ) -> Result<String, SceneError> {
        let taken = |name: &str| {
            world.query::<&SceneName>().iter().any(|(_, n)| {
                n.0.strip_prefix(name)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            })
        };
        match given {
            Some(name) if name.is_empty() || taken(name) => Err(SceneError::InvalidInstance {
                path: self.path.clone(),
                entity: name.to_string(),
                prefab: Some(prefab.to_string()),
                part: None,
                reason: if name.is_empty() {
                    "was spawned with an empty name".to_string()
                } else {
                    "was spawned with a name that's taken; components refer to entities by name, \
                     so each needs its own"
                        .to_string()
                },
            }),
            Some(name) => Ok(name.to_string()),
            None => loop {
                self.named.set(self.named.get() + 1);
                let name = format!("{prefab}_{}", self.named.get());
                if !taken(&name) {
                    return Ok(name);
                }
            },
        }
    }
}

/// Spawns the prefab `prefab` at `at` (ADR-0120), as an `[[entity]]` with
/// that `prefab` and `Transform` would be loaded: nested prefabs and all,
/// with the same checks. The scene must list it in its `spawnable`.
///
/// `name` is the instance's name, which no entity may have yet; without
/// one it's `<prefab>_<n>`. The entities' names follow from it as in a
/// scene (`<name>/<part>`), and the [`PrefabInstance`] finds them by part.
///
/// From a system: `spawn_prefab(args.world, args.resources, "grenade",
/// at, None)?`. Components can be added or changed right after, an
/// `InitialVelocity` say. Spawned before `physics` runs, its bodies move in
/// this tick, and after, from the next; until then `PhysicsState`'s calls
/// don't know them. A prefab with `Grounded` is settled on the terrain,
/// whose heights are read once and kept.
///
/// On failure nothing is spawned. The errors are a scene's (an entity's
/// name is the one it would have had), and `SCENE_PREFAB_NOT_SPAWNABLE`.
pub fn spawn_prefab(
    world: &mut hecs::World,
    resources: &Resources,
    prefab: &str,
    at: Transform,
    name: Option<&str>,
) -> Result<PrefabInstance, SceneError> {
    let Some(prefabs) = resources.get::<Prefabs>() else {
        return Err(SceneError::UnknownPrefab {
            path: "(none loaded)".to_string(),
            used_by: PrefabUser::Spawn,
            prefab: prefab.to_string(),
            available: Vec::new(),
        });
    };
    if prefabs.library.contains(prefab) && !prefabs.spawnable.iter().any(|p| p == prefab) {
        return Err(SceneError::NotSpawnable {
            path: prefabs.path.clone(),
            prefab: prefab.to_string(),
            spawnable: prefabs.spawnable.clone(),
        });
    }
    let name = prefabs.name(world, prefab, name)?;
    let finite = at.position.is_finite() && at.scale.is_finite() && at.rotation.is_finite();
    if !finite || at.rotation.length_squared() < 1e-12 {
        return Err(SceneError::InvalidInstance {
            path: prefabs.path.clone(),
            entity: name,
            prefab: Some(prefab.to_string()),
            part: None,
            reason: format!(
                "was spawned at a Transform that isn't a place: position {}, rotation {}, scale {}",
                at.position, at.rotation, at.scale
            ),
        });
    }

    let fluids = resources.required::<Fluids>();
    let expanded = prefabs.expand(prefab, &name, &at, PrefabUser::Spawn)?;
    let mut parts = Vec::with_capacity(expanded.len());
    let mut built = Vec::with_capacity(expanded.len());
    for entity in expanded {
        let part = entity.name[name.len()..].trim_start_matches('/');
        parts.push(part.to_string());
        built.push(crate::build(
            &prefabs.path,
            &prefabs.components,
            fluids,
            entity,
        )?);
    }
    let instance = PrefabInstance {
        name,
        entities: built.iter_mut().map(|b| world.spawn(b.build())).collect(),
        parts,
    };
    if let Err(error) = crate::place_children(world, &prefabs.path) {
        instance.despawn(world);
        return Err(error);
    }
    let grounded = |&&e: &&hecs::Entity| world.satisfies::<&Grounded>(e).unwrap_or(false);
    let grounded: Vec<hecs::Entity> = instance.entities.iter().filter(grounded).copied().collect();
    if !grounded.is_empty() {
        let grids = &mut prefabs.grids.borrow_mut();
        let settled = settle(world, resources, &prefabs.path, Some(&grounded), grids);
        if let Err(error) = settled {
            instance.despawn(world);
            return Err(error);
        }
    }
    Ok(instance)
}
