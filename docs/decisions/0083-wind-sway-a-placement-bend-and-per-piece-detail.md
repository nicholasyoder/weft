# ADR-0083: Wind sway as a placement's bend and its pieces' own motion

- **Status**: accepted (supersedes [ADR-0082](0082-wind-sway-bent-in-the-vertex-shader-by-the-sims-time.md)'s motion: its bend, flutter and `Sway` fields)
- **Date**: 2026-12-08

## Context

ADR-0082's sway was play-tested on the trail and looked wrong (*trail P17, P30, P32*):

- "In the trees, the entire trunk and everything is rippling in a way a solid tree trunk would be incapable of doing ... not ripples going along the trunk like it's a rope."
- "The ferns and grass ... the entire object is kind of jiggling back and forth. Instead the tips of the ferns/grass should move the most."
- "It seems like it's all pretty much consistently oscillating between two positions."

The causes, checked against the shader:

1. **The rope.** The flutter's phase was `cycles · 5 + phase + dot(local, (0.53, 0.37, 0.61))`: it changed with a vertex's position, so a wave ran up the trunk at five times the frequency, and its amplitude (`flutter · h`) hit every vertex, the trunk's included.
2. **The block.** The bend was a function of height alone. A fern's fronds and a grass patch's blades spread outward with low tips, so their tips hardly moved more than their bases, and the mesh moved as one lump.
3. **Two positions.** The lean was `0.65 + 0.35 · sin` and the rock one more sine: each plant swung regularly between two fixed leans.
4. **Parts in different spaces** (suspected): ADR-0082 measured heights in each mesh's own space, so parts of one placement whose meshes sit at different offsets would bend by different amounts at the same height, and phase from different origins. The trail's firs don't hit this: the kit module's four meshes (bark, trunk, twig, dead branches) share the module's origin, and the trunk's collider part (1.5 m up) has no `Sway`. A prefab whose parts are offset (the CLI test's shrub, its leaves a metre up) did.

The established approach for real-time vegetation (Crytek's "Vegetation Procedural Animation and Shading" in GPU Gems 3, ch. 16; Unreal's SimpleGrassWind and Pivot Painter) separates a **main bend** of the whole plant, smooth in height and with one phase, from a **detail** motion of branches and leaves, each piece with a constant phase, weighted by its distance from what it hangs on. That needs per-vertex data the Poly Haven meshes don't carry.

## Decision

### Two motions

```toml
components.Sway = { base = 1.5, height = 17.3, bend = 1.05, frequency = 0.2,
                    detail = 0.3, detail_reach = 3.0, detail_frequency = 0.55, pivot = "stem" }
```

- **The bend** (`base`, `height`, `bend`, `frequency`): the whole placement leans downwind by `bend · ((y − base) / height)²` at most, `y` the point's height **in the placement**. One phase and amplitude for every vertex of the placement, so a trunk is always a smooth curve, and the length-keeping drop of ADR-0082 stays.
- **The detail** (`detail`, `detail_reach`, `detail_frequency`, `pivot`): each piece of the mesh moves on a phase and amplitude constant over it, by `detail · (r / detail_reach)²` at most, `r` how far the point is from what it hangs on.
  - `pivot = "stem"` (the default): `r` is the point's distance out from the mesh's vertical axis. It's a field continuous over the plant, so a needle card on a branch moves as the branch does there. A piece's phase comes from the direction and height it grows from (smooth value noise over 6 cells a turn and 1.5 m), so cards along a branch share their branch's phase and branches beside each other nearly do. Motion: a bob, mostly vertical, and a swing downwind. A trunk's `r` is its radius: it doesn't move.
  - `pivot = "base"`: `r` is the point's height above its piece's lowest point, and each piece's phase is a hash of that point. Motion: bent over downwind and across, with the length-keeping drop. Each blade or tuft of a grass patch bends about its own root.
  - Each piece's amplitude is 60–100% of `detail`, at random.

`frequency` defaults to 0.4 Hz, `detail` to 0 (none), `detail_reach` to `height`, `detail_frequency` to 1.2 Hz, `pivot` to `"stem"`. `flutter` is gone; it's an unknown key now (`SCENE_COMPONENT_ERROR`). Checks: `height` and `detail_reach` positive, `bend` in [0, `height`], `detail` in [0, `detail_reach`], both frequencies in 0.05–5 Hz, a finite `base`.

### The signal

The lean is `strength · (0.55 + 0.45 · n(t))` and the cross-wind rock `0.3 · strength · n′(t)`, where `n` and `n′` are sums of three sines at the bend's frequency and 2.13 and 0.41 times it (weights 0.5, 0.3, 0.2), each with its own phase from the placement. Unrelated ratios: the motion doesn't repeat for minutes, and a plant lingers, swings wide and settles rather than ticking between two leans. The strength is the scene's, times the gust fronts at the placement's origin (ADR-0082's), times a share of 65–100% per placement (some stand stiffer or more sheltered), so neighbours differ in amount as well as phase. The detail is two sines (its frequency and 2.37 times it) on the piece's phase plus the placement's, scaled by the same strength, so it rises in gusts.

Every frequency the shader reads is rounded on the CPU to a multiple of 1/4,096 Hz, so each completes whole cycles in the 4,096 s time period and the wrap stays seamless (ADR-0082 rounded to 1/512 Hz and used eighths as multiples; free ratios need each frequency rounded). Still the sim's time, never the wall clock.

### Heights in the placement: `Sway.frame`

A `Sway` is a placement component, anchored like `Grounded` at the innermost frame that sets it. When the prefab expansion gives it to an entity placed elsewhere in that placement (a part with its own `Transform`), it writes the entity's transform within the placement as `Sway.frame`. The shader measures heights through the frame's row (`dot(up, p) + offset`), finds the placement's origin through its inverse (so every part shares one phase and gust), and converts lengths by its scale. Identity by default and left out of the dump then; the trail's firs don't need one.

### The pieces: found when a mesh is first drawn swaying

The pieces come from the mesh: vertices at the same position (bit for bit) are welded, triangles join them (union–find), and each piece's pivot is its vertex nearest the axis (`stem`) or its lowest (`base`). Each vertex gets 8 bytes: its `r` (`f32`) and its piece's phase and amplitude (`unorm8`). They're computed on the render thread the first time a drawable with a `Sway` is prepared, uploaded as a second vertex buffer, and kept in an LRU by `(mesh, pivot)`, as meshes are. So every level of detail (pruned needle cards, simplified meshes) and every scatter placement gets them, being meshes drawn the ordinary way. Only the swaying pipelines bind it: `vs_main_sway` in the main, depth-only and cutout shadow shaders reads locations 6 and 7 from buffer slot 1; `vs_main` is as it was before wind, so a still frame is still byte-identical. An impostor's card has no pieces and bends with the bend alone (converted to its sphere's space, as before).

**Why derive at load, not at import** (the tangent model): the data depends on the `Sway`'s `pivot`, a scene choice a script can change, not the mesh alone; deriving it needs only positions and indices, which every mesh has, so every existing mesh, composed patch (the trail's grass) and generated level gets it with no re-import and no new `MeshRef` field on every level; and it costs only meshes that sway. The cost is load time, once per process: the trail's largest are its three firs' needle cards, 5.4 million vertices each at their finest level, and a trail render's wall time goes from 6.5 to 8.7 s. If that matters later, the same function can run at import (or on a worker thread) and its result be stored by content hash.

### Kept from ADR-0082

`[environment.wind]`, `Sway` as an opt-in placement component, the `WIND` override and swaying pipeline variants, every pass alike (crossfades, cutouts, every shadow view, impostor cards, scatter placements), probes seeing the world still, the stepped far cascades and the error codes. The culling pad (`Sway::pad`) now bounds both motions: `1.05 · bend · h²` at the mesh's top in the placement plus `1.05 · detail · (r / detail_reach)²` for the farthest `r` its box allows (its horizontal half-diagonal from the axis, or its height).

## Alternatives considered

- **Keep one motion, fix the flutter's phase per entity.** It would stop the rope, but a fern would still move as a block and a branch tip as much as the trunk at its height.
- **Per-vertex phase from a smooth spatial field** (Crytek's `dot(position, ...)` for edges). Cheap, needs no data, but it's exactly what made the rope: any phase that varies along a piece runs a wave along it.
- **Pieces at import, stored like tangents.** Inspectable and free at load, but tied to one pivot rule per mesh, it needs every kit re-imported, the grass generator to compute it too, and a new field on every `MeshRef` and level. Reconsider if load time matters.
- **A hierarchy (branch → twig → leaf) as in Pivot Painter.** Best for broadleaf trees, but the scans have no hierarchy, and finding which branch a needle card sits on would mean searching across meshes. The stem field and the phase by direction and height make cards follow their branches without it.
- **Value noise in time instead of sines.** Its lattice would have to wrap with the time period; three sines at unrelated, rounded frequencies give the same irregularity and wrap exactly.
- **Bending normals.** Lighting would follow the bend, but at these amplitudes (centimetres) the difference doesn't show; left open.

## Consequences

- The trunk stays straight or smoothly curved: an isolated fir trunk traced row by row in a gale (`games/trail/screenshots/2026-12-08-wind2-trunk-strip.jpg`) moves in one phase, its top by ~0.3 m, its base not at all.
- Fern fronds and grass blades move most at their tips; the rest of a fern, a grass patch's roots and the ground don't move (`-fern-alone-moved`, `-grass-alone-moved`).
- **Cost on the trail** (release, radv on an RX 9060 XT, 1280×720, `render --ticks 60 --frames 30`, five views; GPU frame, ADR-0082's build → this one): standing 10.0–12.5 → 11.2–13.2 ms (+0.5–1.3 ms, the main pass's vertex work and its second vertex buffer; the ground-cover view +0.9), walking 17.5–20.5 → 19.4–21.8 ms (+1.0–1.9, the shadows +0.6–1.0 of it). GPU memory: 8 bytes per vertex of each swaying mesh, ~43 MB for a fir's needle cards at their finest level.
- Loading the trail takes ~2.1 s longer (the pieces of every swaying mesh, above).
- `MaterialUniform` grows by 48 bytes (five words of sway instead of two); the workspace's `bytemuck` enables `min_const_generics` for its 40-word key.
- `Sway`'s dump changes: `flutter` is gone, `detail`, `detail_reach`, `detail_frequency` and `pivot` are new, `frame` appears when set.
- The campsite and the alley render byte-identically to ADR-0082's build (ticks 60 and 720, `stats` too).

## Revisit when

- A broadleaf or palm needs branch-level hierarchy: Pivot Painter-style data at import, feeding the same detail function.
- Load time of a swaying scene matters: compute the pieces at import and store them by content hash.
- Lighting should follow the bend (large amplitudes): bend the normals too.
- Colliders should move, interaction should push foliage, or wind should vary by place: as ADR-0082 says.
