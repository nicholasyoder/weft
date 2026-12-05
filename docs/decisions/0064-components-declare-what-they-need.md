# ADR-0064: Components declare what they need, and a scene missing it fails to load

- **Status**: accepted
- **Date**: 2026-12-05

## Context

Alley M3's yard walls were collider-only parts in world coordinates, in a prefab whose instance had no `Transform` (*alley P51*). Nothing in the instance, the prefab or the parts wrote one, so the expanded entities had a `RigidBody` and a `Collider` but no `Transform`. `physics_step` registers `(RigidBody, Collider, Transform)` and skips anything else, so the walls never existed in physics: the player walked through them, and nothing said why. The game fixed its scene (the instance got `components.Transform = { position = [0, 0, 0] }`); the engine hole stayed.

The rule it breaks is AGENTS.md's first: a request that can't be satisfied fails loudly, and no command silently no-ops on bad input. An audit of every system that reads a component set found the same shape everywhere. Each queries for the whole set and quietly passes over an entity that has only part of it:

| has | without | what happened |
|---|---|---|
| `RigidBody`, `Collider` | `Transform` | not in physics (P51) |
| `RigidBody` | `Collider`, or the reverse | not in physics |
| `MeshRef` | `Transform` or `Material` | never drawn |
| `Camera` | `Transform` | `RENDER_NO_CAMERA` / `AUDIO_NO_LISTENER`, which mislead |
| `Light`, `LightProbe`, `ParticleEmitter` | `Transform` | not lit, not captured, not drawn |
| `FirstPerson` | `Transform`, `RigidBody`, `Collider` | never moves |
| `FirstPersonCamera` | `Transform`, `Camera` | never follows |
| `Animator` | `MeshRef` | animates nothing |
| `AudioSpatial` | `Transform` | already loud: `AUDIO_SPATIAL_WITHOUT_TRANSFORM` at the tick |

The audit found real cases, not only the yard: a test fixture's directional moon (`kit_alley.toml`) had never lit its scene, because a `Light` without a `Transform` is dropped and the renderer then synthesizes its fallback light; and a render test's cube with no `Material` had never been drawn. Both passed for months.

The fix could go two ways, and the roadmap item named both: a structured error, or an instance placed without a `Transform` getting the identity.

## Decision

**A component declares the companions it does nothing without, and a scene entity that has it without them fails to load with `SCENE_MISSING_COMPONENT`. Nothing is defaulted. Physics also checks at every step, for entities built in Rust, with `PHYSICS_BODY_INCOMPLETE`.**

### Declared in the registry, checked at load

`ComponentRegistry::require(component, needs)` records that an entity with `component` must also have every one of `needs`. `engine_scene::load` checks each expanded entity after its components have deserialized (a bad value is still reported first, as `SCENE_COMPONENT_ERROR`), by name, before anything is spawned:

```json
{"code": "SCENE_MISSING_COMPONENT",
 "message": "scene '...': entity 'yard_solids/west' (prefab 'yard_solids') has RigidBody but no Transform: RigidBody needs Transform (give the instance or the prefab a Transform; `components.Transform = {}` places it at the origin)",
 "context": {"path": "...", "entity": "yard_solids/west", "prefab": "yard_solids", "component": "RigidBody", "missing": ["Transform"]}}
```

