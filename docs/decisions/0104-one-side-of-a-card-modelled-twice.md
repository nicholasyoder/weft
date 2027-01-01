# ADR-0104: One side of a card modelled twice

- **Status**: accepted
- **Date**: 2026-12-31

## Context

The hiker's hair showed dark bands across the crown up close (*hiker P8*). Each suspect was tried on its own, on an RTX 5000 from in front, above, behind and beside:

| Suspect | Test | Result |
|---|---|---|
| Self-shadow | the hair casts none | the same bands |
| Cutout edges, alpha-to-coverage | the material opaque | the same bands |
| Texture size | 2,048 against 1,024 ([ADR-0103](0103-a-texture-size-cap-at-import.md)) | the same bands |
| Normal map | the material has none | |
| The renderer's turning of back faces' normals ([ADR-0049](0049-texture-transform-rotation-and-double-sided-materials.md)) | read against the glTF spec | right |
| **The geometry** | back faces culled | **the bands are gone** |

The hair is 380 triangles, but only 190 cards: Rocketbox modelled each on both sides, a second triangle at exactly the same three points wound the other way, with the same UVs. Its glTF material is double-sided as well, so from either side both are drawn at one depth, and which one a pixel shows comes down to draw order and rounding. That would do no harm if both were lit alike, but 43% of the inner copies have normals pointing against their own face. They are so in Rocketbox's FBX, not from Blender or our import. Such a copy seen from its back has its normal turned into the head, and is lit as if facing the ground.

## Decision

**Import drops one of each pair of coincident, opposite triangles in a double-sided primitive.** The material stays double-sided, and the one left lights both its sides.

- A pair is two triangles at the same three positions, bit for bit, wound opposite ways, with UVs within 1/64 at every corner. With other UVs the back is another picture, and both stay. (Eight of the hair's differ by up to 0.0085.)
- The copy kept is on the side whose normals agree better with its faces, a side being everything joined by shared vertices, so a card is kept whole and its shading stays continuous. A tie keeps the side first in the file.
- Vertices only dropped triangles used go too, from every attribute, joints and weights included. It happens before tangents, bounds and levels are made.
- Always on, and reported: `parts[].dropped_twins` in `engine import`'s and `weft_import`'s JSON.
- A single-sided material needs both triangles, and isn't touched.

A mesh without twins is stored as it was, hash and all. Checked by importing 39 glTFs (the fixtures, and every one the trail and the hiker use) with the build before and this one: only the hiker's hair differs. The 7-million-triangle fir takes 7.2 s instead of 6.7 s. The trail's foliage has no twins, so it neither had the fault nor changes.

**The hiker's hair roughness goes from 0.65 to 0.92.** With the bands gone, one card at the back showed as a pale, shiny patch: the cards have no specular map, and the scalp's painted hair they lie on is at most 0.92 rough. The rig hook now gives the cards the same.

## Alternatives considered

- **`double_sided = false` on the hiker's hair.** It fixes this scene by hand. Any other asset modelled this way (hair, leaves and cloth commonly are) would bring the fault back, and seen from below a card would still show its wrong side.
- **Fixing it in the Rocketbox hook.** The same, for one source.
- **Making the material single-sided at import.** The cards do have two copies, so it would look right from outside; but the inner copies would still be drawn and shaded wherever a card is seen from below, with the wrong normals.
- **Recomputing normals that oppose their face.** It would touch meshes with bent normals on purpose (foliage), and still draw everything twice.
- **A depth bias or a rule in the shader.** The renderer isn't wrong: two surfaces in one place have no right order.

## Consequences

- 190 triangles of hair instead of 380. The character's three parts switch to their first coarser level at 0.0810 of the view's height instead of 0.0820, since that size comes from their triangles together.
- An asset with different, correct normals on both sides of a card keeps only one side's, and the other gets their reverse. Before, which one showed was chance.
- *Added 2027-01-01*: this was a part of it. In the M4 play-test bands still showed from some angles: the cards' undersides, seen from behind, face the ground and are dark, and their edges draw a grid from above. Both are how the cards are modelled, so the hiker's are hidden (*hiker P8*), and light through thin cards is in the rendering backlog.
- A few hairline seams still show between the cards from above, where their edges meet. Otherwise what's left is that hair is lit as any rough surface: no anisotropic highlight, no light through it.

## Revisit when

- An asset needs its two sides lit differently in a double-sided material: an import option to keep them.
- Twins turn up that are nearly, not exactly, coincident.
- A character is seen closer than the hiker's follow camera: hair shading of its own (the rendering backlog).
