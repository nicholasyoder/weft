# ADR-0058: Drawables kept across frames, change found by comparing bits, shadow maps kept while their casters hold

- **Status**: accepted
- **Date**: 2026-12-04

## Context

ADR-0055 made every drawable one instance of a batched draw, but each frame still rebuilt everything on the CPU: gathering every drawable from the ECS (cloning its material's hashes), looking its mesh and textures up, building its class keys, then culling it against every view (the camera, 34 shadow views on the alley). The alley's cross street (*alley P46*) took it to 2,167 drawables and 14.7 ms a frame on radv at 1280×720, so the cost was put down to the CPU's per-drawable work. None of the alley's drawables move.

Profiling it first (the start view, a reused `RenderContext`, offscreen with readback, GPU timestamps around each pass) showed the CPU was only part of it:

| | ms |
|---|---|
| gather and validate drawables (`extract_scene`) | 0.8 |
| the light probes' capture key, rebuilt from every drawable seen | 0.25 |
| prepare: mesh and texture lookups, model matrix, world bounds | 0.6 |
| main classes and materials (`DrawKey` hashing) | 0.3 |
| shadow classes, cull and batch, 34 views | 0.8 |
| encoding, then wgpu's `finish` and `submit` | 1.5 |
| **CPU, in all** | **~4.3** |
| GPU: the 34 shadow passes | 2.4 |
| GPU: the main pass | 2.6 |
| GPU: bloom and tone map | 0.25 |
| GPU: copying the frame out for readback (offscreen only) | 4.5 |

The shadow passes redrew the same depth every frame, and the CPU redid the same work. The readback copy is PCIe transfer to host memory on this machine (a constant 4.49 ms, about 820 MB/s, the same with a reused buffer). A windowed frame doesn't have it.

The constraints were ADR-0055's. Output must stay byte-identical, including across frames on a reused context, and determinism is a hard rule. A cache must not be able to go stale whatever changed the scene: a system moving something, a light switching on, nightfall's environment, a probe recapture.

## Decision

**A `DrawableCache` in the `RenderContext` keeps the drawables and what's derived from them** (`drawables.rs`). Each frame, `extract_scene` syncs it with the world.

**Change is found by comparing, not by marking.** The cache keeps a copy of each drawable's `Transform`, `MeshRef`, `Material` and `JointPalette`, and compares the world's with them every frame, floats by their bits (`-0.0` isn't `0.0`, a NaN equals itself). The structs are destructured in the comparison, so a field added later can't be left out. Nothing has to report a change, so no system, script or tool can leave the cache stale.
- If the entities are the same, in the same query order, the comparison happens in place, and a changed drawable is rebuilt and validated in place. Otherwise the list is rebuilt, keeping every unchanged entry. A component added elsewhere reorders the query without changing the list.
- A drawable that fails validation empties the cache and fails the frame, every frame until it's fixed.

**Generations key everything derived.** A generation is a number handed out once per process (`fresh_generation`), so equal keys mean equal inputs, across contexts too.
- Each drawable has a *stamp*, the generation it was built in, kept while it's unchanged.
- `structure` is replaced when an entity is added or removed, `list` when anything changes, and `probe_seen` when a drawable the probes see changes.

**What's kept, and what it's keyed on:**
- **GPU state** (`Prepared`: buffers, texture bind group, model matrix, world bounds), per drawable, until it changes. If preparing evicts a mesh or texture set from the context's LRU caches, which a kept drawable may still hold, every drawable is prepared again in order, as every frame did before.
- **Interned classes** (`DrawIds`): each drawable's material (by bits) and its main and shadow draw keys, as numbers interned when it changes. The interners are dropped whole when the sample count changes or they grow well past what's used.
- **The frame's tables** (`FrameTables`: models, the material table, each drawable's class in the main and shadow passes, bounds), rebuilt only when `list` or the sample count changes. A rebuild numbers materials and classes in first-use order through plain arrays, exactly as `FrameDraws::material` and `Classes::id` do, so the material table and batch order are the same as a fresh frame's.
- **Each view's culling** (`ViewMemo`, per slot: the camera, the frame's `i`th shadow view). Each memo holds the drawables that pass, in drawable order.
  - If its view (view-projection and cone, as bits) and `structure` are unchanged, only drawables stamped since the memo was last brought up to date are tested again.
  - Its batches are replayed while the tables' id holds.
  - A new view, or moved indices, culls it whole.
- **The light probes' capture key** is the probes, `probe_seen` and the lights, in place of every seen drawable's bytes. It still recaptures exactly when something the capture sees changes, or more often, never less.

