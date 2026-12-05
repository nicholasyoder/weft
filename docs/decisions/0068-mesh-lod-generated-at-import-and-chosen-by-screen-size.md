# ADR-0068: Mesh levels of detail, generated at import and chosen by screen size

- **Status**: accepted
- **Date**: 2026-12-05

## Context

The trail (ADR-0067) is a fir wood on a hill. Poly Haven's `fir_tree_01` has three firs of 2–4 million triangles each, nearly all of it needle cards: fir a's twigs are 4.07 million triangles in 812,000 separate four-triangle cards. Every fir was drawn whole wherever it stood. The scaffold's start view took 353 ms a frame at 1280×720 (release, radv on an RX 9060 XT), ~0.45 ms per fir in view, nearly all of it vertex work in the main pass. A full-density wood (1,370 firs) took 654 ms and once hung the GPU (*trail P5, P6*). The wood was thinned to 732 firs.

The rest of the pine_forest collection is the same in kind: saplings (~150,000 triangles, 17,800 eight-triangle pieces), ferns, rocks (5–16k), a fallen trunk (101k), a stump (41k).

Constraints:
- Determinism: `render` is a pure function of the scene. Level choice must not depend on frame history or wall-clock time.
- A reused `RenderContext` must draw exactly what a fresh one does (ADR-0058).
- Authoring stays simple. Agents and people write scenes by hand and with `engine import`, so levels should come from the importer, not from a tool chain outside the engine.
- Poly Haven ships one level (the `_LOD0` node names notwithstanding). Most CC0 sources don't ship levels at all.

## Decision

### Where the levels come from: the importer

