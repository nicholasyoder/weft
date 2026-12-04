# ADR-0056: Nested prefabs (kits) and libraries that include libraries

- **Status**: accepted
- **Date**: 2026-12-04

## Context

[ADR-0035](0035-load-time-prefabs.md) made prefabs flat on purpose: a part is plain components, and a library file can't include another. Its "revisit when" was "a game needs a kit of prefabs". The alley needs one now (*alley P3*). Its walls are assembled from Poly Haven's modular facade kits: a window module is a wall piece, a frame and a glass pane, each with its own mesh and material. With flat prefabs, each wall is a single prefab with one part per module piece, and every part repeats its piece's mesh, tangent and four texture hashes. `games/alley/scenes/facades.toml` is 2,578 generated lines (329 KB) holding 422 parts. Only 58 distinct mesh-and-material pieces are among them. The collection's other kits (fire escapes, gutters, poles) were left out rather than generated the same way. Alley M2 wants the kit to be a prefab library, one prefab per module, and a wall to be a prefab that places modules.

The rest of ADR-0035 still holds: expansion happens at load into plain entities, it's deterministic, `inspect` shows the result, and every mistake fails loudly.

## Decision

**A prefab part can place another prefab: `prefab = "<name>"` on a `[[prefab.<p>.part]]`. A library file can list its own `prefab_files`.** Both expand at load, as before. Nothing after `engine_scene::load` knows about either.

```toml
# kit/modules.toml: the kit, one prefab per module
[prefab.window_small.components.Transform]
position = [-12.0, 0.0, 0.0]                  # cancels the kit's catalogue position
[[prefab.window_small.part]]
name = "frame"
components.MeshRef = { mesh = { asset = "ea5b…" }, tangent = "d9b9…" }
components.Material = { texture = "4c17…" }   # ...
[[prefab.window_small.part]]
name = "glass"
# ...

# kit/facades.toml: walls built from the modules
prefab_files = ["modules.toml"]               # relative to this file

[[prefab.west_facade.part]]
name = "f1c00"
prefab = "window_small"
components.Transform = { position = [0.0, 3.0, 0.0] }
[prefab.west_facade.part.parts.glass.components.Material]
emissive = [2.0, 1.4, 0.8]                    # this window is lit

[[prefab.west_facade.part]]
name = "collider"
components.Collider = { shape = { kind = "box", half_extents = [21.0, 4.5, 0.25] } }
```

```toml
# the scene
prefab_files = ["kit/facades.toml"]

[[entity]]
name = "west"
prefab = "west_facade"
components.Transform = { position = [-3.0, 0.0, 21.0], rotation = [0, 0.7071068, 0, 0.7071068] }
[entity.parts."f1c01/glass".components.Material]
emissive = [2.0, 1.4, 0.8]
```

**A nested part is an instance.** A part with `prefab` is treated exactly like an `[[entity]]` with `prefab`. Its `components` override the placed prefab, and its `parts` override that prefab's parts, under ADR-0035's rules. A non-`Transform` component on a part that places a multi-part prefab is an error, a part's `Transform` can't be overridden, and so on. The part's own `Transform` is where the prefab is placed inside the outer prefab. Nesting goes to any depth. Only parts nest. There's no prefab-level `prefab` key, so there are no variants or inheritance. A prefab that only renames another isn't worth a second mechanism.

**Names are paths.** An entity is named `<instance>/<part>/<subpart>/…`, one segment per level, in the order the prefabs list their parts, depth first. A part that places a prefab without parts is one entity, named after the part (`west/f0c00`, not `west/f0c00/` with an empty segment). The entity order and hecs ids are the order of this walk.

**Overrides address leaves by path.** `[entity.parts."<path>".components.<C>]` overrides the entity named `<instance>/<path>`. `"c1/glass"` is a quoted TOML key, and it's exactly the name `inspect` shows minus the instance. The same path form works for a part's `parts` inside a definition. A path must name an entity the instance spawns, not an intermediate part. Overriding `parts.c1` when `c1` is a whole window would be "the crate's `Collider`" again, so the error lists every valid path.

**Precedence, highest first**: the instance's own components, then its per-path override, then the nested part's own overrides (its `components`, then its `parts` override for that leaf), then the placed prefab's layers (recursively, by the same rule), and last the outer prefab's shared `components`. The rule is "a part's own content beats the shared defaults", applied at every level. A nested prefab's expansion is the part's content, so the outer prefab's shared components sit under it.

**`Transform` composes through every level**, outermost first: the instance's placement, the outer prefab's shared frame, the part's placement of the inner prefab, the inner prefab's shared frame, its part's frame, and so on down. It's the same `compose` as before, folded over more layers. A single `Transform` among all the layers still passes through untouched. A shear anywhere along the chain fails with `SCENE_PREFAB_INSTANCE_ERROR`, naming the leaf (`context.part`) and the prefab chain in the message.

**`ScenePrefab` names the innermost prefab**: the one whose part (or body) the entity is. For a module's glass that's the module, and for the wall's own collider part it's the wall. This is where the entity's mesh and material are defined, and what an agent edits to change every copy. The outer prefabs can be read off the name path. Plain entities and flat instances dump exactly as before.

**Libraries include libraries.** A library's top-level `prefab_files` resolve against that library's directory, the same rule as a scene's. Paths are normalized lexically, without touching the filesystem: `.` is dropped and `..` folds into the segment before it. That way one file reached by two routes (`kit/../shared.toml` and `shared.toml`) is one file. **Each file is read once per scene**, however many times or routes it's listed by, so a diamond (two libraries sharing a third) just works. That also changes one ADR-0035 rule: a file listed twice was a duplicate-prefab error, and now it's read once. Prefab names stay one flat namespace across every file. A name defined twice in different files is still `SCENE_DUPLICATE_PREFAB`. `load_with_files` returns every file read, once each, in first-read order (depth first, a file before its includes).

