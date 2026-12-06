# Large worlds

The current plan for scaling past sandbox-sized scenes. This is a living doc. The lighting model ([rendering](rendering.md)) decides how many *lights* a scene can afford. This doc covers what decides how much *world* it can afford: how many objects, how much geometry and texture detail, and how far the play area extends.

## Where it is today

- Every view culls to its own frustum: the camera, each shadow view (and a spot's cone), each light-probe capture face. Bounds are a mesh's box from upload, tested in the world as a sphere and a world-axis box. Skinned meshes aren't culled ([ADR-0055](../decisions/0055-frustum-culling-and-instanced-batches.md)).
- Drawables that share a mesh, a material (bit-identical factors) and a pipeline are one instanced draw per view, their matrices in a storage buffer. `engine render --format json` reports draws, instances and culls per pass. The alley: 479 drawables in 89 main draws ([ADR-0055](../decisions/0055-frustum-culling-and-instanced-batches.md)).
- A reused context keeps its drawables, the frame's tables and each view's culling across frames, and keeps a shadow map while its view and casters are unchanged. What changed is found by comparing each drawable's components bit for bit. A static frame of the alley's 2,167 drawables costs ~0.75 ms of CPU and draws no shadow pass; a mover costs itself and the shadow views that see it ([ADR-0058](../decisions/0058-drawables-kept-across-frames.md)).
- Meshes can have levels of detail, generated at import (`engine import --lod`): needle cards and leaves pruned to a scaled-up subset, everything else simplified with meshoptimizer, ~1/4 the triangles a level. A `MeshRef.lod` lists them with the screen size each takes over below; the camera crossfades two levels with a dithered sample mask, shadows and probes switch outright. The trail's start view went from 353 ms to 24 ms ([ADR-0068](../decisions/0068-mesh-lod-generated-at-import-and-chosen-by-screen-size.md)).
- An object of 20,000 triangles or more also gets an impostor, baked at import as its last level: 8×8 views over the upper hemisphere in a color and a normal atlas, drawn on one camera-facing card, lit, shadowed and crossfaded like a mesh. The trail's full wood (1,399 firs) draws in 15–25 ms ([ADR-0069](../decisions/0069-impostors-baked-at-import-as-the-last-level.md)).
- Ground can be a heightmap terrain: a 16-bit grayscale PNG in the store (`engine import --heightmap`), a `Terrain` component cut into 64-cell chunks with five levels of detail each, chosen by screen-space error and crossfaded like mesh levels, with skirts hiding the cracks between levels. It's painted by up to eight layers laid on by per-layer masks with height blending, per-layer tiling with an anti-tiling second sample, and a macro variation. A `kind = "terrain"` collider is the same surface as a rapier heightfield. The trail's hill is 130 chunks, drawn within a millisecond of the mesh it replaced, and its tick fell from 2.4 to 0.34 ms without the 10,497 boxes ([ADR-0070](../decisions/0070-heightmap-terrain-with-blended-ground-layers.md)).
- The sun's shadows are four cascades out to `Camera.shadow_distance` (100 m by default), fading out past it ([ADR-0052](../decisions/0052-cascaded-shadow-maps.md)).
- `Transform.position` is `f32`. Precision error becomes visible jitter at roughly kilometer distances from the origin.
- The whole scene is loaded up front, with no streaming.

This is fine for `games/sandbox`. A dense realistic level will hit the draw-call and geometry limits first, then shadow coverage, then (for big open areas) precision and memory.

## Systems, in the order a growing world needs them

1. **Frustum culling.** Done ([ADR-0055](../decisions/0055-frustum-culling-and-instanced-batches.md)): per view, on the CPU, when the frame's draws are built. Cheap, and every later step assumes it. Since [ADR-0058](../decisions/0058-drawables-kept-across-frames.md) a view's culling is kept across frames: only a view that moved culls whole, and otherwise only drawables that changed are tested again. A spatial structure (a BVH or grid) for the views that do cull whole waits for tens of thousands of drawables.
2. **Instanced drawing.** Done ([ADR-0055](../decisions/0055-frustum-culling-and-instanced-batches.md)): one draw per mesh, material and pipeline a view sees, the model matrices in a storage buffer. Material factors stay uniform, so copies that differ only in a factor (tinted props) don't batch yet; the ADR's revisit list has the way on.
3. **Cascaded shadow maps.** Done ([ADR-0052](../decisions/0052-cascaded-shadow-maps.md)): shadow coverage that scales with view distance (see [rendering §5](rendering.md#5-shadows)).
4. **Mesh LOD.** Done for meshes ([ADR-0068](../decisions/0068-mesh-lod-generated-at-import-and-chosen-by-screen-size.md)): generated at import, pruning for aggregate detail and meshoptimizer for the rest, chosen by screen size, crossfaded by a deterministic dither. Authored levels (`MSFT_lod`) would fill the same `MeshRef.lod`. Impostors are done too ([ADR-0069](../decisions/0069-impostors-baked-at-import-as-the-last-level.md)): hemi-octahedral views baked on the CPU at import, the last level of anything over 20,000 triangles. What's left is wind on both and packing many objects' atlases together, for a world with many species.
5. **Occlusion culling.** Hierarchical-Z culling once interiors or dense cities make overdraw the bottleneck.
6. **Terrain.** Done for a terrain of a few hundred metres ([ADR-0070](../decisions/0070-heightmap-terrain-with-blended-ground-layers.md)): chunks with levels as kept drawables, skirts, per-layer masks with height blending, and a heightfield collider. What's left is a ground-snapping query in scenes, triplanar layers for cliffs, compressed or virtual textures, and clipmaps or a quadtree once a world streams.
7. **Camera-relative rendering / origin rebasing.** Render relative to the camera so GPU-side precision is local. Decide separately whether the simulation needs `f64` positions or periodic origin shifts. Take care with determinism and physics.
8. **Streaming.** Chunked world regions loaded and unloaded around the player, with assets loaded asynchronously. This touches the scene format (multi-file worlds), the asset store, and determinism (streaming must not change simulation results), so it gets its own ADR when it comes.
9. **GPU-driven rendering.** Culling and draw-list building in compute, with indirect draws. This is the long-term high end, and it builds on 1, 2 and 5.

## When to pull each in

Driven by the vertical slice and later games, not speculatively:
- 1–2 as soon as the slice has a few hundred objects (likely immediately with scanned props and vegetation).
- 3 as soon as the playable area exceeds the fixed shadow volume.
- 4–6 when frame time or memory says so.
- 7–9 only for genuinely large or open worlds.