**A shadow map layer isn't drawn again while it holds what it would draw.** Each layer, a sun cascade or a local view, records what it holds once the frame that drew it is encoded: the view and cone as bits, and the stamps of the casters it saw, in drawable order. A frame whose key for a layer matches skips that pass. A depth-only pass with a `Less` test keeps the nearest depth whatever order its casters draw in, so its content depends on nothing else. A cutout's alpha test uses the caster's own material and textures, which its stamp covers. A probe capture draws into the same layers, so it clears the record, and so does reallocating them. The cascades are texel-snapped (ADR-0052), so a camera move that crosses no texel keeps them too. `RenderStats` still counts every view's batches, so `stats` doesn't change.

**Passes skip redundant state.** A small tracker sets the pipeline, a bind group (with its offsets) or the vertex and index buffers only when they differ from what's bound. WebGPU keeps bind groups across pipeline changes, so nothing drawn changes.

## Alternatives considered

- **Dirty flags or change ticks** (a system marks what it changed, or hecs's archetype change tracking). The comparison costs about 0.1 µs a drawable and can't miss a change. Flags can miss one: a script writing a component, a tool editing the world, a component replaced whole.
- **A static/dynamic split**, keeping movers out of the cached batches. Batching would then depend on history: a fresh frame groups and orders differently, which changes depth ties (ADR-0055), so a reused context wouldn't draw what a fresh one does.
- **A BVH or grid for culling.** With memos, only the views that moved re-cull from scratch (the camera and the cascades, 0.3 ms on the alley), and a mover re-tests only itself. A spatial structure would need its own invalidation. Revisit at tens of thousands of drawables.
- **Keying a shadow map on one casters generation for the whole scene.** It's simpler, but one moving caster then redraws all 34 views, not just the ones that see it (0.8 ms against 2.4 ms of GPU).
- **Render bundles for kept views.** Their bind-group offsets and visible-list ranges move when an earlier view changes. Skipping the pass entirely is better.
- **A persistent readback buffer.** Tried: the copy's 4.49 ms didn't move. It's transfer, and only offscreen renders pay it.

## Consequences

- **Measured on the alley** (radv, RX 9060 XT, offscreen with readback, medians of 30 frames on a reused context, 1280×720):
  - Start view: 15.2 → 8.6 ms. Gate: 14.5 → 8.2. Long: 15.3 → 9.0. At 64×64: 6.9 → 1.2 ms.
  - Paired runs on a loaded machine (another process using the CPU): start 17.0 → 9.3, gate 16.1 → 8.7, long 17.0 → 9.5. Camera moving every frame: 17.0 → 11.5. One caster moving every frame: 16.9 → 10.6. Both: 16.9 → 11.7.
  - Per frame, static: CPU ~4.3 → ~0.75 ms (sync 0.22, `finish` 0.27, submit 0.1), and GPU shadows 2.4 → 0 ms.
  - Camera moving: the cascades redraw (1.5 ms GPU) and the main view and cascades re-cull (0.3 ms).
  - One caster moving: tables 0.08 ms, culls 0.3 ms, and 0.8 ms of GPU for the shadow layers that see it.
  - What's left of a static frame is the main pass (2.6 ms) and the offscreen readback copy (4.5 ms). A windowed frame has no readback, so the alley's start view costs ~4 ms static and ~6–7 ms walking.
  - Lavapipe: 4.46 → 3.90 s, on the loaded machine; it's bound by fill.
- **Output is unchanged.** All goldens pass. The alley's start, gate and long views at ticks 720 and 10800 are byte-identical to the previous binary, with identical `stats`. A reused context's frame equals a fresh one's in every bench mode (static, moving camera, moving caster).
- **One-shot renders gain nothing and lose nothing:** a fresh context fills the cache once.
- **Memory:** a copy of each drawable's components, its `Prepared`, a memo per view (its seen list and stamps), and the interners.
- **A mover still costs a table rebuild:** O(drawables) array work, ~0.1 ms at 2,000. It doesn't cost a full re-cull or redrawing every shadow map.
- **An animated material** adds an interned material each frame it changes, until the interners are dropped and rebuilt.

## Revisit when

- A scene has tens of thousands of drawables, or many movers. Then consider a spatial structure for the views that re-cull whole, incremental tables, or culling on the GPU (large worlds, step 9).
- Something writes a shadow layer outside the frame and the capture. It must then clear `RenderContext::shadow_layers`.
- The cascades refit every frame while walking (1.5 ms of GPU). Then consider caching the far cascades, which move least (rendering.md's "later").
