# Large worlds

The current plan for scaling past sandbox-sized scenes. This is a living doc. The lighting model ([rendering](rendering.md)) decides how many *lights* a scene can afford. This doc covers what decides how much *world* it can afford: how many objects, how much geometry and texture detail, and how far the play area extends.

## Where it is today

- Every drawable gets a draw call every frame, with no culling, batching, or instancing (`gpu.rs` `draw()`).
- No LOD. Meshes render at full detail at every distance.
- The sun's shadows are four cascades out to `Camera.shadow_distance` (100 m by default), fading out past it ([ADR-0052](../decisions/0052-cascaded-shadow-maps.md)). Every shadow view culls its casters by bounding sphere.
- `Transform.position` is `f32`. Precision error becomes visible jitter at roughly kilometer distances from the origin.
- The whole scene is loaded up front, with no streaming.

This is fine for `games/sandbox`. A dense realistic level will hit the draw-call and geometry limits first, then shadow coverage, then (for big open areas) precision and memory.

## Systems, in the order a growing world needs them

1. **Frustum culling.** Bounding volumes per mesh, tested in `extract_scene` before any uniforms are built. This is cheap, and every later step assumes it.
2. **Instanced drawing.** Group identical mesh+material pairs into one instanced draw, with per-instance data in a storage buffer (this lines up with the bind-group restructuring in [rendering](rendering.md#where-its-going)). Essential for vegetation, rocks, and debris.
3. **Cascaded shadow maps.** Done ([ADR-0052](../decisions/0052-cascaded-shadow-maps.md)): shadow coverage that scales with view distance (see [rendering §5](rendering.md#5-shadows)).
4. **Mesh LOD.** Several detail levels per mesh, chosen by screen-space size, either generated at import (mesh simplification, for example via `meshopt`) or authored. Impostors (camera-facing baked billboards) for the farthest vegetation and props.
5. **Occlusion culling.** Hierarchical-Z culling once interiors or dense cities make overdraw the bottleneck.
6. **Terrain.** A dedicated heightmap terrain (chunked, LOD'd, splat-material) rather than giant meshes.
7. **Camera-relative rendering / origin rebasing.** Render relative to the camera so GPU-side precision is local. Decide separately whether the simulation needs `f64` positions or periodic origin shifts. Take care with determinism and physics.
8. **Streaming.** Chunked world regions loaded and unloaded around the player, with assets loaded asynchronously. This touches the scene format (multi-file worlds), the asset store, and determinism (streaming must not change simulation results), so it gets its own ADR when it comes.
9. **GPU-driven rendering.** Culling and draw-list building in compute, with indirect draws. This is the long-term high end, and it builds on 1, 2 and 5.

## When to pull each in

Driven by the vertical slice and later games, not speculatively:
- 1–2 as soon as the slice has a few hundred objects (likely immediately with scanned props and vegetation).
- 3 as soon as the playable area exceeds the fixed shadow volume.
- 4–6 when frame time or memory says so.
- 7–9 only for genuinely large or open worlds.
