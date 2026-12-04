# ADR-0057: Import names parts after their glTF nodes, and imports kits as prefab libraries

- **Status**: accepted
- **Date**: 2026-12-04

## Context

`engine import` named a multi-part glTF's entities `imported_0`, `imported_1`, ..., in the order it walks the file, and baked each node's accumulated transform into its mesh ([ADR-0005](0005-asset-pipeline.md), [ADR-0020](0020-multi-mesh-gltf-import.md)). For a prop that's fine. For a modular kit it's the wrong shape (*alley P2*). Poly Haven's facade kits are catalogues: 192 (factory) and 147 (apartments) nodes, each a module named for what it is (`wall_window_centered_small_01`, `cornice02_end_02`), laid out side by side and stacked for display, each node's mesh holding one primitive per material (wall, trim, frame, glass). The alley's `assets-src/facades.py` has to:

1. walk the glTF's nodes in the importer's order to learn which `imported_<n>` is which node and material;
2. cancel each module's catalogue position with the part's `Transform`;
3. repeat every piece's hashes wherever it's placed.

Nested prefabs ([ADR-0056](0056-nested-prefabs-and-library-includes.md)) fixed step 3. A kit can be a prefab library and a wall a prefab placing modules. Steps 1 and 2 are the import's job. Three related backlog items sat nearby: emit a multi-part file as one prefab (*campsite P21*), make `engine import --format json` return the hashes `weft_import` returns (*campsite P9*), and report each mesh's bounds (*campsite P19, alley P8*).

The constraints were these. Scenes in both games reference meshes by content hash, so a default import must keep storing exactly the same bytes. CLI and MCP stay one implementation ([ADR-0007](0007-cli-mcp-code-sharing.md)). Every new failure needs a structured error.

## Decision

**Every glTF part is named after its node, in every layout.** The rules are deterministic, and depend only on the file's names and the importer's walk order (the default scene, depth first, each node's primitives in order):

- **The node's label** is the node's name. When that's missing or empty, it's the node's mesh's name, and when that's missing too, it's `node_<glTF node index>`.
- **Sanitizing.** Each character outside `[A-Za-z0-9_-]` becomes `_` (`Cube.598` → `Cube_598`), so a label is a bare TOML key, a valid `[prefab.<name>]`, and a valid path segment (no `/`, [ADR-0056](0056-nested-prefabs-and-library-includes.md)).
- **Primitives.** When a node's mesh has more than one primitive, each is labelled after its material, or `primitive_<i>` without one. Before that, any prefix every distinct material name in the file shares, up to and including a `_` or `-`, is stripped, as long as every stripped name stays non-empty. Poly Haven names a kit's materials `<asset>_<suffix>`, so the factory's become `brick`, `trim_01`, `windows`, `windows_glass`. A file with one material keeps it whole.
- **The flat part name** is `<node>` for a one-primitive node and `<node>_<primitive>` otherwise.
- **Uniqueness.** The node labels are deduplicated across the file, each node's primitive labels within the node, and the flat names across the file. The first occurrence keeps its name, and each later one gets the first free `_2`, `_3`, .... A generated name never equals any name in the original list, so a later bare name can't collide with it.

`engine_assets::ImportedPart` carries `name`, `node`, `primitive`, the raw `node_name`/`mesh_name`/`material_name`, `node_index`, the node's world `node_transform` (decomposed into translation, rotation and scale), and the stored mesh's `bounds`.

**Two opt-in layouts, plus the default:**

| Option | Fragment | Mesh space | Hashes |
|---|---|---|---|
| (none) | one `[[entity]]` per part, named after it, at the origin | the file's model space (baked), as before | unchanged |
| `--prefab <name>` / `prefab` | one `[prefab.<name>]`, a `[[part]]` per glTF part, or its components directly for a one-part file | baked, as default | the default import's |
| `--kit` / `kit: true` | one `[prefab.<node>]` per mesh node, its primitives as parts named after their materials (none for a one-primitive node), each prefab preceded by a comment with its bounds and its position in the file | **the node's own space** (`engine_assets::MeshSpace::Node`) | new, for this layout only |

**A kit imports each node's mesh in the node's own space**, without its node's transform (or any parent's). A module lands at its own origin, wherever the catalogue put it. That's what a kit's module wants: nothing to cancel, so no `Transform` on the module prefab. Copies of one module that differ only in placement (the catalogue's `_01`, `_02`, ... at different spots) become one stored mesh. The node's transform is still reported in `parts[].node_transform` for a caller that wants the catalogue layout back.

**`--prefab` and `--kit` only apply to glTF, and not together.** Combined, given for another kind of file, or with a prefab name outside `[A-Za-z0-9_-]+`, they fail with the new `IMPORT_INVALID_OPTIONS` before anything is stored, with `context.options` naming the options (and `prefab` or `path` when relevant). Clap's `conflicts_with` would have given an unstructured clap error, so the check lives in the shared `ImportOptions::validate`.

**One JSON shape on both surfaces.** `ImportResult::to_json` builds it, and `weft_import` returns it as is. `engine import --format json` adds `out`. Besides the existing keys it has `mesh_hashes`, `texture_hash`, `font_hash`, `skin_hashes`, `skeleton_hash`, `clip_hash`, `audio_hash` and `environment_map_hash`, which the CLI didn't return before (*campsite P9*), and `parts`. `parts` has one entry per glTF part, in fragment order: `name`, `node`, `primitive`, `prefab` (the prefab it's in, or `null`), `node_index`, `node_name`, `mesh_name`, `material_name`, `mesh_hash`, `bounds {min, max}` in the stored mesh's space (*campsite P19, alley P8*), and `node_transform {translation, rotation, scale}`. It's empty for other kinds of file.

