# ADR-0078: Instanced scatter, placements without entities culled by cell

- **Status**: accepted
- **Date**: 2026-12-07

## Context

The trail needs foliage by the ten thousand: its 3,408 ferns today, and a covered forest floor next (*trail P9, P19*). Each fern was an entity, a prefab part with its own `Transform` and `Grounded`. Ground cover was tried that way on 2026-12-07 (local branch `trail-p19-groundcover`): drawing it was cheap, but before phase 82 every entity cost the renderer every frame, and 1,332 patches along the verges took the trail's walk from 14 to 37 seconds of 137 dropping a frame.

Phase 82 (ADR-0077) made a still world cost nothing to sync, so the first step was to measure that again on current main (release, radv on an RX 9060 XT, 1280×720, five cameras, `render --frames 30`):

- the parked branch's 1,332 verge patches as entities: `cull` walking (`--moving`) +0.1 ms (2.19–2.27 → 2.28–2.38), standing +0.02, GPU +0.2–0.25. No longer expensive.
- a covered floor, 10,902 patches as entities (the branch's generator with the far floor kept): 22,937 drawables, `cull` walking +1.1–1.2 ms (to 3.30–3.46), standing +0.35, GPU +0.2–0.3.

What's left per entity is culling: every view (the camera, four sun cascades) tests every drawable's bounds and level each frame the camera moves. A dense floor doubles the drawables and adds a millisecond and more of CPU a frame, on a frame whose budget is already mostly GPU. And every placement as an entity also makes the world dump, the scene file and loading scale with it.

## Decision

**A `Scatter` component: one entity's mesh at many placements.** An entity with `Transform`, `MeshRef`, `Material` and `Scatter { placements, cell }` draws its mesh at each placement `p` at `p · Transform`. A placement is a position, a rotation and a uniform scale; in a scene file a row `[x, y, z]`, `[x, y, z, yaw]` or `[x, y, z, yaw, scale]` (radians about +Y). The placements are an `Arc<[ScatterPlacement]>`, so the renderer's kept copy (ADR-0058) never copies them and a change is a new `Arc`.

**Cells, not placements, are what the renderer keeps.** The placements are grouped into square cells `cell` metres on a side (64 by default), aligned to the world grid on x and z and ordered by z then x, so the grouping depends only on the placements. Each cell and level of detail is one drawable with a *cluster*: its placements' model matrices, their level spheres, and the box around their centres and range of radii. A cell's matrices are appended to the frame's model table after the drawables' own, so a visible-list entry, which the shaders already read as `models[visible[i] & 0xffffff]`, names one placement with no shader change. A table maps each appended model back to its cell, for the memos (ADR-0058) and the stats.

**A view culls a cell, then its placements.** A cell's drawable is tested like an entity: its box against the view (or a sun cascade's receivers, ADR-0076), its level band against the eye. Then:
- each placement's own bounds (the mesh's box at its model, as an entity there would have) are tested the same way;
- its level: the cell's screen-size bounds decide the whole cell (every placement in the band, or none, a margin of 1e-4 keeping rounding from deciding what a placement wouldn't), and only a cell straddling a switch chooses each placement's level, with `WorldLod::select`, the entity code.

