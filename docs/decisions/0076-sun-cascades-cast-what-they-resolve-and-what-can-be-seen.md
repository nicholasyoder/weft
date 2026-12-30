# ADR-0076: Sun cascades cast only the detail they resolve and only shadows that can be seen

- **Status**: accepted
- **Date**: 2026-12-07

## Context

Walking the trail at 1280×720 was GPU-bound: with the readout ([ADR-0075](0075-frame-time-from-timestamp-queries-and-repeated-frames.md)) the GPU frame was 21–27 ms, and the sun's four cascades took 12.6–18.7 ms of it (*trail P22*). In a window the walk spent most seconds at 30 fps under vsync. Counting each view's triangles explained it. Every cascade's caster frustum is fitted to a sphere around its slice of the view ([ADR-0052](0052-cascaded-shadow-maps.md)), and every one of those spheres holds the camera. So the firs next to the player were drawn into all four cascades, at the level the camera chose for them ([ADR-0068](0068-mesh-lod-generated-at-import-and-chosen-by-screen-size.md)). A fir 5 m away is its full mesh: 4 million triangles of needle cards. The third cascade drew 14–22 million triangles and the fourth ~5–7 ms of them, against 14 million in the main pass.

Two things about those draws can't change a pixel, or change one only below what a cascade can show:

- **Detail a cascade can't resolve.** The fourth cascade's texels are ~11 cm. A fir's finest level puts a triangle on each pixel of a 1,080-pixel view where the fir fills the height. In that cascade the fir covers ~190 texels, where its third coarser level, or its impostor, is already a triangle a texel.
- **Shadows nobody sees.** A cascade is read only by visible receivers at its view depths. A caster whose shadow, cast down the light, never reaches that part of the camera's view writes depth no pixel reads. Among them are a tree behind the player with the sun ahead, and a tree beside the view whose shadow falls further out.

## Decision

**Each sun cascade's casters choose their levels no finer than its texels resolve.** A cascade's eye is the camera's, with its screen sizes capped at `2r / (texel · 1080)`. That is the size the caster's sphere would have at as many pixels of the importer's 1,080-pixel reference height as it covers texels in the cascade (`LodEye::limit`, `cascade_eye`; the texel is read from the cascade's orthographic matrix). A caster draws at the camera's level or at the cascade's, whichever is coarser.

- The cap depends only on the cascade's size, never on where the camera is. So it adds no switch while walking: within a cascade, a tree's shadow level changes only where the camera's already did.
- For a fir (r = 10.5 m) on the trail's camera, the caps are ~2.5, ~1.1, ~0.5 and ~0.17 (nearest to farthest). The nearest cascade still casts the full mesh, the second the first coarser level, the third the second, and the last casts the impostor.
- Where one tree's shadow crosses from one cascade into the next, the next draws it at that cascade's level, so the dapple pattern can differ across the blend band. Before, it changed where the camera's level did. On the five bench views the frame moved by a mean of 0.2–0.8 levels of 255 against the old one, 1–3.5% of pixels by more than 8. Side by side we couldn't find it.
- Light-probe captures' sun view gets the same cap. Local lights' views don't: their texels aren't one size.

**Each sun cascade draws only casters whose shadow can be seen through it.** `cascade_receivers` gives each cascade the part of the camera's view that reads it. That is the frustum's four side planes, plus the view depths from where the cascade starts being read (the previous cascade's blend band, or the camera for the first) to its split. Every plane is moved out by 10 of the cascade's texels, for the normal offset, the bias and the filter. A caster is kept if its bounding sphere, swept down the light across the cascade's depth range, is inside every plane at once somewhere along the sweep: the segment its centre sweeps is clipped by each plane in turn (each moved out by the radius), and the caster is kept if any of it is left. (Until [ADR-0092](0092-a-detail-setting-for-levels-of-detail-and-shadow-layers-kept-by-their-casters.md) it was kept if the sweep was inside each plane at its start or its end, one plane at a time, which kept a caster whose sweep passed beside or under a cascade's slice.) That test is conservative, so no pixel changes: the five bench views render bit for bit as they did with the cap alone. The region is part of the view's culling key ([ADR-0058](0058-drawables-kept-across-frames.md)). A layer is still kept when its casters, by their stamps, are what it holds, so a still camera still redraws nothing.

## Alternatives considered

- **A coarser shadow level by a fixed factor** (casting as if the cascade's texels were twice their size). In a window on the dev machine this made the whole walk a steady 60 Hz: GPU median 11.7 ms, the worst second 17.2. But fine twig shadows near the player get blobbier: a mean of 0.6–1.7 levels of 255 against the old frame, up to 7% of pixels by more than 8. That's a look to judge in play, so it isn't taken here.
- **Lower resolution or fewer far cascades.** With the cap, the last cascade costs ~0.3–0.7 ms, so there's little left to save there. The near cascades are where the triangles are, and lowering their resolution softens the shadows the player stands in.
- **Staggering cascade redraws over frames.** The casters are static, and each cascade's texel grid is fixed in the world ([ADR-0052](0052-cascaded-shadow-maps.md)), so a cascade a frame old would hold the right depth. But it would need the old matrix in the shader, and the receiver cull would no longer be exact under a fast turn. It also doesn't cut a frame that redraws everything, which is what drops a frame.
- **Skipping small casters by their size in the cascade.** On the trail the small casters (ferns, stones) are a fraction of the triangles. The cap already turns them into their coarsest levels, which cost little.
- **Vertex-cache ordering of every mesh's indices at upload** (meshoptimizer). We measured no change on the trail, so the meshes are already in a good order or vertex reuse isn't the limit.

## Consequences

- Walking the trail (offscreen `render --frames 30 --moving`, five views): shadows 13.9–18.7 → 6.6–11.1 ms, the GPU frame 21–27 → 13.7–19.9 ms. Walking the whole trail in a window: GPU median 23.2 → 13.8 ms, and seconds under 59.5 fps 129 of 136 → 13 of 137, the slowest 58.6 fps.
- The camera's view and its levels are unchanged. A cascade can now cast a coarser level than the camera draws, never a finer one.
- The receiver cull re-culls the cascades on the CPU whenever the camera moves, which walking did already (~2 ms, `cull`).
- Two `lod` tests asserted that cascades cast the camera's level. They now assert the new rule. The campsite's and the alley's goldens are unchanged.

## Revisit when

- A scene's shadows show the cascade boundary as a change in a foliage shadow's pattern while walking: crossfade the levels across the blend band, or cap a cascade by the next one's texels inside it.
- The coarser factor is judged in play and accepted: it's one constant in `LodEye::limited_to_texel`'s caller.
- Casters move every frame in numbers (wind sway, trail M3): shadow layers redraw anyway, and GPU-driven culling and LOD selection becomes the next step.
