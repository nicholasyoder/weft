# ADR-0102: Skinned levels of detail

- **Status**: accepted
- **Date**: 2026-12-31

## Context

`engine import --lod` skipped skinned parts, and a `MeshRef.lod` on a skinned mesh was `RENDER_INVALID_MESH_LOD` ([ADR-0068](0068-mesh-lod-generated-at-import-and-chosen-by-screen-size.md)): a level is another mesh, with other vertices, and nothing gave those joints and weights. The hiker drew all 7,836 triangles at any distance (*hiker P7*).

One hiker, a few metres away, doesn't need levels. What they're for is several characters, or one far off. This decision is the engine capability; the hiker is what it's proven on.

## Decision

**A skinned mesh's levels are made as any mesh's are, each with its own joints and weights. The renderer draws them like any level, posed by the entity's one palette. No impostor.**

### Import

- **Every vertex of a level is one of the mesh's.** Pruning keeps whole pieces and meshoptimizer's collapse keeps a subset of vertices, so a level takes its vertices' influences as they are: the joint indices stay valid by construction. Weights are scaled to sum to 1, which the source's may miss by a rounding.
- **Simplification also weighs influence.** Two vertices close together in the bind pose can follow different joints; merging them is free by position and normal, and creases when the figure bends. So each vertex's *centre of influence* (its joints' rest positions averaged by its weights) is three more attributes of the error metric, weighted 0.25.
- **One character is one group, whatever the layout.** Every skinned part shares one sphere, around all their bind-pose bounds, and one set of switch sizes, from their summed triangles and largest error. Body, head and hair switch and fade on the same frame. A part with fewer levels stays at its last one.
- **Seams stay shut.** A vertex at a position another skinned part also has (the neck, between body and head) is locked: each part simplifies alone, and would otherwise move its side of the seam its own way.
- **No impostor**, at any triangle count: a baked card holds one pose.

`parts[].lod.levels[].skin_hash` reports each level's skin; it's left out for an unskinned part. The base mesh, its skin, and every unskinned import are byte-identical to before.

### Scene and renderer

- A level is `{ below, mesh, skin, tangent? }`. A level with a mesh needs `skin` exactly when the `MeshRef` has one. That, and an `impostor` on a skinned mesh, are checked when the scene loads (`SCENE_COMPONENT_ERROR`) and at render for a world built in Rust (`RENDER_INVALID_MESH_LOD`).
- Levels share the entity's joint palette. The camera's view crossfades with the same screen-door dither, on skinned variants of the faded pipelines; shadow views and probes choose as they do for any mesh. Selection code is shared, so the GPU and CPU culling paths agree.
- A posed mesh's screen size is measured by the bind-pose sphere moved by the `Transform`, not by its pose: a level must not flicker with an arm's swing. Culling still uses the posed bounds of each joint ([ADR-0065](0065-skinned-meshes-cull-by-their-posed-joint-boxes.md)).

### Measured

The hiker: body 4,374 → 1,094 → 320 triangles, head 3,082 → 770 → 214, hair 380 → 118. The switches are at screen sizes 0.082 and 0.0169: 30 m and 145 m in a 50° view, 24 m and 116 m at the hiker's detail of 0.8.

Influence weight, by how far a posed level strays from the posed mesh:

- On the test figure, a smooth tube with a long blend between two joints, the coarser level strayed at most 102 mm bent 40° and 127 mm bent 80° without it, and 57 and 69 mm at 0.25. More weight than that was worse again (74 and 116 mm at 0.5).
- On the hiker over nine ticks of the recorded walk it changed nothing at the first level (5 mm RMS) and made the second a little worse (16–17 mm RMS at 0, 21–22 mm with it), which is under a pixel where that level is drawn.

So it's kept for the case it prevents, not because the hiker needed it.

RTX 5000, 1280×720, median of 60 frames, three runs each within 0.01 ms:

| | GPU frame | shadow | main |
|---|---|---|---|
| 96 hikers, 4–200 m, no levels, still | 0.73 ms | — | 0.66 ms |
| the same with levels | 0.60 ms | — | 0.54 ms |
| no levels, `--moving` | 1.00 ms | 0.23 ms | 0.67 ms |
| the same with levels | 0.75 ms | 0.13 ms | 0.54 ms |
| the hiker's scene before | 9.3–9.7 ms | — | 9.1–9.5 ms |
| the hiker's scene after | 9.3 ms | — | 9.1 ms |

The hiker's own scene gains nothing: he's 3.6 m from the camera, one figure among 5,757 drawn instances. CPU time didn't change measurably in either scene.

## Alternatives considered

- **Reproject weights** from the nearest point of the full mesh onto new vertices. Needed only by a simplifier that places new vertices; meshoptimizer's here doesn't.
- **Fewer joints or influences per level.** The vertex shader's cost isn't what the levels save, and a second skeleton layout would need its own palette.
- **Impostors baked per clip and phase.** Many atlases per character for a distance no scene has yet.
- **Each part its own sphere**, as separate meshes have. The head would switch at another distance than the body it's joined to.

## Consequences

- A crowd's far figures cost a quarter, then a twelfth, of their triangles. They still cost an `Animator` sample, a palette upload and one draw per part each: nothing here makes a crowd cheap on the CPU.
- A level adds its mesh, skin and tangents to the store, small beside the textures.

## Revisit when

- A scene has enough characters that per-entity draws or animation sampling lead the frame: instance skinned draws, or sample far figures less often.
- Characters are seen small enough, in number, that the last level's 652 triangles matter: an impostor or a lower level.
- A character's parts are swapped at run time (clothes), which a shared sphere made at import doesn't know about.