So a scatter draws exactly what entities at its placements would: the same pixels, levels, crossfades and shadows, which the tests check across cell sizes, and with impostors. The cell tests make a cell out of view or at a level it doesn't draw cost one test; the placements' tests cost a few nanoseconds each, only in cells a view sees, and only on a frame a view moved (a still view's memo keeps what it saw).

**A scatter has no entities, so the rest follows from that.** It's a placement in prefabs, like `Transform` and `Grounded`: on a part that places a multi-part module it reaches every entity the module spawns. `Grounded` on a scatter settles each placement on the terrain at load (ADR-0074), its feet in the placement's space, and an error names the placement by index. Light probes don't see it. Components that would act once at the entity instead of at every placement (bodies, colliders, lights, sounds, cameras, animation, text, terrain, the first-person controller) are refused at load with a new registry declaration, `ComponentRegistry::exclude`, and `SCENE_COMPONENT_CONFLICT`. A skinned mesh is refused at render (`RENDER_INVALID_SCATTER`), as is a frame with more instances than a visible-list entry can index (`RENDER_TOO_MANY_INSTANCES`, 2²⁴).

**A dump shows a summary.** `Scatter` serializes as `{placements, cell, bounds, digest}`: the count, the box around the positions, and an FNV-1a digest of every placement's bits and the cell. A dump stays a few lines for ten thousand placements, and `engine test` still diffs every bit.

**Found on the way: the model table is kept, not rebuilt.** Each frame the draw buffers copied the whole model table and uploaded it. With 10,000 more matrices that was most of a standing frame's `cull`. The table is now shared (`Arc`) with a generation, and uploaded only when it changes: the trail standing went from 0.18 to 0.06 ms of `cull`, with or without a scatter. A rebuilt scatter cell rebuilds the tables whole (a mover's in-place patch is for entities).

## Alternatives considered

- **Keep entities, and make culling cheaper** (a bounding-volume hierarchy, or SIMD). The dense floor's cost is per entity in every view, and the dump, the scene file and loading would still scale with the placements.
- **One drawable for the whole scatter, culled per placement every frame.** Simplest, but the CPU would again be per placement in every view; with cells, a cascade or a camera that sees a few cells tests those.
- **Cells drawn whole, without testing their placements.** Measured on the trail's ferns: ~20% more instances in the main pass and ~70% more in the shadows, as every placement of a cell partly in view was drawn. Testing each placement in a visible cell costs ~0.05–0.1 ms of `cull` walking and makes the scatter draw exactly what entities would.
- **GPU-driven culling** (a compute pass writing the visible list and indirect draws). It's the large-worlds backlog item, and the right one when the GPU limits a frame; for now the CPU per cell is far under the frame's GPU time, and this keeps one culling path and byte-identical output.
- **Placements as a mesh asset in the store** (an instance buffer imported like a mesh). The scene couldn't be edited or generated as text, and `Grounded` needs the placements at load.
- **Every placement in the dump.** Thousands of rows in every `inspect`, for what a digest already compares.

## Consequences

- **The trail's ferns are four scatters** (one per variant, 835–866 placements each) instead of 3,408 entities: 12,035 → 8,771 drawables, 14,037 → 10,633 entities. Each camera's image differs from the entities' in 0.02–0.18% of its pixels, by a mean of at most 0.003 of 255 (the turns are written as yaw now, to 5 decimals, not as a quaternion), with identical draw and instance counts. Walking (`--moving`, five cameras) `cull` goes 2.08–2.16 → 1.59–1.81 ms; standing and the GPU are unchanged; in `play`, `cull` 2.05 → 1.65 ms.
- **A dense floor costs per cell.** The 10,902-patch floor as four scatters (64 m cells) adds 0.1–0.15 ms of `cull` walking and none standing, against +0.8 ms as entities (with the kept model table). Cell size barely matters from 32 to 512 m on the trail; 8 m cells cost as much as entities (measured before the placements were tested one by one).
- **Campsite and alley renders are byte-identical** to the previous binary's (ticks 60 and 720, `stats` too, `scatter_cells` 0), and so is the trail before its ferns moved.
- **A scatter is drawn, nothing else.** Placements don't collide, can't be queried, and a script sees only the summary (it can replace the whole scatter). Something to touch, pick up or collide with is still an entity.
- **Light probes don't see a scatter.** A dense floor would cost every probe capture, and probes (ADR-0054) light rooms, not forest floors.

## Revisit when

- Something needs to collide with a scatter (a wood of saplings to walk into): colliders per placement, built in physics from the same rows.
- A scatter changes often (wind uses a vertex displacement and doesn't): patch a changed cell's matrices in place instead of rebuilding the tables.
- The GPU, not the CPU, limits a frame drawing foliage: GPU-driven culling of the same cells.
- Placements need per-instance variation beyond a mesh's (tint, a seed for wind): a per-placement value alongside the matrix.
