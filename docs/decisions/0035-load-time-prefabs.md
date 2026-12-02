# ADR-0035: Prefabs, expanded into plain entities at scene load

- **Status**: accepted
- **Date**: 2026-12-01

## Context

A scene file describes every entity in full ([ADR-0003](0003-text-scene-format.md)). For scanned props that's a lot of text: every placement repeats a `MeshRef` (a mesh hash and a tangent hash), a `Material` (three texture hashes plus scalars), and a `RigidBody` + `Collider` sized from the mesh's bounds ([ADR-0034](0034-collider-offset-and-cylinder-shape.md)). A multi-part import (the crate is a lid, a body and a latch) is one entity per part, each with the same `Transform` ([ADR-0020](0020-multi-mesh-gltf-import.md)), so moving the crate means editing three blocks identically. The campsite scene was 310 lines for ten props, and campsite M2 re-places every one of them (pain point P6).

The goal: define an asset once (its mesh, material, collider, and parts) and place it with a name, a reference, and a `Transform`, plus overrides where one placement differs. It has to stay text, diffable, deterministic, visible in `inspect`, and loud on every mistake.

## Decision

**A prefab is a `[prefab.<name>]` table of components. An entity with `prefab = "<name>"` is an instance of it. Instances are expanded into ordinary entities when the scene loads, before anything is spawned.** Nothing after `engine_scene::load` knows prefabs exist: no runtime prefab component, no link from an entity back to its definition beyond a name in the dump.

```toml
prefab_files = ["props.toml"]          # libraries, relative to this scene file

[[entity]]
name = "barrel"
prefab = "barrel"
components.Transform = { position = [2.7, 0, -0.2] }

[[entity]]
name = "boulder_2"
prefab = "boulder"
components.Transform = { position = [4.5, 0, -4.5], scale = [6, 7, 6] }
components.Collider = { shape = { kind = "box", half_extents = [0.45, 0.5, 0.86] } }
```

```toml
# props.toml
[prefab.barrel.components.MeshRef]
mesh = { asset = "999d…" }
[prefab.barrel.components.Collider]
shape = { kind = "cylinder", half_height = 0.44, radius = 0.28 }
offset = [0.0, 0.44, 0.0]
# ...

[prefab.crate.components.Material]     # shared by every part
texture = "7c0f…"
[[prefab.crate.part]]
name = "lid"
[prefab.crate.part.components.MeshRef]
mesh = { asset = "80de…" }
[[prefab.crate.part]]
name = "body"
# ...
```

**Where prefabs live.** Either inline in the scene (`[prefab.<name>]`) or in library files listed in the scene's top-level `prefab_files`, resolved against the scene file's directory, so a scene and its library move together and the result doesn't depend on the working directory. A library file holds `[prefab.*]` tables and nothing else: no entities, no systems, and no `prefab_files` of its own. Libraries can't include each other, so there are no include cycles to detect. Any number of scenes can list the same library. A name defined twice anywhere (scene and file, two files, or one file listed twice) is an error, not a shadowing rule.

**Parts.** A prefab with only `components` expands to one entity, named after the instance. A prefab with `[[prefab.<name>.part]]`s expands to one entity per part, in the order the prefab lists them, named `<instance>/<part>`. Its top-level `components` are shared by every part, and a part's own fields win. Parts can't be prefab instances themselves, so there's no nesting and no recursion. Part names must be unique, non-empty, and free of `/`.

**Overrides.** An instance's `components` are layered over the prefab's, one component at a time and one field at a time: a field the instance sets replaces the prefab's value whole (a `shape` table is replaced, not merged key by key, so a box can't half-turn into a cylinder), fields it doesn't set keep the prefab's value, and a component the prefab doesn't have is added. Precedence, highest first: instance, per-part instance override, part, prefab-shared. On a multi-part instance, `[entity.parts.<part>.components.<C>]` overrides one part. An instance-level component other than `Transform` is an error there, because "the crate's `Collider`" doesn't say which part. There's no way to remove a prefab's component from one instance.

**`Transform` composes; it doesn't merge.** The instance's `Transform` is the placement, applied to the prefab's shared `Transform` (if any), applied to the part's (if any): `position = P + R·(S∘p)`, `rotation = R·r`, `scale = S∘s`. A placement whose `Transform` would shear (a non-uniform instance scale over a rotated part) can't be represented by translation-rotation-scale, and fails. When only one layer has a `Transform` it's passed through as written, so an instance of a prefab without one loads byte-identically to writing the entity out by hand. Every other component is opaque data to the loader: it merges JSON fields, then the registry's loader deserializes the result exactly as before.

**Identity, order, and determinism.** Expansion is a pure function of the scene and library text. Entities spawn in file order, each instance's parts in place, so hecs ids stay spawn-order-derived as before. `SceneName` is the instance name, or `<instance>/<part>`. Every expanded entity also carries an engine-owned `ScenePrefab` (the prefab's name) in the dump, next to `SceneName`, so `inspect` shows which entities share a definition and where to edit them all. Plain entities don't get it, so scenes without prefabs dump exactly as before.

**Errors.** All at load, before any entity spawns, each with `context.path` (the scene):

