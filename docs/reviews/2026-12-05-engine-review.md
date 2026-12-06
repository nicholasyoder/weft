# Engine review, 2026-12-05

A whole-engine review after phase 76 (trail M1): bugs, the error contract, determinism, architecture and file sizes. The scope is `crates/` only; `games/` was not reviewed. Six reviewers read one area each: `gpu.rs`, the rest of `engine-render`, physics/controller/anim, CLI/MCP, scene/assets, and core/types/script/audio. Small, local bugs were fixed during the review (listed under [Fixed during the review](#fixed-during-the-review)). Everything larger is below, to go over and turn into roadmap items.

Sizes: **S** is an afternoon, **M** a phase, **L** several phases. Confidence is the reviewer's, after reading the code; nothing below was reproduced unless it says so.

## Summary

- **Overall health is good.** The CLI/MCP core follows ADR-0007, as one implementation per operation and one error envelope. The Rust-side GPU structs match their WGSL. No `HashMap` iteration order reaches render output. Rapier runs single-threaded. LOD selection, frustum tests, mip chains and the terrain collider's orientation all checked out.
- **The weakest point was the error contract at the edges.** Many values came in from a scene, a CLI flag, a glTF or a Lua call without being checked. They ended up as a wgpu/rand/index panic, a NaN that silently blanked a frame, or a write that was ignored. About 40 of these were fixed in this review; the rest are under [§1](#1-the-error-contract-panics-and-silent-no-ops).
- **Components can't change after their first tick.** Edits to a physics body, a playing sound or (through scripts) a whole component are ignored or replace the component outright. This is the largest gap between what a scene author would expect and what happens.
- **The Lua sandbox isn't one yet.** Scripts have no CPU or memory budget, share globals, and see a `pairs` order that may change between processes. The most dangerous parts were closed in this review: file reads, bytecode loading, and `print` to stdout.
- **Two files need splitting.** `gpu.rs` (8,758 lines, a ~75-field `RenderContext`) needs it most; `engine-cli/src/lib.rs` inverts its own layering. The CLI's 44 integration-test binaries carry a lot of copy-paste.
- **The per-frame path still does whole-scene work** whenever anything changes. That matches what trail M2 already suspects, and gives that work concrete targets.

## Fixed during the review

Commits `6271d01` to `fdca3d8`, all gate-clean (935 tests passed, 6 skipped; doc tests, clippy, fmt) and no golden image moved. New error codes are documented in AGENTS.md.

- **Physics:** new bodies' poses are checked like written ones (`PHYSICS_INVALID_POSE`); `RigidBody` dampings must be finite and ≥ 0 (`SCENE_COMPONENT_ERROR`, or the new `PHYSICS_INVALID_BODY` from Rust).
- **Anim:** decoded clips and skeletons are checked: non-empty tracks, one value per time, finite non-decreasing times, parents before children. Sampling used to panic on these. The cache returns `Arc`s, so its `.expect`s are gone.
- **Controller:** `FirstPerson` values are validated at load (a negative `jump_height` or `gravity` made NaN). The crate no longer depends on `engine-render`.
- **Assets:**
  - Store paths accept only 64-hex hashes. A short hash in a scene used to panic, and `"../"` could read outside the store.
  - `put` writes to a temp file and renames.
  - An out-of-range `JOINTS_0` index is an error, not a panic.
  - Zero normals and tangents no longer make NaN.
  - Mirrored nodes swap winding.
  - Primitives are validated (triangles only, indices in range, attribute counts), and unindexed primitives now import.
- **CLI/MCP:**
  - Clap usage errors are `INVALID_ARGS` in the envelope.
  - New `RECORDING_INVALID` (version, inputs, `dump_every = 0`), `INVALID_DUMP_EVERY` and `INVALID_SAMPLE_RATE` (mix, both surfaces).
  - `weft_inspect` with a recording and a scene is `SIM_SOURCE_CONFLICT`.
  - A wrong MCP param doc was corrected.
  - `--watch` error events carry `context`.
  - `play` runs at most 5 ticks per frame, so a slow sim no longer spirals.
  - Six unused public wrappers were deleted.
- **Script:**
  - Despawning another scripted entity no longer panics dispatch.
  - `engine.random` rejects infinite bounds; it used to panic in `rand`.
  - `engine.play_sound` rejects NaN and negative volumes.
  - `engine.query` returns entities in id order.
  - `dofile`, `loadfile` and `string.dump` are gone, and `load` is text-only.
  - `print` goes to stderr; it used to corrupt `--format json` and the MCP stdio stream.
- **Audio/scene:** `SoundsPlayed` inserts in id order (a `HashMap` order used to leak into archetype layout). `[meta] dt` must be finite and positive. The `AudioSource` doc matches the code.
- **Render:**
  - Skinned bounds no longer cull a mesh whose weights don't sum to 1; the unit test asserted the wrong formula.
  - `Text` rejects unknown keys.
  - The window survives `Outdated`/`Lost` surfaces on resize.
  - Joint palettes are compared without allocating.
  - Probe-capture evictions are no longer forgotten.
  - New `RENDER_INVALID_SIZE`, for a zero or >8,192 target; both used to panic in wgpu.
  - New `RENDER_INVALID_CAMERA`. A top-down camera, which used to render NaN, now draws.
  - New `RENDER_INVALID_TRANSFORM`, and finite-only material factors (`RENDER_INVALID_MATERIAL` now has `context.entity`).
  - Textures and heightmaps over the GPU's limit are `RENDER_ASSET_ERROR` rather than a wgpu panic.

Checked and not a bug: `ColliderShape::is_infinite` isn't dead (`games/campsite/tests` uses it).

## 1. The error contract: panics and silent no-ops

| # | Issue | Where | Approach | Size | Conf. |
|---|---|---|---|---|---|
| 1.1 | **Component edits after a body's first tick are ignored.** Later writes to `Collider` (shape, sensor, groups, friction, offset), `RigidBody` (type, damping) or `Terrain` never reach rapier. A script that turns a pickup into a sensor does nothing, and a retyped door still fails `PHYSICS_BODY_NOT_KINEMATIC` as "fixed". | `engine-physics/src/system.rs:384-390` | Keep the registered `(RigidBody, Collider, terrain hash)` in `PhysicsState` and compare each tick. Rebuild through rapier's `set_shape`/`set_sensor`/`set_body_type`, or fail with `PHYSICS_COMPONENT_CHANGED`. Rebuilding is friendlier. | M | high |
| 1.2 | **`AudioSource` edits after start are ignored.** Changing `playing`, `clip`, `volume` or `looping`, or removing the component, has no effect, and a finished one-shot source never replays. Games write `playing = false`. | `engine-audio/src/system.rs:325-347` | Track the `(clip, looping, volume)` each voice started with. Stop and restart it on a mismatch or `!playing`, and evict it when the component is removed. Supersedes ADR-0016's scoping. | M | high |
| 1.3 | **Script write-back replaces whole components and skips `require`.** Returning `{Transform = {position = …}}` resets rotation and scale. A script can add a `MeshRef` without a `Material`. | `engine-script/src/host.rs:367-388` | Merge the returned fields over the component's current dump before calling the loader, then run the registry's `require` check on the entity. A design call: at least document the current behaviour. | S–M | high |
| 1.4 | **A heightmap with an 8,193-sample side imports and collides, but can't render.** Its normals texture would exceed the 8,192 limit. That's now a structured error, where it was a panic. 8,193 (2¹³+1) is a common heightmap size. | `engine-render/src/terrain.rs` `upload_grid_normals` | Upload the normals from the first mip level that fits and pass that size to the shader (~30–50 lines). Or cap import at 8,192. | S | high |
| 1.5 | **wgpu validation errors still panic as a class.** The cases found are fixed, but any future one panics too. `WindowRenderer::resize` doesn't check a window larger than the texture limit. | `gpu.rs`, `window.rs` | An error scope around resource creation and frame encoding, mapped to a `RENDER_*` error, as a backstop. | S | medium |
| 1.6 | **Skinned meshes are shaded at a position scaled by their weight sum.** `world_position = world_pos.xyz` isn't divided by w, so lighting and haze are slightly off when a vertex's weights don't sum to 1. Clip position is right. | `engine-render/src/skinned_shader.wgsl` | Divide by w (or normalise weights at import). Moves skinned goldens, so review them. | S | high |
| 1.7 | **CLI and MCP each re-implement argument checks and output JSON.** The core is shared, but the `ticks == 0` check (6 copies in the CLI, 5 in MCP), the success JSON, the replay branch and source resolution are written twice and have already drifted (two drifts were fixed in this review). | `engine-cli/src/commands/*`, `engine-mcp/src/lib.rs` | An `ops` layer of `Game::run_op(RunRequest) -> Result<Value, CliError>` and so on, with validation inside. CLI commands then only format, and MCP tools become one line each. Add a table-driven CLI-vs-MCP parity test. Decide whether `ticks = 0` is a surface rule or an operation rule. | M | high |
| 1.8 | **MCP `run`/`render`/`mix` require `scene` even when the game has a default scene.** `campsite render --to x.png` works; `weft_render` without `scene` doesn't. | `engine-mcp/src/lib.rs` | Make `scene` optional with the same fallback as the CLI. Update the AGENTS.md table. | S | high |
| 1.9 | **MCP tools run blocking work on tokio workers, and a panic gives no structured reply.** `--lod` bakes take seconds. | `engine-mcp/src/lib.rs` | `spawn_blocking` per tool, mapping a `JoinError` panic to `INTERNAL_PANIC`. Add a CLI panic hook that prints the same envelope. Together these make every remaining panic still honour the contract. | S | medium |
| 1.10 | **`--watch` stops seeing newly referenced files after a failed reload,** and exits outright if the scene is broken at startup. | `engine-cli/src/watch.rs:36-39`, `108-115` | Have `engine_scene::load_with_files` report the files it reached even on failure; keep watching the scene after a failed first run. | S–M | high |
| 1.11 | **Import rejects common glTFs.** Unindexed primitives and primitives without `NORMAL` (the spec says to use flat normals) fail with structured errors, which is correct but limiting. Instanced meshes are rejected even with `--kit`, which is exactly the "identical copies store once" case. A node cycle in a malformed file recurses without bound and overflows the stack. | `engine-assets/src/gltf_import.rs:436-455`, `902`, `893`, `1263` | Generate flat normals; allow instancing in node space (one prefab per mesh); a visited set in both node walks. | S–M | high/medium |
| 1.12 | **Animation keyframe times aren't validated at import** (strictly increasing, finite). Decode-time validation was added in this review; import should refuse them too. | `gltf_import.rs:1172` | Check at import (`ASSET_GLTF_UNSUPPORTED`). Move decode validation into `engine-assets` so render's skinning benefits. | S | medium |
| 1.13 | **Writing a dumped environment back fails.** AGENTS.md says to drop the null keys (plus the hemisphere fields when there's a map). But the dump always includes `map_*`/`map_b_*`/`sun_disc_*`, which `RawEnvironmentMeta` rejects when there's no `map`. | `engine-scene/src/format.rs:141-169`, AGENTS.md "Output shape" | Accept those keys when they equal their defaults, or correct the docs. | S | high |
| 1.14 | **Errors from physics and animation carry no `context`.** The entity is flattened into the message as a raw hecs id (`3v1`) rather than its `SceneName`, unlike render errors. | `engine-physics/src/error.rs:75-78`, `engine-anim/src/system.rs:374`, engine-core `SystemError` | Give `SystemError` an optional `context`, resolving `SceneName` where there is one. | S–M | high |
| 1.15 | **Unregistered-entity calls are silent no-ops.** `apply_force`, `set_kinematic_translation`, `move_character*`, `overlapping` and `cast_ray`'s `exclude` return `false`/`None` on an entity not yet registered. So `FirstPerson` applies a tick of gravity without moving, and a second `move_character_with` in a tick overwrites the first. | `engine-physics/src/{state,character,queries}.rs`, `engine-controller/src/first_person.rs:302-306` | Register bodies before the first tick so these can't happen, then make the remaining cases errors. One shared `fn body(entity)`. | M | high |
| 1.16 | **The live audio backend drops sounds silently** past kira's capacity (`.ok()?`), and a failed start is still recorded as started. | `engine-audio/src/backend.rs` | Log or count drops; don't record failed starts. | S | medium |
| 1.17 | **Test-only components ship as engine built-ins.** Every game accepts `Position`, `Velocity`, `DespawnAfter`, `Fuse` and the `movement`/`despawn-after` systems. | `engine-cli/src/registry.rs` | Move them into a test registry used by the scenarios. | S | high |

## 2. Determinism

| # | Issue | Where | Approach | Size | Conf. |
|---|---|---|---|---|---|
| 2.1 | **Lua's `pairs` order varies between processes.** Vendored Lua 5.4 seeds string hashing from `time()` and ASLR addresses, so `pairs` over any string-keyed table (including the component table a script receives) iterates in a per-VM order. A script that draws `engine.random` or plays a sound inside `pairs` breaks "same seed, same output". Not reproduced. | `engine-script` (lua-src build) | Build Lua with a fixed `luai_makeseed`, or override `pairs`/`next` with a sorted-key version, or at least document it and add `engine.sorted_pairs`. Reproduce it first with two processes. | M | high on the mechanism, medium on the impact |
| 2.2 | **Byte-for-byte holds only on the same platform.** Rapier runs without `enhanced-determinism`, and float transcendental functions differ between libm implementations. | workspace | Write down the actual guarantee (same binary and platform) in an ADR, or turn on `enhanced-determinism` and measure the cost. | S | high |
| 2.3 | **Scripts see `tick = N + 1` while systems in the same step see `N`,** because dispatch runs after `sim.tick += 1`. | `engine-cli/src/lib.rs` `step_and_dispatch` | Pick one and document it. | S | medium |

## 3. Scripting sandbox

| # | Issue | Where | Approach | Size | Conf. |
|---|---|---|---|---|---|
| 3.1 | **No CPU or memory budget.** `while true do end` hangs `run`, `test` and the MCP server forever. | `engine-script/src/host.rs` | An instruction-count hook with a per-dispatch budget → `SCRIPT_BUDGET_EXCEEDED`, plus `lua.set_memory_limit` mapped to a `SCRIPT_*` code. | S–M | high |
| 3.2 | **`_G` is shared between scripts.** Any script can overwrite `math`, `engine` or `string` for every other script, undermining ADR-0012's per-script isolation. A chunk run through `load` without an `env` also gets the real globals, not the script's environment. | `host.rs:527-549` | A read-only proxy of the globals per environment, or freeze the standard-library tables; default `load`'s env to the caller's. | S | high |
| 3.3 | **No test that `print` lands on stderr.** It's fixed, but only a CLI run of a printing script with `--format json` would pin it. | `engine-cli/tests` | Add one. | S | high |

## 4. Performance on the per-frame and per-tick paths

These line up with trail M2's "faster frames" item, so measure with the planned frame-time readout first.

| # | Issue | Where | Approach | Size | Conf. |
|---|---|---|---|---|---|
| 4.1 | **One changing drawable triggers whole-frame work.** One moving entity bumps `cache.list`. `frame_tables` then rebuilds every per-drawable array, each view's memo scans every stamp, and `tables.template.clone()` plus `DrawBuffers::upload` copy and re-upload every model matrix and material each frame (~640 KB at 10k drawables), even when nothing moved. Probably part of the trail's ~5 ms of CPU sync (*trail P22*). | `gpu.rs:4414` `draw_with`, `drawables.rs` `frame_tables`/`ViewMemo`, `batch.rs` | Patch the tables for the changed indices (stamps already identify them); keep the model/material buffers across frames, keyed by `FrameTables::id`, and upload only changed ranges. | M | high |
| 4.2 | **More than 256 distinct meshes or textures thrashes the asset cache.** The LRUs cap at 256, and an eviction forces a full re-prepare that walks the drawables in a cycle, so every lookup misses and every mesh is reloaded from disk. Plausible with `--lod` kits (five levels a part). | `gpu.rs:3220`, `3381`, `CACHE_CAPACITY` | Size the caches to the frame's live keys, or compare draw keys by asset rather than by buffer identity and drop the forced re-prepare. | M | medium-high |
| 4.3 | **Every terrain chunk is built at every level up front, and stays resident.** At 8,193² the finest level alone would be ~3.2 GB of vertices; at 2,049², ~270 MB. `material_key` also serialises the terrain to JSON once per chunk. | `terrain.rs` `chunk_buffers`, `gpu.rs:3337` | Build chunk levels lazily when a view first selects them, with LRU eviction; cache the material key on the chunk. | M | high |
| 4.4 | **Terrain detail is chosen by distance to the chunk's centre.** A camera inside a 40 m chunk can be ~1 m from part of it while the centre is ~28 m away, so a coarse level shows ~20 px of error up close. This is a correctness issue too, and possibly part of why trees look like they float on the slope. | `drawables.rs` `LodEye::screen_size`, `terrain.rs` `bands` | For terrain, measure to the chunk's box (`max(d − r, ε)` or closest point). | S–M | medium |
| 4.5 | **Smaller per-frame allocations.** The UI pass builds a uniform buffer, bind group and vertex/index buffers every frame. `main_pipelines_for_drawables` clones two HashMaps. `live_skinned` is a fresh HashSet over all drawables. Bloom targets are cloned. Each probe recapture recreates its targets and readback buffer and blocks on it. | `gpu.rs:4734-4860`, `4866`, `ensure_probes` | Keep them across frames. | S each | high |
| 4.6 | **Textures are cached per material combination,** so one image shared by several materials is decoded, mip-chained on the CPU and uploaded once per combination. | `gpu.rs` `texture_cache` | A per-image view cache under the per-material bind-group cache. | S | high |
| 4.7 | **`physics_step` makes ~5 O(n) passes over every body each tick,** sorting three times. Animation sampling is O(joints × tracks) per entity per tick with a linear keyframe scan. | `engine-physics/src/system.rs:215-472`; `engine-anim/src/sampling.rs:121`, `183` | A `BTreeMap` keyed by entity bits and one combined query; a joint→track index per clip and `partition_point` for keyframes. | S | medium |

## 5. Architecture and file sizes

### 5.1 `engine-render/src/gpu.rs` (8,758 lines), M–L

The obstacle is `RenderContext`, a ~75-field struct whose methods borrow many fields at once. Two steps:

1. **Mechanical (low risk), with no change to the struct.** Turn `gpu.rs` into a `gpu/` directory and give the fields `pub(super)`. Then move the `impl RenderContext` blocks and free functions into submodules without changing the struct; the tests move with their code. Proposed modules, in dependency order:
   - `uniforms.rs`: every `#[repr(C)]` struct, with const size asserts against the WGSL (~350 lines).
   - `core.rs`: `GraphicsCore`, MSAA (~170).
   - `resources.rs`: uploads, `load_*`, material bind groups, the joint pool, readback (~600).
   - `pipelines.rs`: vertex layouts, `build_pipeline`, `MainPipelines`, the UI and tone-map caches (~700).
   - `extract.rs`: `extract_scene`, probes, particles, validation (~900).
   - `lighting.rs`: environment, haze, sun, light bind group (~500).
   - `shadows.rs`: cascades, local shadows, shadow passes (~650).
   - `probes.rs`: `ensure_probes` and capture (~600).
   - `post.rs`: targets, bloom, tone map (~350).
   - `sky.rs`, `particles_gpu.rs`, `ui.rs` (~200 each).
   - `frame.rs`: `prepare*`, `frame_tables`, `draw_with` split into its passes (~800).
   - `mod.rs`: the struct, `from_core`, public entry points (~400).
2. **Ownership.** Group fields into `ShadowResources`, `IblResources`, `ProbeResources`, `PostResources`, `SkyResources`, `ParticleResources`, `UiResources`, `AssetCaches` and `PipelineCache`, each with methods taking `&Device` and `&Queue`. A `LightingBindings` owner, which the other subsystems mark dirty, holds the light bind group. `from_core` (1,000 lines) becomes one constructor per sub-struct.

Duplication to fold in while splitting:
- Seven hand-written `begin_render_pass` calls → color-pass and depth-pass helpers.
- Five near-identical fullscreen pipelines (sky, tone map, three bloom) → one `fullscreen_pipeline`.
- `capture_pipeline` and `terrain_capture_pipeline` differ only in parameters.
- `build_pipeline` infers the vertex entry point from the fragment entry's name. Pass both explicitly.
- The mesh-batch draw loop is duplicated between the main pass and probe capture.
- Shadow-target setup and light-buffer writes are duplicated between `draw_with` and `ensure_probes`.
- `read_back` repeats `map_readback`.
- Three per-mip cube upload loops.
- `MainPipelines`' six fields plus four maps → one map keyed by (alpha mode, skinned, two-sided, faded).

### 5.2 Rest of `engine-render`, S–M

- `drawables.rs` (1,287 lines) → `drawables/{cache,lod,tables,views}.rs`.
- `terrain.rs` → `terrain/geometry.rs` (pure CPU, unit-tested) and `terrain/gpu.rs`.
- `ibl.rs` (1,504 lines) → `ibl/{sh,cube,prefilter,haze,probe}.rs`.
- `batch.rs`'s `Classes` duplicates `drawables.rs`'s `Interner<K>`.
- `Aabb::to_world` duplicates `transformed`.
- `fold_irradiance` rebuilds `sh_fold_scales`.
- Terrain and impostor drawables fill ~25 dummy material fields → a `Drawable::terrain_chunk` constructor, or split material fields into their own struct.
- **Layering:** `particles_step` (a simulation system) lives in the render crate. `winit` is a hard dependency even for headless `render`; `window.rs` could sit behind a feature.

### 5.3 `engine-cli/src/lib.rs` (1,001 lines), S–M

It mixes sim building, the `Game` operations, unused free-function wrappers and import result shaping. It also calls *up* into `commands::import` for the fragment builders, which inverts the layering. Proposed:
- `sim.rs`: `SimSource`, `Built`, the script host, step-and-dispatch.
- `ops.rs`: the `Game` operations and request/response types (with 1.7).
- `import/mod.rs` and `import/fragment.rs`: moved out of `commands/import.rs`; `ImportedPartSummary` becomes a `From` impl.
- `lib.rs`: about 30 lines of `mod`/`pub use`.

`live::play` also builds its sim its own way (`engine_scene::load` + `build_script_host`) instead of through `SimSource::build_with_scripts`, so batch and live builds can drift. Route it through `Game`.

### 5.4 `engine-assets`, S–M

- `gltf_import.rs` (1,563 lines) → `gltf_import/{mod,primitive,material,skinning,groups}.rs`. Extract the ~250-line primitive loop as `import_primitive`.
- `ImportedPart`'s ~35 flat fields → an `ImportedMaterial` plus `Option<PartLod>`.
- Five identical bincode encode/decode modules (`mesh`, `skin`, `skeleton`, `tangent`, `animation`) with ten error variants that all map to `ASSET_ENCODE_ERROR` → one generic `blob::encode<T>`/`decode<T>`.
- PNG encoding is written out three times, and the PNG signature literal three times.
- The texture-slot `match` is repeated five times.
- Two separate "default scene, else first scene" walks.

### 5.5 `engine-physics/src/system.rs` (1,655 lines, ~1,180 of them tests), S

Split it into `state.rs`, `register.rs` (collider building, terrain shape, new-body validation), `sync.rs` (eviction, completeness, written transforms, write-back) and a thin `system.rs`. Move the unit tests out. Add `RigidBody::new(BodyType)` and a `test_support` module to replace ~30 hand-written body/collider literals.

### 5.6 `engine-scene`, S

`RawEnvironmentMeta` → `EnvironmentMeta` → `EnvironmentSettings` is three copies of the same fields, kept in sync by comment. Replace them with `TryFrom<RawEnvironmentMeta> for EnvironmentSettings`, which deletes `EnvironmentMeta`, its `Default` and six `default_*` functions. Do the same for `AudioMeta`. `ComponentRegistry` silently accepts a name registered twice, using the first loader but both dumpers; make that an error.

### 5.7 Crate graph, S

The layering is clean: types → core → {scene, physics, anim, audio, render} → script → cli → mcp. There is no rayon and no rapier `parallel` feature. Rough edges:
- `engine-types` claims to let crates share types "without depending on engine-core", but every crate goes through `engine_core`. Either use it directly or drop the claim. It also holds render-domain components (`Terrain`, `EnvironmentSettings`/`Haze`, ~600 lines).
- `engine-script` depends on `engine-physics` (and so on rapier) only for `overlapping`/`cast_ray`. An optional fix: a query trait in engine-core.
- `parse_key_name` in the script host hand-mirrors `KeyCode`. Use `KeyCode::from_name` next to the enum.
- `asset_error_to_system_error` exists identically in engine-audio and engine-anim.
- glam is in the lock file four times (0.30–0.33, via nalgebra/glamx conversions). Also duplicated: thiserror 1/2, base64, hashbrown ×4. `fontdue` and `half` aren't workspace-pinned.

## 6. Tests

### 6.1 The engine-cli integration suite (13,742 lines, 44 binaries), M

- **Copy-paste.** `scratch_dir` is redefined in 28 files and `render`/`render_sized` in ~30; `write_scene`, `luma`, `error_json`, `import_json` and `engine` also repeat. `tests/support/mod.rs` exists but only `watch.rs` uses it. Move them there, with a drop-guard scratch dir that also cleans up after failures.
- **44 binaries each link the whole engine** (wgpu, rapier, mlua). Grouping them into a few (`tests/render/main.rs` with modules, `tests/contract/`, `tests/scene/`) cuts link time and disk; nextest still parallelises inside a binary.
- **~8,000 lines of renderer-feature tests run through a subprocess** per render (34 `cargo_bin` calls in `render.rs` alone). Calling `Game::engine().render_scene` in-process would be much faster. Keep a handful of subprocess tests for the stdout/stderr/exit-code contract.
- **A CLI ↔ MCP parity test** (see 1.7).

### 6.2 Gaps by crate

- **engine-physics:** component change after registration (1.1); terrain on a rotated `Transform`; `PHYSICS_POSE_CONFLICT`/`PHYSICS_INVALID_POSE` through the CLI or scripts; queries on a just-despawned entity.
- **engine-controller:** its behaviour is pinned only by `games/campsite/tests/first_person.rs`, so the engine depends on a game for coverage. Needs engine-level grounded, jump, head-bump and air-control tests.
- **engine-anim:** loop wrap at the duration, negative `speed`, non-looping clamp, switching clip mid-fade, a paused animator mid-fade.
- **engine-audio:** resampling when clip and output rates differ, loop interpolation at the wrap (the last frame interpolates toward itself, not frame 0: a tiny seam), several entities' `SoundsPlayed` in one tick.
- **engine-render:**
  - Terrain at the maximum heightmap size.
  - `kept_drawables` when an entity's component set changes (a `Material` removed while the `MeshRef` stays).

## Suggested roadmap items

Triaged into [ROADMAP.md](../../ROADMAP.md) on 2026-12-06: `gpu.rs`, the error contract and determinism before trail M2; live component edits and the operations layer after it; the performance items into trail M2's own; the rest into the backlogs and known issues. The original proposal for grouping: Order within each group is by value.

1. **Error-contract hardening** (M, one phase): 1.4, 1.5, 1.6, 1.9, 1.13, 1.14, 1.16, 1.17, 3.1, 3.2, 3.3. Mostly validation and a panic backstop, so every remaining failure is structured.
2. **Live component edits** (M): 1.1, 1.2, 1.3, 1.15. A scene author's or script's change takes effect or fails loudly. Needs an ADR on rebuild-vs-refuse.
3. **One operations layer for CLI and MCP** (M): 1.7, 1.8, 1.10, 5.3, plus the parity test. Removes the drift class for good.
4. **Determinism guarantee** (S–M): 2.1 (reproduce first), 2.2 as an ADR, 2.3.
5. **Split `gpu.rs`** (M for step 1, L with step 2): 5.1, then 5.2. Do step 1 before trail M2's frame-rate work touches `draw_with`, or right after it, not during.
6. **Frame-rate work for trail M2** (feeds the existing item): 4.1, 4.2, 4.4, 4.5, 4.6, then 4.3.
7. **glTF import coverage** (S–M): 1.11, 1.12, 5.4.
8. **Test-suite consolidation** (M): 6.1, then the gaps in 6.2 as each area is touched.
9. **Smaller cleanups** as they're nearby: 5.5, 5.6, 5.7, 4.7.
