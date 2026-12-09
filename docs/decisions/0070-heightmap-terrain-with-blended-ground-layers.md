# ADR-0070: Heightmap terrain, drawn in chunks and painted with blended ground layers

- **Status**: accepted
- **Date**: 2026-12-05

## Context

The trail's hill was a generated mesh: a Python script evaluated a height function on a 1 m grid, wrote a 256,000-triangle glTF with one tiled ground texture, and imported it (*trail P1*). The path was a second mesh, a ribbon 3 cm above a cut bench, so it read as a paved strip laid on the floor with hard straight edges (*P3*). The floor's 1.5 m tile showed as bands on the far slopes (*P11*). The ground's collision was 10,497 tilted boxes, a third of the scene's lines and nearly all of a 2.3–2.8 ms tick (*P2, P7*), and the capsule stalled at their seams on steep slopes unless `step_height` was raised (*P4*). Nothing could ask the ground its height at a point (*P8*). The campsite has the same need on a smaller scale: its ground is a 400 m plane, and its edge only hides because it's far away (*campsite P11*).

The constraints are the engine's usual ones. `render` is deterministic and a reused context draws what a fresh one does (ADR-0058). Scenes are written by hand and by tools, and everything they reference is a content hash in the store. Ground materials are scanned PBR sets (Poly Haven ships color, normal, ARM and displacement maps). Lighting has to match meshes exactly: the same sun, cascades, probes and IBL. And the work had to fit one phase, with skinned meshes and water out of scope.

## Decision

### The heightmap: a 16-bit grayscale PNG in the store

