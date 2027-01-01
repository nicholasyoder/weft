# ADR-0120: Prefabs spawned while the sim runs, from a list the scene gives

- **Status**: accepted
- **Date**: 2027-01-01
- **Extends**: [ADR-0035](0035-load-time-prefabs.md) and [ADR-0056](0056-nested-prefabs-and-library-includes.md)'s prefabs, and [ADR-0044](0044-self-packaging-game-binaries.md)'s packages

## Context

Prefabs were expanded at load and forgotten. A game that puts down a robot, a grenade or a wreck had to build each entity by hand in Rust, with every component's fields, and none of the loader's checks.

Packages had the same blind spot. `package` takes the assets the world names at tick 0, so what only appears later would be missing from the package and nowhere else.

## Decision

**`load` keeps the scene's prefab library** and component registry in a resource, `Prefabs`, and `engine_scene::spawn_prefab(world, resources, prefab, at, name)` spawns from it. It goes through the same expansion and the same checks as an `[[entity]]` with that `prefab` and `Transform`, so a spawned robot and a placed one are alike to the last component. All of it is built before any is spawned, so a failure leaves nothing behind. A `Grounded` prefab settles on the terrain, whose heights are kept after the first.

**The result is a `PrefabInstance`**: its name, its entities in order, and each by part path (`"arm/hand"`). Components the instance needs of its own, an `InitialVelocity` say, are added to those entities.

**Names are unique.** `PosedBy` and its like refer to entities by name, so a name already taken is an error, and without one the instance is `<prefab>_<n>`. `engine_core::entity_named` finds an entity by its name.

**The scene lists what may be spawned**, `spawnable = ["robot", "grenade"]`, and spawning anything else is `SCENE_PREFAB_NOT_SPAWNABLE`. The list is what makes the rest possible:

- One of each is built when the scene loads, so a mistake in a prefab fails the load and not the first throw.
- Their scripts are loaded with the scene's.
- `package` takes their assets and scripts, and a missing one is reported like any other.

Since an unlisted prefab can't be spawned in development either, a package never lacks what a game spawned while it was written.

## Alternatives considered

- **Every prefab of every library is spawnable.** No list to keep, but a scene that places ten modules of a kit would package all two hundred, and fail on those whose assets were never fetched.
- **Warning about an unlisted prefab.** It would work until the game was packaged.
- **A spawn queue, carried out at the end of the tick.** The caller couldn't have the entities back, and systems already change the world directly.
- **Overrides as an argument**, as an instance in a scene has. Changing the components afterwards does it, in types rather than TOML.
- **A parent entity the parts follow.** Nothing in the engine has parents. A robot's parts are moved by what moves them in a scene: joints (`AttachedTo`), or a system.

## Consequences

- A name written inside a prefab is still a whole one. A spawned `ThirdPerson.model` or `MovedBy` has to be set after spawning, or the instance given the name the prefab expects. An `AttachedTo` that leaves out its animator finds its own.
- A scene with a long `spawnable` list builds each once more at load.
- Assets that game code names without any prefab or component still aren't packaged.
- Scripts can't spawn. They can despawn.

## Revisit when

- A script needs to spawn.
- Names inside prefabs get in the way: a form for "this instance's part".
- Spawning is frequent enough to show in a tick: the built components could be kept and cloned.