## Alternatives considered

- **Keep `imported_<n>` by default and name parts only behind a flag.** That would keep old fragments byte-identical. But names cost nothing (the hashes don't change), the old names were only ever placeholders, and a flag would leave the useful behaviour off. Nothing outside the importer's own tests depended on the names. `facades.py` zips by order.
- **Cancel the catalogue offset instead of storing in node space.** The kit prefab would keep the baked (default, already-stored) meshes and carry a shared `Transform` of minus the node's translation, as ADR-0056's example does by hand. It keeps the store unchanged, but it only works for translation-only nodes. The inverse of a rotation with non-uniform scale isn't a `Transform`, so a general kit would need a second mechanism. Baked-then-cancelled vertices also carry the catalogue's float error, and identical copies stay distinct blobs. Node space is exact for any node transform and dedupes copies. The cost is one set of new mesh (and tangent) blobs when a game switches to kit imports, and the old ones drop out of its package once nothing references them.
- **Node space as a separate flag (`--space node`), independent of the layout.** Node-space meshes as flat entities would all pile up at the origin, and as one `--prefab` they would be meaningless. The only layout where node space makes sense is one prefab per node, so it's one option.
- **Emit the node's transform as each kit prefab's `Transform`.** That reconstructs the catalogue, which nobody wants to place. It's in the JSON instead, and the fragment's comment gives the position.
- **Name primitives `<node>.<material>` or `<node>/<material>`.** `/` is the prefab path separator (ADR-0056) and is rejected in part names. A `.` would make a bare override key (`parts.a.b`) silently mean a nested table. `_` keeps every name a bare key, and uniqueness is enforced on the flat names anyway.
- **Don't strip the shared material prefix.** It's a heuristic, but a deterministic one, and it's the difference between override paths like `west/f1c03/windows_glass` and `west/f1c03/modular_urban_apartments_facade_glass`. It never applies with fewer than two distinct materials and never empties a name, and `material_name` keeps the original.
- **Bounds in the fragment as well.** The kit layout has a comment per prefab, because it's what a hand-written collider needs next. The default and `--prefab` fragments are pasted whole, so they stay clean. Their bounds are in the JSON.
- **Parent/child hierarchy, or one prefab per subtree, for nested glTF nodes.** No asset in either game needs it. The kits are flat. A kit's prefab per *mesh* node covers them. Hierarchy stays in the assets backlog.

## Consequences

- A kit is one command: `engine import kit.gltf --kit --out kit.toml` gives a prefab library with a prefab per module (the factory: 192, e.g. `wall_window_centered_small_01` with parts `brick`, `trim_01`), each at its own origin. A wall can be written by hand against it with nested prefabs. Converting the alley's `facades.toml` is the game's next step (M2).
- Default imports store the same meshes as before. Every glTF in both games' fetch caches (29 files, both kits and their alpha-restored copies among them) and the fixtures imports to the same hashes, checked against the previous binary. A regression test pins fixture hashes. Fragments differ only in entity names and the multi-part header comment.
- `engine import --format json` and `weft_import` return the same object, so tooling no longer re-parses TOML for hashes, and an agent can size a collider from `parts[].bounds`.
- `ImportedPart` gained fields, and `import_asset` became `import_asset_with` plus a defaulting wrapper. That's a source change for Rust code building `ImportedPart` by hand (none in the workspace).
- Renaming a node in the source file renames the part, and so the entity names and override paths of whatever pasted it. A content hash doesn't change with a name, so a scene referencing hashes is unaffected.

## Revisit when

- A file nests mesh nodes in a way a kit needs (a module built from a parent and children, a door on a hinge node). Then a prefab per subtree, or the parent/child hierarchy.
- The material-prefix strip surprises someone with a real file (names that share a prefix by accident).
- glTF instancing lands. Then a kit prefab per *mesh* rather than per node is the natural dedup, and the node-space copies merge for free.
- A game wants the catalogue layout itself (to build a preview), and `node_transform` in the JSON isn't enough.