**Everything is checked at load, for every prefab, used or not**: the structure of each definition (as before), that every nested `prefab` exists, that no prefab places itself, and that every nested part's overrides are valid against the prefab it places.

**Errors.** New codes, with `context.path` as always:

| Code | When | Context |
|---|---|---|
| `SCENE_PREFAB_CYCLE` | prefabs place each other in a loop, even unused | `chain` (`["a", "b", "a"]`) |
| `SCENE_PREFAB_INCLUDE_CYCLE` | library files include each other in a loop (or the scene) | `chain` of resolved files, starting and ending with the repeated one |

Extended existing ones:

- `SCENE_UNKNOWN_PREFAB` from a nested part has `in_prefab` and `part` instead of `entity`.
- `SCENE_PREFAB_ERROR` from a nested part's overrides has `part`, as a path (`c1/pane`).
- `SCENE_PREFAB_READ_ERROR` and `SCENE_PREFAB_PARSE_ERROR` for a file reached through other libraries have `included_from`, outermost first, and the message says "included from".

Each new context key is only present when it applies, so every existing error's envelope is unchanged.

**Watch and packaging fall out of `load_with_files`.** `engine run --watch` watches every file the scene read, so an edit two includes deep reruns it, and an edit that adds an include is watched after the next good load. `<game> package` copies every file read and keeps ADR-0044's rule that a library sits in the scene's directory or below. A library may say `../shared/kit.toml` as long as the resolved file stays inside, and one that escapes fails with `PACKAGE_UNPORTABLE_PATH`, as a scene's own entry does. Packaging compares the scene's directory in the same normalized form.

## Alternatives considered

- **Nested override tables** (`[entity.parts.c1.parts.glass.components.Material]`) instead of path keys. They avoid quoting, but they're three table segments per level, and they don't match anything `inspect` prints. A path key is the entity's own name minus the instance, so going from the dump to the override is a copy and paste.
- **Overrides on intermediate paths applying to every leaf below** (tinting a whole window through `parts.c1`). This is ADR-0035's "instance-level override on a multi-part instance" alternative one level down, rejected for the same reason: a `Collider` would silently multiply.
- **Outer shared components beating the inner prefab** ("the wall forces `two_sided_shadow` on every module"). That's tempting for a kit, but it would make a part's content lose to the shared defaults only when the part happens to be a nested prefab. One rule at every level is easier to predict. A wall that wants to force a field on a module's leaves names them, or the module sets it.
- **`ScenePrefab` as the whole chain** (`west_facade/window_small`), or a second dump field for the outermost prefab. The chain is already in the name path, and the innermost prefab answers the question an agent actually has: "where is this mesh defined?" A slash-joined chain also wouldn't line up with the name path's segments, since plain parts add a name segment but no prefab.
- **Prefab variants (a prefab-level `prefab = "base"`, inheriting and overriding)**. It's a second way to compose, with its own precedence rule. A one-part prefab that places the base covers it, with one extra name segment.
- **Canonicalizing include paths** (`fs::canonicalize`) instead of normalizing lexically. That would resolve symlinks, but error messages and the package's relative paths would then name files the author never wrote, and a missing file can't be canonicalized for its error at all. Lexical normalization matches how the paths are written.
- **Still erroring on a file listed twice.** That fits ADR-0035's "a name defined twice anywhere is an error", but with includes every shared library in a diamond would be "listed twice". Read-once is how includes work almost everywhere.
- **Removing a prefab's component from one instance** (the scene-format backlog item). This didn't fall out of nesting. Kits don't need it yet: a module without a collider is just a module. It stays in the backlog.

## Consequences

- A kit can now be a prefab library with one prefab per module, and a wall a prefab placing modules by column. `facades.toml` could carry each of its 58 distinct pieces' hashes once, in a module library, and each of its 422 parts would become a three-line placement. Converting it (and `facades.py`) is game-side M2 work, after the import names parts after their glTF nodes (*alley P2*). `crates/engine-cli/tests/fixtures/scenes/kit_alley.toml` is a toy model of that shape: a module library, a wall library including it, lit windows overridden in the wall's definition and from the scene.
- Every existing scene (campsite, alley, sandbox, every fixture) dumps byte-identically, including error outputs.
- A library file can now be the root of a tree of files. The watch set and the package follow it, but a reader of the scene sees only its direct includes. `inspect` shows the expansion, and `load_with_files` lists the tree.
- `SceneError::UnknownPrefab`'s `entity` became `used_by: PrefabUser` (an entity, or a prefab's part), and `InvalidPrefab`, `PrefabReadFailed` and `PrefabParseFailed` gained fields. That's a source change for Rust code that matches them field by field.
- Override paths can grow long (`west/f2c11/glass`). They're still exactly the dump's names.

## Revisit when

- Kits need a module placed many times in a pattern (a row of windows, a gutter run): an array or repeat construct, instead of one part per placement.
- A game wants to tint or swap a whole nested module from the scene without naming each leaf. That reopens intermediate-path overrides, maybe only for non-physics components.
- Libraries are shared between games (a common kit directory). Then the "inside the scene's directory" packaging rule needs a second root.
- An instance needs to remove a prefab's component (the backlog item), or a nested prefab needs to drop one of its parts.
- The parent/child hierarchy (assets backlog) lands. Then nested prefabs might expand into a real hierarchy instead of flat siblings.
