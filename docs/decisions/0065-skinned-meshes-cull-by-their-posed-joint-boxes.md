# ADR-0065: Skinned meshes cull by their posed joint boxes

- **Status**: accepted
- **Date**: 2026-12-05

## Context

Frustum culling (ADR-0055) tests each drawable's box, found once from its vertices, moved by its model matrix. A skinned mesh's vertices move with its `JointPalette` every tick, so its bind-pose box doesn't hold it: a tail swung out, or a whole pose carried away by a root joint, leaves it. ADR-0055 left skinned meshes out of culling. They drew into every view.

That was fine for one rat until it cast a shadow (*alley P54*). Then it was a caster in all 34 of the alley's shadow views. A kept shadow layer (ADR-0058) is drawn again whenever a caster it holds changes, and the rat's pose changes every tick, so every shadow layer was redrawn every frame. The start view went from 9.1 to 13.1 ms on radv (1280×720, a reused context, medians of 30 frames, the rat animating). The alley turned the rat's shadow off.

Profiling showed the skinned draw itself costs almost nothing. With the rat's shadow off, a frame with the rat animating is 9.1 ms whether it's drawn or hidden, and 8.7 ms with it frozen. The extra 0.4 ms is the CPU work any drawable that changes every frame costs. The tables are rebuilt (0.06 ms), and every view batches its drawables again, all 35 of them (0.26 ms), though nothing changed class and the rat stayed in the same views. ADR-0058 kept a view's batches only while the tables were exactly the ones they were built from.

The roadmap named three ways to bound a pose: the bind pose padded, the posed joints, or per-clip bounds found at import.

## Decision

**A skinned mesh keeps a box per joint, around the bind-pose vertices that joint moves. Each frame, its bounds are the box around those boxes moved by the joints' palette matrices. It's culled from views it isn't in like any other mesh.**

### Bounds per joint, posed each frame

When a skinned mesh is uploaded, `SkinBounds::new` (`batch.rs`) records:

- for each joint, the box around every vertex with weight above zero on it, in the mesh's own space.

(It first also kept the smallest and largest weight sum, to widen the box for weights not summing to one. Since the skinning shaders divide by the sum, `skin.wgsl`, a vertex is always its joints' weighted average and the widening is gone.)

`SkinBounds::posed(palette)` moves each joint's box by its matrix (the box's center moved, its half sizes through the absolute linear part, Arvo) and takes the box around all of them. That's the mesh's box for this pose, in its own space. `to_world` then places it with the model matrix, as for a static mesh. Twenty-odd joints are 20 box transforms a frame, done only when the pose changed (a changed `JointPalette` rebuilds the drawable, ADR-0058).

The bound is exact in the sense that matters: it always holds. A skinned vertex lands at `Σ wᵢ Mᵢ v`. Each `Mᵢ v` is in joint `i`'s box moved by `Mᵢ`, since `v` is in joint `i`'s box. With weights summing to one, the vertex is a convex combination of points in those moved boxes, so it's inside the box around them. glTF requires normalized weights but quantized ones drift, so the shaders divide the blend by the weights' sum: whatever they add up to, the vertex is that convex combination. A vertex with no weight lands at `w = 0` and clips away, so it's left out.

It holds for any pose, however it was made: a clip, a crossfade between two (ADR-0061), a speed change, or a palette a Rust system or a test writes. It's also tight. A rat's paw box follows its paw, so the rat culls like any 37 cm prop.

### When it can't hold, nothing is culled

`posed` returns `None`, and the drawable is drawn into every view as before, when:

- a weighted joint has no matrix (the palette is shorter than the skin);
- a matrix isn't affine (its last row isn't `0 0 0 1`);
- a weight or position is negative or not finite;
- the result isn't finite.

None of these happens through import and the `animation` system. Each is a mesh that would draw wrong anyway, and leaving it unculled shows it.

A skinned mesh with no `JointPalette` yet draws through the static path, culled by its bind-pose box, as before.

### Kept batches survive a pose (the cheap win)

Two changes to ADR-0058's caches:

- **The tables keep their id** when a rebuild leaves every drawable's main and shadow class, and the class keys, as they were. That's what an animated or moving drawable does: same mesh, same joint bind group (the entity's pooled buffer), same material.
- **A view keeps its batches** when the drawables that pass it are the ones that passed before. Before, any rebuilt drawable dropped them.

A view still re-tests only what was rebuilt, and its stamps still change with the rebuilt drawable, so a shadow layer holding the rat is drawn again while the others are kept. Batches are a function of a view's passing drawables and their classes, so a replay is the same batches.

### Measured

On radv (RX 9060 XT), the alley at tick 720, 1280×720, a reused context, offscreen with readback, release, medians of 30 frames, with the rat animating (a temporary bench, deleted):

| | rat's shadow off | rat's shadow on |
|---|---|---|
| start view, before | 9.1 ms | 13.1 ms |
| start view, after | 8.8 ms | 10.9 ms |
| looking away from the rat, before | 9.0 ms | 12.3 ms |
| looking away from the rat, after | 8.3 ms | 9.9 ms |

With its shadow on, the rat is a caster in 7 of the 34 shadow views at the start (6 looking away), not 34. Looking away, it's culled from the main view as well. With its shadow off, an animated rat now costs ~0.05 ms a frame over a hidden one. Frozen, a frame is 8.7 ms.

The 2.1 ms the shadow still costs is those 7 layers drawn again in full every frame, each with every static caster it holds. A layer is kept or redrawn whole. Any caster that moves every frame costs this, a skinned one or not.

## Alternatives considered

- **The bind pose padded** (by a margin, or a factor of its size). Simplest, but no margin is right for every rig: a tail or an arm reaches past any fixed pad, and a root-motion clip leaves the bind pose entirely. When the pad is too small, the mesh pops out of a view at its edge with nothing saying why. When it's too big, the mesh isn't culled. The authored fixture this ADR's tests use moves a whole pose 200 m.
- **Per-clip bounds at import** (the box over every key of each clip). Free per frame, but wrong for anything that isn't one clip played as authored. A crossfade blends two clips' local poses, and their skinned positions aren't inside either clip's box in general. A palette written by a system has no clip. It also needs a new store format and an `Animator`-to-bounds lookup in the renderer, which knows only `JointPalette`.
- **The box around the posed joint positions, padded.** Needs a pad per joint (how far its vertices sit from it), which is what a per-joint box already is, without the guess.
- **Exact per-frame bounds from skinning the vertices on the CPU.** 7k vertices a frame for the rat, and as tight as possible, but the joint boxes are already tight enough to cull by and cost 17 box transforms.
- **A shadow layer split into a static part and a dynamic part** (the static casters' depth kept, copied in, and only the moving casters drawn over it). That's what would take the rat's remaining 2.1 ms away, and every moving caster's. But it's a second set of shadow textures and a copy per redrawn layer, a feature of its own rather than a cheap win. See Revisit.

## Consequences

- A skinned mesh is culled from the main view, every shadow view and every probe face it isn't in. `engine render`'s `stats` count it as culled there, as for any mesh. No output changes for a skinned mesh in view. No golden moved.
- The alley can turn the rat's shadow back on for ~2.1 ms a frame at the start view, down from ~4 ms. That's game work (*alley P54*, M4), with its measurement.
- Any drawable that changes every frame without changing class (a moving door, an animated mesh) no longer rebatches every view. That saves ~0.25 ms a frame on the alley.
- `SkinnedBuffers` holds `Arc<SkinBounds>` next to the skinned mesh's buffers, a box per joint.
- Tests: `batch.rs` unit tests (every skinned vertex of three poses inside the posed box, including a 10 m reach; weights off one held; no bound for a missing matrix, a projective one or a negative weight; unweighted joints need no matrix). `crates/engine-render/tests/skinned_culling.rs`: an arm out of every view is culled from each, and its pixels are the empty scene's; an arm whose bind pose is 200 m away but whose pose is at the origin draws as the arm placed there, with the same stats, and one whose forearm alone reaches into view isn't culled; a reused context follows a pose in and out of view frame by frame, each frame and its stats equal to a fresh context's.

## Revisit when

- Many skinned meshes are on screen (crowds): then per-instance joint offsets, so skinned meshes of one mesh can batch (ADR-0055), and maybe bounds per instance from the GPU.
- Moving casters' shadow redraws dominate a frame: shadow layers split into a kept static part and a redrawn dynamic part.
- A mesh skinned by something other than a joint palette (morph targets, blend shapes) arrives: its displacements need their own bound.