`engine import --lod` (`weft_import`'s `lod: true`, `[asset.kit] lod = true` in a fetch manifest) generates up to four coarser levels per part, each about a quarter of the triangles of the one before (`engine_assets::lod`). It's a pure function of the mesh, so re-importing stores the same hashes. Two methods, chosen per mesh by its shape:

- **Pruning, for aggregate detail.** A mesh of at least 256 separate pieces whose median piece has at most 16 triangles (needle cards, leaves) is *pruned*: a level keeps a seeded subset of its pieces, and scales each one about its own centre by `sqrt(total area / kept area)` so the kept pieces cover what all of them did (Cook, Halstead, Planck and Ryu 2007, "Stochastic simplification of aggregate detail"). The subsets are nested, so a crossfade between two levels only thins and grows. Pieces are found by welding vertices on position and joining triangles that share one.
- **Simplification for everything else.** meshoptimizer's edge collapse (`meshopt` 0.7, `simplify_with_attributes_and_locks`), weighing normals (as gltfpack does) and keeping UV seams. It stops at a quarter of the triangles or an error of 8% of the mesh's extent.

A level has to remove at least 40% of the triangles of the one before and keep at least 32 triangles (and 24 pieces), or the chain stops. Skinned parts get no levels.

### When each level draws: screen size

A *screen size* is the share of the view's height a sphere's diameter covers: `radius / (distance · tan(fov/2))`. It's the same at any resolution, so `render --width 4096` picks the levels a 720p frame does. The importer writes, for each level, the size `below` which it takes over, from two rules at a 1080-pixel reference height:
- **Triangles.** A level takes over once the level before would put more than one triangle on each pixel of its sphere's bounding square. This is the rule that fits aggregate detail, whose pruned levels have no geometric error to measure.
- **Error.** A simplified level also waits until its error (meshoptimizer's, made absolute) projects to at most one pixel. The firs' bark and trunks switch late because of it.

Adjacent sizes are at least 0.8 apart, so crossfade bands never overlap. The sphere is the part's bounding box's, and **all the parts of one kit node (or of the whole file, without `--kit`) share one sphere**, so a fir's twigs, bark and trunk switch on the same distance test.

### How scenes refer to levels: `MeshRef.lod`

```toml
components.MeshRef = { mesh = { asset = "<hash>" }, tangent = "<hash>", lod = { center = [0.05, 9.38, -0.33], radius = 10.51, levels = [
  { below = 1.867, mesh = "<hash>", tangent = "<hash>" },
  { below = 0.934, mesh = "<hash>", tangent = "<hash>" },
] } }
```

The levels live on the `MeshRef` they stand in for. There's no separate LOD-group entity or component, so a prefab, an override and `inspect` all see one component, and `visible`, `casts_shadow` and the material apply to every level. A level with no `mesh` draws nothing, which is how a part can drop out at distance. The import fragment and the kit library write it, and `parts[]` in the import JSON gains `triangles` and `lod: {center, radius, levels: [{mesh_hash, tangent_hash, triangles, method, error, below}]}` (or `null`). Loading checks it (`SCENE_COMPONENT_ERROR`): 1–4 levels, a finite centre, a positive radius, each `below` positive and at most 0.8 of the one before, no tangent without a mesh, no unknown keys. The renderer checks the same for a world built in Rust, and rejects levels on a skinned mesh (`RENDER_INVALID_MESH_LOD`).

### Drawing

- **Each level is its own kept drawable.** The `DrawableCache` (ADR-0058) expands a `MeshRef` with levels into one entry per level with a mesh, each carrying its size band, so batching, instancing and culling work on levels unchanged: every fir at level 2 is one instanced draw.
- **The camera's view crossfades, dithered.** Within `below / 1.1` to `below · 1.1` both levels draw, each covering complementary MSAA samples of every pixel (how many from a 4×4 Bayer threshold, which ones rotated per pixel; with MSAA off, a 4×4 screen door), the finer one's weight falling from 1 to 0 across the band. The weight rides in the visible-instance list's top 8 bits, so the faded instances batch with each other, in their own pipeline variant (`fs_main_faded`, `fs_main_mask_faded`, `fs_main_blend_faded`). The weights are quantized to 127ths and rounded once for both sides, so their masks are exact complements. Nothing depends on the previous frame, so the crossfade is deterministic and a still `render` is the same at any tick.
- **Shadow views switch hard, from the camera.** A shadow is cast by the level the camera draws (the finer one inside a band). Shadow maps don't dither well and their texels are far larger than a pixel.
- **Light-probe captures switch hard, from the probe.** Each face chooses from its probe's centre at its 90 degrees; capture shadows from the nearest probe. A probe doesn't recapture as the camera moves.
- **Memo keys include the eye.** A view's kept culling (ADR-0058) is keyed by the eye that chose its levels too, when any drawable has them.

### Render stats

Each pass's stats gain `levels` (instances drawn at each level, 0 being a `MeshRef`'s own mesh, every mesh without levels included) and `faded` (instances drawn dithered, so both sides of a crossfade). `drawables` and `culled` still count entities: an entity is culled when it draws no level.

## Alternatives considered

- **Authored levels only** (glTF `MSFT_lod`, or `_LOD1` nodes). Most CC0 assets have none, Poly Haven's included, and an engine that agents drive shouldn't need Blender in the loop. Authored levels can still come in later as another source for the same `MeshRef.lod`.
- **Simplifying the needle cards.** meshoptimizer's edge collapse can't merge 812,000 disconnected cards: it removes whole cards that become degenerate, and stops early. Tried on fir a's twigs it held most of the triangles at its error limit. Pruning is what the problem is shaped for.
- **Generating levels at load or on the GPU.** A load-time simplifier would make every `inspect`, `run` and test of the trail pay ~5 s, and every machine redo the same work. The importer already owns turning a source into store content.
- **Distance thresholds instead of screen size.** A distance doesn't carry over between a sapling and a fir, or between fields of view.
- **Hysteresis.** A level stays until the size passes the switch by a margin. It depends on the previous frame, so a `render` at tick 60 could differ from a fresh one and from a reused context's. A dithered crossfade hides the switch without history.
- **Alpha blending the crossfade.** It needs sorting and doesn't write depth, and it breaks cutout foliage. A sample mask keeps both levels opaque and depth-tested.
- **A separate LOD-group component.** It would split one object's look across components and prefabs, and every system that reads `MeshRef` would need to know about it.

## Consequences

- The trail's start view went from 353 ms to 23.7 ms a frame (median, a still camera, the same 732 firs), walking from 624 ms to 47 ms. The campsite and the alley render byte-identically; their stats gain `levels` and `faded`.
- Pruned foliage gets a little denser and lighter at mid distance than the full mesh drawn at 1280×720. A 5×-supersampled render of the full mesh is closer to the pruned levels than the native one is: thin needle cards lose coverage to alpha-test mipmapping when they're small, and the scaled-up cards don't. Pruning is closer to the converged look.
- Each crossfade draws both levels. On the trail ~17% of the main pass's instances are fading at any time.
- The fir kit's store grew 33% (501 → 665 MB) and its import from 1.8 s to 4.9 s; the trail's whole store 792 → 969 MB.
- A level is a plain mesh in the store, so a future authored or impostor level slots into the same list. A level with no mesh lets another part's impostor stand in for a whole object.
- Without impostors the coarsest level still draws forever. A fir at its coarsest is ~16,000 twig triangles plus its bark and trunk.

## Revisit when

- Far copies still dominate the frame: impostors as the last level (the next step, ADR-0069).
- A mesh with both aggregate and connected parts in one primitive simplifies badly: split by piece size within a primitive.
- Skinned crowds: levels for skinned meshes, which need their skin weights carried through simplification.
- An authored-LOD source arrives (`MSFT_lod`): read it into the same `MeshRef.lod`.
- The dither shows as a visible pattern in a slow walk, or with MSAA off: consider a temporal (per-frame-rotated) dither, which would need a per-frame input `render` doesn't have today.