| Code | When | Context |
|---|---|---|
| `SCENE_UNKNOWN_PREFAB` | `prefab` names nothing | `entity`, `prefab`, `available` |
| `SCENE_DUPLICATE_PREFAB` | a name is defined twice | `prefab`, `defined_in` (both places) |
| `SCENE_PREFAB_READ_ERROR` / `SCENE_PREFAB_PARSE_ERROR` | a library file is missing or malformed, including any non-prefab key in it | `prefab_file` |
| `SCENE_PREFAB_ERROR` | a definition that can't expand: no components and no parts, or bad part names. Checked for every prefab, used or not | `prefab` |
| `SCENE_PREFAB_INSTANCE_ERROR` | an instance that can't expand: a non-`Transform` override on a multi-part instance, an unknown part, a part `Transform` override, `parts` with no prefab or on a part-less prefab, a shearing placement | `entity`, `prefab`, `part` |

A component error on an expanded entity (`SCENE_COMPONENT_ERROR`, `SCENE_UNKNOWN_COMPONENT`) now also carries `context.prefab`, and its message says `entity 'barrel' (prefab 'barrel')`, since the bad value may be in the library rather than the scene. `[[entity]]`, `[prefab.*]`, parts, `[meta]`, `[audio]` and the scene's top level now deny unknown keys, so `prefabs = "barrel"` or `[prefab.p.component.X]` fails as `SCENE_PARSE_ERROR` instead of spawning an empty entity or a prefab with nothing in it.

**Watch.** `engine_scene::load_with_files` returns the library files a scene read, and `engine run --watch` adds them to its watch set next to the scene and its Lua scripts, so an edit to a library reruns the scene. A broken library edit is reported as a structured event, like a broken script, and the process keeps watching.

## Alternatives considered

- **Runtime prefabs (a prefab-link component, instances that follow later edits to the definition).** That's a live editor's need. Weft reruns from text, so an edited library is picked up on the next load anyway (`--watch` does exactly that). A runtime link would need its own rules for spawning, overriding and despawning, and every system would see a second kind of entity. Rejected.
- **Library paths relative to the working directory**, as `Script.path` is today. Simpler to explain alongside scripts, but `cargo run -p campsite` resolves paths from the repo root while a test resolves them from its crate, and a scene would only load from one of them. Relative to the scene file is how includes work almost everywhere.
- **Nested prefabs (a part, or a prefab, that is an instance of another prefab), and libraries that include libraries.** A tent kit of stakes and a canvas would want them. Both need cycle detection and naming rules for deep part paths. Nothing in the campsite needs it, and a flat model (one level of parts) covers every multi-part import. Rejected until a real kit needs it.
- **Deep (recursive) merge of overrides.** It would let an instance change only a cylinder's `radius`. But a recursive merge of `{kind = "box", half_extents}` with `{kind = "cylinder", radius}` produces a shape that's neither, and the merge rule would then depend on each component's shape. Replacing a field whole is one rule for every component.
- **Instance-level overrides applying to every part of a multi-part instance.** Convenient for tinting a whole crate, but a `Collider` override would silently add three colliders. Making the author name the part is louder and costs one table header per part.
- **A parent/child hierarchy, with a multi-part prefab as one parent entity.** That's the asset-backlog hierarchy item. It changes rendering, physics and every `Transform` reader. Load-time composition gives the same placement for static props with none of that, and parts stay ordinary sibling entities, which is what ADR-0020 already produces.
- **A different instance naming scheme** (keeping `crate_0`/`crate_1`/`crate_2`, or `crate.lid`). Index suffixes say nothing about which part is which, and `.` reads like a field path. `/` can't appear in a part name, so `<instance>/<part>` is unambiguous.
- **No `ScenePrefab` in the dump.** It changes every instance's `inspect` output by one field. But an agent reading the dump otherwise can't tell that a barrel's material lives in `props.toml`, or that editing it changes every barrel.

## Consequences

- The campsite scene went from 310 lines (11,982 bytes) to 138 (5,051), and placing a prop is four lines. The ten props' definitions are in `scenes/props.toml` (129 lines). The scene's `inspect` output is the same entity for entity, in the same order with the same ids and component values, apart from `ScenePrefab` on each prop and the crate's parts: `crate_0`/`crate_1`/`crate_2` are now `crate/lid`/`crate/body`/`crate/latch`, and the crate's collider moved from the lid to the body (same pose). The headless render is byte-identical.
- Scaled placements still need their own collider, because colliders ignore `Transform.scale` (ADR-0034). The campsite's rocks keep a per-instance `Collider` (P20). That's the "colliders that follow scale" trigger in ADR-0034, now with a concrete case.
- Scene files that used a misspelled or unknown key in `[[entity]]`, `[meta]`, `[audio]` or at the top level now fail to load. Every scene in the repo loads as before.
- `engine import` still emits a multi-part file as one `[[entity]]` per part. Turning that into a prefab is a hand edit.
- `engine_scene::SceneError`'s component variants gained a `prefab` field, which is a source change for any Rust code that matches them field by field.

## Revisit when

- A game needs a kit of prefabs (nested prefabs), or a library shared through another library.
- A prop needs one part placed or animated independently at runtime. That's the hierarchy item, and parts may become children instead of siblings.
- An instance needs to remove a prefab's component, or merge deeper than one field.
- `engine import` output is mostly pasted into libraries: have it emit `[prefab.<name>]` directly.