`engine import --heightmap <file>` (`weft_import`'s `heightmap: true`) stores a heightmap. A 16-bit grayscale PNG is stored byte for byte, so its hash is the file's sha256. Anything readable as gray (8-bit gray, or color whose channels are equal) is widened to 16 bits and stored as a 16-bit grayscale PNG. A color image, a side under 2 or over 8,193 samples (`MAX_HEIGHTMAP_SIDE`), or a blob that isn't a 16-bit grayscale PNG when loaded fails with `ASSET_HEIGHTMAP_ERROR`. `--heightmap` with `--prefab`, `--kit` or `--lod` is `IMPORT_INVALID_OPTIONS`. The response adds `heightmap_hash` and `heightmap_samples: [width, depth]`, and the fragment is a ready `Terrain` entity with a collider, one metre a sample.

A PNG keeps the store's one image path: `image` decodes it, it compresses well (the trail's 641 × 801 heights are 0.84 MB), and any tool writes one. A raw `.r16` would need its size stated beside it, and EXR float heights would be a second decoder for no precision a 16-bit map lacks at these scales (the trail's 59 m range is 0.9 mm a step).

`engine_assets::TerrainGrid` is the one interpretation of the heights. Sample `(c, r)` sits at `x = -size[0]/2 + c·size[0]/(w−1)`, `z = -size[1]/2 + r·size[1]/(d−1)`, its height `height_range[0] + v/65535 · (height_range[1] − height_range[0])`. Each cell is split along the diagonal rapier's heightfield uses. `height_at(x, z)` and `normal_at(x, z)` read that same surface. The renderer, the collider and the trail's generator all use it.

### The component: `Terrain`

```toml
[[entity]]
name = "ground"
components.Transform = {}
components.RigidBody = { body_type = "fixed" }
components.Collider = { shape = { kind = "terrain" } }
[entity.components.Terrain]
heightmap = "<hash>"
size = [320.0, 400.0]            # metres along x and z, corner sample to corner sample
height_range = [-5.0, 54.0]      # metres at 0 and at 65535
macro_variation = 0.35           # 0 to 1; 0.3 by default
layers = [
  { texture = "<hash>", normal_texture = "<hash>", arm_texture = "<hash>", tile = 1.5 },
  { texture = "<hash>", normal_texture = "<hash>", arm_texture = "<hash>", height_texture = "<hash>",
    tile = 2.0, mask = "<hash>", height_blend = 0.7 },
]
```

`Terrain` lives in `engine-types` (re-exported by `engine-core`) because both the renderer and physics read it. Its fields: `heightmap`, `size`, `height_range`, `layers` (1–8), `macro_variation`, and `casts_shadow`, `in_light_probes` and `visible`, all three defaulting to true as on `MeshRef`. A layer has a linear `color` tint, optional `texture` (sRGB), `normal_texture`, `arm_texture` (occlusion, roughness, metallic) and `height_texture`, a `roughness` and `normal_scale` multiplier, a `tile` in metres, a `mask`, and `height_blend` (0–1). The first layer covers everything and has no mask. Every later layer has one: a grayscale image stretched over the whole terrain, 0 none and 1 all.

The entity's `Transform` places and turns the terrain, and its scale must be 1, since `size` and `height_range` are the extent. A scaled terrain is `RENDER_INVALID_TERRAIN`. The registry requires a `Transform` (ADR-0064). Loading rejects a non-positive size, an inverted or non-finite range, no layers or more than eight, a mask on the first layer or none on a later one, values out of range, and unknown keys (`SCENE_COMPONENT_ERROR`).

Layers by mask, bottom up, instead of a splat map's four channels. A mask per layer is a grayscale PNG a generator or a paint tool writes directly, at the resolution that layer needs. A path wants 0.25 m texels, needle drifts much less. Layer order decides what lies on what, so two masks never have to sum to one.

### Drawing: chunks with levels, as meshes have

The heightmap is cut into chunks of 64 × 64 cells. Each chunk is a drawable per level of detail in `DrawableCache` (ADR-0058), its level `k` taking every `2^k`th sample, up to five levels. The cache's sync walks a second query, `(Transform, Terrain)`, beside the meshes'. Its spans are keyed by entity and kind, so an entity's terrain and mesh drawables are kept and compared separately. Geometry is built once per heightmap and extent, shared between entities and frames, and dropped when nothing draws it.

- **Levels by screen-space error.** Each chunk-level's error is the most it moves the surface from the full grid, made monotone over the levels, with a floor of 1 mm·2^k. A level takes over below the screen size at which that error is one pixel at a 1080-line reference (`below = 2·r·tol/(e·1080)`), with consecutive switches at least `LOD_MIN_RATIO` apart. These are `LodBand`s, so the camera crossfades a chunk's two levels with the same dithered sample masks as a mesh (ADR-0068), and shadows and probes switch outright from their own eyes.
- **Culling.** Each chunk-level has its own bounding sphere and box, so a view culls chunks like any drawable.
- **Cracks.** Where a fine chunk meets a coarse one, the coarse edge skips samples and leaves slivers open. Every chunk edge that faces another chunk hangs a vertical skirt, wound both ways, down by the terrain's largest coarsest-level error plus 0.1 m. That covers any gap a neighbour's level can open. The terrain's outer edges have no skirt. Stitching (matching edge vertices to the neighbour's level) was rejected: it makes a chunk's mesh depend on its neighbours' levels, which multiplies the geometry or rebuilds it per frame. A skirt is static and invisible from above the surface.
- **The same triangles as the collider.** Every level splits cells along rapier's diagonal, so level 0 is exactly the collider's surface, and a camera standing on the ground never sees it float or sink.

### Painting: `terrain.wgsl`

The terrain has its own shader module: the shared bindings, `shader.wgsl` and `pbr_fragment.wgsl`, then `terrain.wgsl`. It builds a surface (base color, normal, roughness, metallic, occlusion) and lights it with the same `direct_light` and `image_based_lighting` as a mesh, so the sun, the cascades, the local lights, the probes and the IBL treat it the same way. Its material group holds the layers' texture arrays (color sRGB, normal with the layer's height in alpha, ARM, and the masks), the heightmap's normals, a clamp sampler and the terrain's numbers. Layers without a texture get white, a flat normal at mid height, or ARM (1, 1, 0). Layer textures are resized to a common size of at most 1,024, and masks to at most 4,096.

