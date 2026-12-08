# ADR-0077: Change stamps in the ECS, and a sync that skips what nothing wrote

- **Status**: accepted
- **Date**: 2026-12-07

## Context

ADR-0058 kept the drawables across frames and found what changed by comparing: every frame, each drawn entity's `Transform`, `MeshRef`, `Material` and `JointPalette` (or `Terrain`) were compared bit for bit with the cache's copy. That was ~0.1 µs an entity on the alley. On the trail it's ~400 ns an entity, mostly reads of the asset hashes' heap strings (a fir's `MeshRef` has five levels of detail, each with hashes), so `extract` took ~4.5 ms for ~11,900 entities whether anything moved or not. `prepare` took another ~1.4 ms on an unchanged frame: it walked every drawable to find the pipelines they need (~1.2 ms of hash lookups) and to find unprepared ones. One moving drawable cost more again: the frame's tables (models, materials, classes, bounds) were rebuilt whole, ~1.2 ms more. That's ~6 ms of a 16.7 ms frame before anything is drawn (*trail P22*), and the trail's ground cover, tried as ~1,300–4,500 more entities, made it worse (*trail P19*).

ADR-0058 turned dirty flags down because they can miss a change: a script writing a component, a tool editing the world, a component replaced whole. The constraint stands: nothing that writes a component may be able to leave the renderer stale, and output must stay byte-identical, a reused context drawing what a fresh one does.

hecs has no change detection. Its `ChangeTracker` compares, as ADR-0058 did. Every mutable access in hecs does go through a few places, though: the `&mut T` fetch every query uses, the `RefMut` of a single entity's component, a mutable column, `get_unchecked`, and the insert that writes a component's bytes.

## Decision

**Change stamps in the ECS, from a vendored hecs.** hecs 0.10.5 is vendored at `vendor/hecs` and patched into the workspace (`[patch.crates-io]`), with three stamps (`vendor/hecs/WEFT.md`):
- A *change stamp* is a number from one process-wide counter, so a later change has a greater one and no two archetypes, in any worlds, share one.
- Each archetype has a **structure stamp**, replaced when an entity is added, removed or moved: the same stamp means the same archetype with the same entities in the same rows.
- Each column, and each row of it, has a stamp replaced whenever that component is **handed out mutably or written**: by a query with `&mut T` (each row it yields), `World::get`/`EntityRef::get` with `&mut T`, a mutable column (every row), `get_unchecked`, or an insert. A row's stamp moves with its component when another entity takes its place.

It marks access, not writes: a query that hands out every `Transform` and writes none still marks them. The marks are a counter increment per query per archetype and a store per row handed out. Nothing reads them but the renderer; they're never in a world dump, and nothing in the sim depends on them.

**The sync reads the stamps first** (`DrawableCache::sync`, `drawables.rs`). It keeps each drawn archetype's structure and column stamps, and a stamp taken when it last read the world.
- If every drawn archetype's stamps are what they were, nothing drawn can have changed: the sync returns at once (~10 µs on the trail).
- Otherwise an entity is untouched when its archetype has the same structure stamp and, for each drawn column whose stamp moved, its row's stamp is no newer than the last sync. Untouched entities aren't compared. Every other entity is compared bit for bit as before (ADR-0058), since a column handed out may not have been written.
- Everything else is unchanged: in-place rebuilds, the full rebuild when entities change, generations, stamps per drawable, validation, the cache emptied on an error.

**What's derived follows only what the sync rebuilt.** The sync records which drawables it rebuilt in place (`Changed`), with their old interned numbers, or that anything may have changed.
- `prepare` prepares only those (or every drawable after a rebuild, an eviction or an error).
- The pipelines the drawables need are kept with the list they're for, and grow by the rebuilt drawables' needs. A pipeline is never dropped once built, so keeping what earlier drawables needed changes nothing drawn.
- **The tables are patched, not rebuilt,** when each rebuilt drawable keeps its interned material and classes, which is what a mover does: its model matrix, bounds and band of screen sizes are written in place, every material and class keeps its number, and the tables are exactly what a rebuild would make. Anything else (a changed material, mesh or visibility) rebuilds them as before.
- Joint buffers and terrains no longer drawn are looked for only after a sync that could have dropped one, not every frame.

## Alternatives considered

- **Keep comparing, but cheaper** (interning asset hashes as shared `Arc<str>` compared by pointer). It would cut the comparison several times, but a still world would still cost every entity every frame, and it changes the component types every crate and scene uses.
- **Dirty flags set by the writers** (ADR-0058's rejected option): a system or script calls something to mark what it wrote. Any writer that forgets leaves the renderer stale. Marking inside hecs covers every safe way to write a component.
- **Column stamps only.** The first version had them, and it was enough for a still world, but the trail keeps ~12,000 drawables in one archetype, so one moving entity had the whole archetype compared again (4.7 ms). Row stamps make a mover cost itself.
- **A fork on GitHub, or upstreaming.** Vendoring keeps the patch reviewed with the code that relies on it, and needs no network or second repository. Offering it upstream is still open.
- **Moving to an ECS with change ticks** (bevy_ecs, flecs). Far more churn than the ~150 lines of patch, for one feature.

## Consequences

- **Measured on the trail** (release, radv on an RX 9060 XT, 1280×720, the start view, medians of 30 frames on a reused context; milliseconds before → after):
  - `render --frames 30`, standing: extract 4.47 → 0.008, prepare 1.49 → 0.033, cull 0.29 → 0.18. Walking (`--moving`): extract 4.62 → 0.011, prepare 1.51 → 0.044; cull stays ~2 ms, as every view re-culls.
  - One fir moving every frame (a temporary bench): extract 4.90 → 0.10, prepare 2.60 → 0.04, render CPU without the readback 8.7 → 1.2.
  - `trail play` standing, 900 ticks in a window: extract 4.67 → 0.012, prepare 1.86 → 0.02, the joint and terrain sweep 0.20 → 0; render CPU before `submit` ~9.0 → ~2.4 ms. The alley in play: extract 0.40 → 0.06, prepare 0.15 → 0.03.
- **Output is unchanged.** Renders of the campsite, the alley (at ticks 60 and 720) and the trail (four cameras, and `--moving`) are byte-identical to the previous binary's, with identical `stats`; world dumps of all three are byte-identical. A reused context still draws what a fresh one does, now also after writes through `query_mut`, an entity reference, a whole-component insert and a mutable column.
- **Every component costs a stamp a row**: 8 bytes per entity per component, and a store per row a mutable query yields.
- **A still world costs nothing to sync, and a mover costs about itself.** Entities added or removed still cost a rebuild of the list (O(drawables)), and the views' memos still scan every drawable's stamp when anything changed.
- **A vendored dependency.** A newer hecs means re-applying the `weft:` changes. A component written through `unsafe` raw pointers, bypassing hecs's accessors, would not be seen; nothing in the engine does that.
- **The trail's standing camera isn't still.** The first-person capsule settles by a fraction of a millimetre every tick, so in `play` the camera moves every frame and every view re-culls (~2 ms of `cull`). That's the controller, not the sync.

## Revisit when

- Creating or removing entities every frame becomes common (particles as entities, spawning projectiles): make the list rebuild incremental too.
- A system hands out a drawn column every tick without writing most of it, so many rows are compared each frame: narrow its query, or mark writes rather than access (a wrapper type), if comparing them shows in the readout.
- hecs gains change detection upstream, or the engine moves to another ECS: drop the vendored copy.