`entity` is the scene name (`inspect`'s `SceneName`), `prefab` the innermost prefab for an expanded entity, `missing` every absent companion in declaration order. The first component in declaration order that's short is the one reported. The placement hint is only added for a prefab's entity missing its `Transform`, the P51 case.

The engine's built-ins (`engine_cli::registry::components()`):

| component | needs |
|---|---|
| `RigidBody` | `Transform`, `Collider` |
| `Collider` | `Transform`, `RigidBody` |
| `MeshRef` | `Transform`, `Material` |
| `Camera`, `Light`, `LightProbe`, `ParticleEmitter`, `AudioSpatial` | `Transform` |
| `Animator` | `MeshRef` |
| `FirstPerson` | `Transform`, `RigidBody`, `Collider` |
| `FirstPersonCamera` | `Transform`, `Camera` |

Complete on their own: `Transform`, `Material` (a prefab's shared components reach its collider-only parts too), `AudioSource` (an unplaced loop), `Text`, `Script`. A game declares its own the same way; the alley does for `ErrandKey` and `Door` (`Transform`), `ErrandPrompt` (`Text`) and `Rat` (`Transform`, `Animator`).

Why at load, in the registry: every command (`inspect`, `test`, `run`, `render`, `mix`, `package`, `play`, and the MCP tools) fails the same way before tick 0, the error names the entity by the name the author wrote, and one table, next to the registrations, says what each component needs. A check in each system would fire only in the command that runs it (a mesh without a `Material` would load fine in `inspect` and fail only in `render`), and would name the entity by its hecs id, since `SceneName` is private to `engine-scene` (scene format backlog, *campsite P8*).

### Physics checks every step too

`physics_step` checks, before registering anything, every entity with a `RigidBody` or a `Collider`, and every registered body's entity, for all three. The first in id order that's short fails the tick with `PHYSICS_BODY_INCOMPLETE` (`entity 0v3 has RigidBody but no Collider: a physics body needs RigidBody, Collider and Transform`), with the usual `{system, tick}` context. A scene never gets here; this catches an entity spawned in Rust, or a registered body whose entity lost its `Transform` or `Collider` (its write-back and its following of the `Transform` used to skip it silently, freezing it in rapier). Physics is where P51 was, and its entities are the ones games build at runtime (a key's sensor, a door). The renderer, the audio system and the controller keep their scene-load checks only; see Revisit.

### No identity default

An instance placed without a `Transform` doesn't get the identity:

- **One rule for every entity.** Defaulting only prefab instances leaves a plain `[[entity]]` with a `MeshRef` and no `Transform` skipped; defaulting every entity that needs a `Transform` means a component appears in `inspect` that no file wrote, and the dump stops being the scene. `Material`, `Collider` and `RigidBody` have no sensible default at all, so the error is needed anyway, and an identity `Transform` would be the one special case in it.
- **A forgotten placement is more common than a meant origin.** Both P51 and the import test meant the origin, but they're the cases where everything was in world coordinates. A kit module or an imported prefab placed without its `Transform` would pile up at the origin, and the error says what to add, in one line.
- **Prefab composition stays as ADR-0035 has it**: a `Transform` exists when some layer writes one. `engine import --prefab` already says to place the prefab with a `Transform`.

## Alternatives considered

- **`PHYSICS_BODY_WITHOUT_TRANSFORM` only**, in `physics_step`. Fixes P51 and nothing else in the table, fires only where physics runs, names the entity by id, and gives each system its own code for the same mistake.
- **Identity for an instance's missing `Transform`**: see above.
- **Hecs-level required components** (Bevy's `#[require]`, which inserts defaults). Inserting defaults is the identity option again, and hecs has no hook for it.
- **A check per system, at the tick** for everything in the table. Fires only in the command that runs the system (a `MeshRef` without a `Material` only in `render`), names entities by id, and adds a query per system per frame. Kept for physics only, as the backstop for Rust-built bodies.
- **Treating a `Collider` without a `RigidBody` as fixed**, as rapier allows and some engines do. Fails loudly is simpler than a second way to make a fixed body, and every scene and test already writes the `RigidBody`.
- **A directional `Light` not needing a `Transform`** (its direction is a field). Then the table needs a rule per light kind, by value; a point or spot light would still need one. `components.Transform = {}` on a sun is one line, and every light in both games already had one.

## Consequences

- New codes: `SCENE_MISSING_COMPONENT` (`context.entity`, `prefab`, `component`, `missing`) and `PHYSICS_BODY_INCOMPLETE`. `AUDIO_SPATIAL_WITHOUT_TRANSFORM` remains for Rust-built entities; a scene now fails at load instead.
- Behaviour change for scenes that relied on the skip: none in the games (the alley, the campsite and the sandbox load unchanged). Fixed in tests: `kit_alley.toml`'s moon gained a `Transform` (so it now lights that fixture; no golden renders it), the many-lights render scene's cube gained a `Material`, and the package and import tests' prefab instances gained a `Transform`.
- Tests: `crates/engine-cli/tests/missing_components.rs` (the yard as it was fails, naming `yard_solids/west`, its prefab and the hint; placed at the origin it loads; each built-in names what it's missing; a bad value is reported first; complete components still load). `engine-physics` unit tests: each of the three missing from a Rust-built body, and a registered body losing its `Transform` or both its `RigidBody` and `Collider`. `engine-scene` unit test: declaration order and merged repeats.
- A Lua script's returned components are inserted on its own entity without this check, and a Rust system can still remove a `Material`; neither is checked outside physics.

## Revisit when

- A game builds meshes, lights or cameras at runtime in Rust and loses one silently: the same table, checked per system or once per tick from the registry.
- `SceneName` becomes public (scene format backlog): runtime errors can name entities the way load errors do.
- A component needs a companion that depends on its value (a point light needing a `Transform` and a directional one not): a value-level check in the component's own validation.
- A parent-child transform hierarchy lands (assets backlog): a child's `Transform` may become optional relative to its parent.