- **Normals.** The heightmap's smooth normal at every sample is precomputed into an `Rgba16Float` texture with a mip chain of renormalized averages, and sampled per pixel. A side with more samples than the GPU's largest texture (8,193 on an 8,192 device) gets as many texels as fit, laid corner to corner over the same extent, each the samples' normals around it interpolated and renormalized; the shader samples by the texture's size, not the grid's. A chunk's coarse level then shades like the full grid, and a level switch doesn't change the lighting. The layers' normal maps tilt it in a frame whose tangent is +X.
- **Height blending.** Layer `i` is laid over what's below with weight `smoothstep(0, 1, m·(1+k) − k·(1−e))`, where `m` is its mask, `k = 8·height_blend` and `e = (h_i − h_below + 1)/2` compares its height with the surface below. Along a mask's edge the higher surface shows first, so stones poke out of leaves and needles settle into the gaps between them. With `height_blend = 0` it's a plain crossfade. A layer's height comes from `height_texture`, else its ARM occlusion (crevices are low), else mid-gray.
- **Per-layer tiling, and breaking it.** Each layer tiles in world metres at its own `tile`. A second sample, scaled by 0.29 and turned, gives a brightness relative to the texture's mean (its last mip), which modulates the first sample so its repeats don't line up across a slope. Textures are sampled with explicit gradients, so a layer whose mask is 0 at a pixel is skipped there without breaking mip selection.
- **Macro variation.** Two octaves of value noise, at 23 m and 61 m, shift the brightness and warmth, scaled by `macro_variation`. The noise hashes integer lattice points with fixed integer arithmetic, so it's the same on every driver.
- **Shadows and probes.** A terrain chunk casts through the shared depth-only pipeline (`casts_shadow = false` opts out). Light probes capture it with `fs_capture_terrain` unless `in_light_probes = false`. A `visible = false` terrain draws nothing but still collides.

### The collider: `kind = "terrain"`, now

The brief's choice was whether to make the terrain solid in this phase or leave it to trail M2. It's done now: the terrain made the box fit's generator code obsolete, and keeping 10,000 boxes in step with a drawn heightmap would have meant porting the box fit to the new surface only to delete it a milestone later. It's small. `ColliderShape::Terrain {}` builds rapier's heightfield from the same `TerrainGrid`, with `FIX_INTERNAL_EDGES` so a capsule crossing cells takes the surface's normal, not an edge's. That's what removes the seams of *P4*. It needs a `Terrain` on the entity, a `fixed` body, a scale of 1 and a zero offset (`PHYSICS_INVALID_COLLIDER` otherwise). Physics reads the heightmap from the `AssetsDir` resource, which every CLI and MCP operation inserts. A `Sim` built in Rust without one fails with `PHYSICS_NO_ASSET_STORE`, and a missing or bad heightmap with its asset code (`ASSET_NOT_FOUND`, `ASSET_HEIGHTMAP_ERROR`).

The height-and-normal query (*P8*) is half done. `TerrainGrid::height_at` and `normal_at` exist in Rust, and the trail's generator places props with the same triangulation. A scene can't yet snap a placement to the ground at load. That stays in trail M2.

### Stats

`render --format json`'s `stats` gains `terrain_chunks`, the chunks of every visible terrain. `drawables` counts mesh entities plus terrain chunks. In each pass, a terrain chunk is one thing, counted in `instances`, `culled`, `levels` and `faded` like a mesh entity's part.

### Failure codes

- `ASSET_HEIGHTMAP_ERROR`: not a heightmap (color, the wrong size, not a 16-bit gray PNG in the store).
- `IMPORT_INVALID_OPTIONS`: `--heightmap` with another layout option.
- `SCENE_COMPONENT_ERROR`: a bad `Terrain` table. `SCENE_MISSING_COMPONENT`: a `Terrain` without a `Transform`.
- `RENDER_INVALID_TERRAIN` (`context.entity`): a scaled or non-finite `Transform`, or a terrain that fails validation when built in Rust.
- `RENDER_ASSET_ERROR`: a heightmap, mask or layer texture the renderer can't load.
- `PHYSICS_INVALID_COLLIDER`: a terrain collider without a `Terrain`, on a non-fixed body, scaled, or offset. `PHYSICS_NO_ASSET_STORE`: no store to read the heightmap from.

