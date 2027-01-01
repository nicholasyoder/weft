# ADR-0109: Lights and decals in one set of clusters, and decals that wet the surface

- **Status**: accepted
- **Date**: 2027-01-01
- **Carries out**: the clustered forward plan of [ADR-0022](0022-clustered-forward-rendering.md)

## Context

Every fragment looped over every light. The alley's ten room lamps ([ADR-0107](0107-see-through-surfaces-in-their-own-sorted-pass.md)) cost 0.9 ms of GPU though each lights one room. Spatter and puddles need hundreds of marks on walls and floors, and a loop over those would cost far more.

A mark has to be wet, not painted on: a wet surface is darker, smoother and shinier, then it dries. That changes what the surface is before it's lit, so it belongs in the surface shader and not in a pass over the finished image. Skinned meshes already use all four bind groups a device must offer, so there's no fifth to put it in.

## Decision

**One compute pass sorts lights and decals into 32 × 18 × 24 clusters, and the surface shader walks its cluster's.**

- **Clusters** are tiles of the screen by slices of depth, the slices' thickness growing with distance and fitted each frame to how far a lamp or decal reaches.
- **Bits, not lists.** A cluster holds one bit a light and one a decal, and where its first and last non-empty words are. One invocation writes one cluster, so there are no atomics, and nothing can overflow. 4,096 decals take 128 words a cluster.
- **The order is kept.** A fragment walks the set bits in list order, and a light left out would have added exactly zero. So the sum is the full loop's.
- **Spots** are sorted by their range and their cone. Directional lights are in every cluster.
- **Bindings.** The clusters and the decals are two more storage buffers in the lighting group, which static and skinned meshes, terrain and impostors already bind. No new group.
- **Only when wanted.** A frame with neither a local light nor a decal makes no clusters and runs the pipelines it ran before. The decals' code is built in only for frames with one in them.
- Light-probe captures look six ways from elsewhere, so they keep the full loop. They see no decals.

`RenderContext::set_clustering(false)` draws with the full loop, for tests to compare.

**A decal is an entity with a `Transform` and a `Decal`**: a box projected along the `Transform`'s y, which points out of the surface, so one with no rotation lies on a floor. Its `fluid` says what it does there ([ADR-0110](0110-fluid-profiles-and-drops-traced-once.md)). At a fragment inside the box, before lighting:

- **Soak** darkens the surface's own color, as water in its pores does. Overlapping decals take the most of any, so a puddle on a puddle is no darker.
- **The film** absorbs light by its depth, covers the surface by the fluid's opacity, sets the roughness and the face-on reflectance, levels the normal map under it, and rounds over within 3 cm of its edge. So a drop is a bead with a glint and a puddle is flat with a rim. The glint is widened by how far the bead turns within a pixel, or it would fall between pixels.
- **Drying** works in from the edge, where the film is thin. What's left is the fluid's dry color and roughness, or nothing.
- **The angle fade** takes it out on faces turned away from it (50° to 75°), so it never streaks down the side of a step.

The outline is a function of the fragment's place and the decal's seed: lobes, fingers and thrown droplets. There are no textures.

**What takes them**: opaque and cutout meshes that aren't skinned, and terrain. A box hangs in the world, and a character would walk through it. `MeshRef.receives_decals = false` opts a mesh out. Impostors and see-through surfaces take none.

### Cost

RTX 5000, 1280×720, 4× MSAA; GPU ms:

| | Before | After | The clusters |
|---|---|---|---|
| **Alley, standing** (150 frames) | 5.2 | 3.0–3.4 | 0.01 |
| 10 lamps over a floor | 0.28 | 0.16 | 0.01 |
| 100 | 1.67 | 0.27 | 0.05 |
| 500 | 8.04 | 0.60 | 0.17 |
| Hiker, standing | 10.18 | 10.13 | – |
| Hiker, `--moving` | 15.44 | 15.40 | – |
| `spatter.toml`, no marks yet | | 0.30 | 0.01 |
| `spatter.toml`, some 400 marks | | 0.59 | 0.13 |

The alley got back more than the lamps added, since its street lamps cost less too.

The hiker, the campsite, the alley, 36 engine fixtures and the floors above give the same PNG from the build before and this one.

## Alternatives considered

- **Lists of indices per cluster.** Smaller when sparse, but they need an atomic counter, a cap that drops lights when it's hit, and sorting to keep the sums' order. That would have moved goldens.
- **Binning on the CPU.** 13,824 clusters against hundreds of decals each frame is a compute shader's work.
- **Screen tiles without depth.** A lamp behind a wall would cost every pixel in front of it.
- **Decals in screen space**, over the finished depth. A forward renderer has no surface buffer to change, so a mark could only be tinted after lighting, which is the thing to avoid.
- **Decals as meshes** cut from what they lie on. Right for art placed by hand. For hundreds thrown a second it's geometry work on the CPU, and terrain's levels would cut through them.
- **Splat textures.** Better shapes for large stains, and an atlas to manage. The `box` shape and the noise do for now.

## Consequences

- Lights are cheap when they're spread out. A hundred that all reach one surface still cost a hundred there.
- A decal marks everything in its box that faces it: a thin one laid on a table's top doesn't reach the floor, a deep one would.
- A mark doesn't follow what moves. A drop landing on a door leaves none.
- The first frame with a decal builds pipelines, which `play` shows as one long frame.

## Revisit when

- A scene wants blood on a character: marks in the mesh's own space.
- A stain wants a drawn shape: textures in an atlas, the same boxes and clusters.
- A scene crowds its lights: fewer, larger clusters or tighter ones, and a heat map in `render` to see them by.