### Determinism

Everything is a pure function of the stored bytes: chunking, errors, bands, skirts, the normal texture and every mip are computed on the CPU in a fixed order, and the shader's noise is integer hashing. Terrain geometry and material bind groups are cached by content (the heightmap and extent, and the terrain's fields serialized), so a reused context draws what a fresh one does. A test checks this over three views.

## Alternatives considered

- **Keep generating meshes, with vertex-color blending.** No new engine code, but the blend resolution is the vertex spacing (1 m), too coarse for a 1.6 m path's edge, and nothing would improve P2, P7 or P8.
- **A splat map (RGBA weights for four layers).** Standard, but it caps layers at four per texture, forces the weights to sum to one, and gives every layer the same resolution. Per-layer masks fit a generator better and cost one more texture fetch a layer.
- **Geometry clipmaps or a GPU-tessellated quadtree.** They scale to kilometres. The trail is 320 × 400 m, where 130 chunks with five levels each are well within what the kept-drawable path handles, and chunks reuse culling, crossfades and stats as they are. Revisit for streaming worlds.
- **Stitched edges instead of skirts.** No hanging geometry, but neighbour-dependent meshes (above).
- **Vertex normals.** Cheaper, but a coarse level's normals would shade visibly differently from the full grid's, and level switches would flicker the lighting.
- **Triplanar mapping for steep faces.** It removes stretching on cliffs, at three times the fetches. The trail's steepest ground is ~35°, where planar mapping stretches less than 25%. Revisit with cliffs.
- **Displacement or parallax from the height maps.** It would give stones real relief at grazing angles. The heights are used for blending only, for now.
- **The collider at M2, as first planned.** Explained above: the box fit would have needed porting to the new surface first.

## Consequences

- **Trail, before → after** (release, radv on an RX 9060 XT, 1280×720, medians on a reused context): load 0.44 → 0.22 s; 24,535 → 14,037 entities; 12,626 → 2,130 colliders; a tick 2.42 → 0.34 ms; the whole-trail walk test ~25 s → ~5 s in release, ~35 s in debug. GPU frames are within a millisecond of the mesh ground: start 20.5 → 21.1 ms, switchback 26.4 → 26.9, down 24.0 → 24.4, top 24.8 → 25.2, tread 24.5 → 25.3, walking 48.3 → 49.4. The hill is 130 chunks. `scenes/hillside.toml` shrinks from 4.65 MB to 1.80 MB. The referenced store changes from 811.0 to 811.8 MB: the meshes' 9.4 MB went, and the heightmap (0.84 MB), three masks (3.1 MB) and two more ground scans came in.
- **Looks.** The path is part of the floor, with a broken edge where needles and leaves overlap the trodden earth. Needles gather under the firs and rocks show on the steepest slopes. Far slopes no longer band.
- The campsite and the alley use no terrain and render byte-identically.
- GPU memory per terrain: its layer arrays (the trail's four layers at 1K, ~67 MB with mips), its masks (~33 MB, three at 1,280 × 1,600) and its normals (~5.5 MB). Nothing is compressed or streamed.
- Rapier's heightfield is one collider, so a terrain is always a single body. A cave or an overhang needs a mesh collider (physics backlog).
- `Terrain` is a second kind of drawable source in the cache. A third (instanced scatter, say) would follow the same `Item`/kind pattern.

## Revisit when

- A world bigger than a few kilometres of heightmap, or one that streams: clipmaps or a quadtree, and chunk geometry built on demand.
- Cliffs steeper than ~45°, which would stretch: triplanar mapping for a layer.
- Ground seen at grazing angles up close (a game that crawls): parallax occlusion or tessellated displacement from the height textures.
- Texture memory becoming a budget: GPU-compressed arrays, or a virtual texture.
- Caves, overhangs or a terrain that changes at runtime: a mesh collider and editable heights.
