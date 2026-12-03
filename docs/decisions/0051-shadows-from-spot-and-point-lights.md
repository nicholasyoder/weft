# ADR-0051: Shadows from spot and point lights: one depth array, cube faces as layers, a view budget

- **Status**: accepted
- **Date**: 2026-12-03

## Context

Only a directional light could cast shadows: one 2048² map over a fixed ±26 m box (ADR-0019, ADR-0033). At night the alley's key lights are its four wall lamps, its pole lamp and its floodlight, all spots since ADR-0050, and their light passed through the car, the bins and the barriers (*alley P7*). The roadmap item asked for shadow maps for more than one light, spot lights first (a 2D map each), then point lights (cubemaps), within a per-light `casts_shadow` budget.

What was there:

- `Light.casts_shadow` existed for every kind, but at most one light could set it (`RENDER_MULTIPLE_SHADOW_CASTERS`) and it had to be directional (`RENDER_UNSUPPORTED_SHADOW_CASTER`).
- `GpuLight` had two reserved floats (`range.w`, `spot_dir.w`) left by ADR-0050 for a shadow slot.
- The shadow pass draws every drawable with one of eight pipelines, `[double_sided][cutout][skinned]` (ADR-0048, ADR-0049), each drawable through a pooled per-entity uniform buffer holding the light's matrix. Nothing is culled: the alley has 475 drawables.
- The lighting bind group is the only place new per-frame resources can go (the skinned pipeline already uses all four groups), at bindings 0 to 7.
- The alley's lamps are lanterns: the light sits at the bulb, inside the glass and the frame. Its spots are 85° half-angle cones, nearly hemispheres; the floodlight's is 60°.

## Decision

- **One `Depth32Float` 2D texture array for every local light's views**, a `LOCAL_SHADOW_SIZE` = 512² layer per view, at lighting binding 8 (`texture_depth_2d_array`), with each view's matrix and bias parameters in a storage buffer at binding 9 (`array<ShadowView>`, 80 bytes each, allocated once for the whole budget). The array is allocated on first use and grows, never shrinks, to the most views a frame has needed, rounded up to a power of two, which rebuilds the lighting bind group. Until then binding 8 holds a 1x1 placeholder no light reads.
- **A spot up to `MAX_SINGLE_VIEW_CONE_DEGREES` = 60° takes one perspective view** down its axis, square, wide enough for its outer cone. **A wider spot, and a point light, take cube faces**: 90° views down ±X, ±Y, ±Z, rendered as ordinary layers of the same array, not a cube texture. A spot takes only the faces its cone reaches (its axis within the outer angle plus 54.7°, a face's angular radius, of the face's axis), so a lamp straight down with an 85° cone takes five, a point light six. In the shader the receiver's face is its direction's major axis, and its layer is the light's first view plus the faces before it in a 6-bit mask.
- **The slot is in `GpuLight`'s reserved floats**: `range.w` is the first view plus 1 (0 for no shadow, so an unshadowed light's bytes are what they were), `spot_dir.w` the face mask (0 for a spot's one view). The fragment loop's new branch, `else if light.range.w > 0.5`, runs only for a shadowed local light.
- **The budget is in views: `MAX_LOCAL_SHADOW_VIEWS` = 32.** A view is what costs, in memory (1 MiB each at 512², 32 MiB at most) and in draws (each view draws the scene again), and a light's cost varies sixfold, so counting lights would hide the difference between six spots and six point lights. Over it, rendering fails with the new `RENDER_SHADOW_BUDGET_EXCEEDED`, whose `context` lists `views`, `budget` and every local caster as `{entity, type, views}`, so the scene's author sees which lights to switch off. Nothing is silently dropped. The directional light keeps its own map: at most one may cast (`RENDER_MULTIPLE_SHADOW_CASTERS`, which now counts only directional casters and reports `{casters, max}`). `RENDER_UNSUPPORTED_SHADOW_CASTER` is gone; nothing produces it.
- **Biases in texels of the view at the receiver's depth.** A perspective map's texel grows with distance, `depth × 2·tan(half-angle) / 512` meters, so a fixed NDC bias like the sun's would be meaninglessly small far out and huge near the light. The receiver moves 2.5 texels along its geometric normal times sin θ (the sun's normal offset, ADR-0033, one texel more) and 1.5 texels toward the light along its own ray. The second lowers its reference depth without moving its texel. Measured on floors and walls lit by a point light 0.4 m above the floor, a spot skimming the floor at 5° and a wide spot beside a wall, at 96² and 256²: with 1.5 and 1.5 the floor showed acne up to 3 levels; with 2.0 or 2.5 and 1.5, none (byte-identical to the same light not casting). Contacts stay attached (a 12 cm post's shadow starts at its base, seen at 1024²).
- **The same 3×3 bilinear PCF kernel as the sun's** (ADR-0033), inside the view's own layer. Each view is rendered `LOCAL_SHADOW_GUARD_TEXELS` = 5 texels wider than it's used on every side (the kernel reaches 1.5 texels, the normal offset 2.5 more), so a receiver at a cube face's edge never reads past its layer, and a shadow crosses a face seam with no gap (tested at the seam and either side of it).
- **The shadow pipelines are reused unchanged.** Each view draws through the same eight pipelines and shaders with its own matrix. The per-entity uniform pool is keyed by entity and view, since every view's draws are written before the frame is submitted. A shadow view's drawables (buffers, cutout textures, joints, bounds) are gathered once per frame, whatever the number of views.
- **Culling, in every shadow view, the sun's included**: a drawable's bounding sphere (from its mesh's AABB, through its model matrix, scaled by its largest axis; computed at upload) is tested against the view's frustum (Gribb–Hartmann planes; a perspective view's far plane is the light's range), and, for a spot's views, against its cone, widened by the sphere's angular radius. Both tests are conservative. The cone test is also exact for shadows, since no caster wholly outside a cone can cross a ray from its apex to a receiver inside it. Skinned meshes have no bounds after posing and are never culled. In the alley at 1280×720 on radv (RX 9060 XT), a frame through a reused context, the median of 30:

  | | shadow draws | frame |
  |---|---|---|
  | before (moon only) | 479 | 11.6 ms |
  | moon, lamps and floodlight (26 views), no culling | 12 474 | 78 ms |
  | frustum culling | 2 162 | 21.2 ms |
  | frustum and cone culling | 1 340 | 17.0 ms |

  The sun's own view still draws 477 of 479 casters (its box covers the alley); the new binary on the M0 scene is 11.5 ms. On lavapipe a frame goes from 2.01 s to 2.18 s.
- **`MeshRef.casts_shadow`** (default `true`) takes a mesh out of every shadow view, the sun's too: the roadmap's "per-object shadow-casting opt-out". A lamp's glass and bulb surround its own light and would shadow everything it lights. `MeshRef` now rejects unknown keys, so a misspelled opt-out is `SCENE_COMPONENT_ERROR`.
- **A local caster is never the sun.** `shadow_caster_index` is the directional caster's alone. The first version set it for any caster, and the last local caster in a scene was then shaded through the sun's matrix: unshadowed, except by accident.
- **Byte-identical without local casters.** Every existing golden (23 scenes at 64² and 256²), the campsite's render and the alley's start view at M0 render byte-identically to the previous binary.

## Alternatives considered

- **A 2D atlas with per-light tile sizes**, instead of a uniform array. It would allow a per-light resolution (a floodlight at 1024, a lamp's faces at 256) and one render pass with viewports. It needs a packer, manual UV clamping to a tile (the array clamps per layer for free), and every view in one pass shares one viewport-sized depth clear. At the alley's distances 512² is already finer than the sun's 2.5 cm texel (about 1.4 cm on the street under a lamp, 1.2 cm on the shutter beside the floodlight), so a uniform size gives nothing up yet.
- **Separate textures per light.** Every view would need its own binding, and the skinned pipeline has no group to spare; the shader can't index an unbounded set of textures without binding arrays.
- **Hardware cube textures (`texture_depth_cube_array`) for point lights.** Seamless lookups for free, but PCF on a cube means offsetting the lookup direction, a different kernel from the sun's and the spots', and a second texture and sampling path. Wide spots would still need some faces only, which a cube can't skip. Six layers of the same array keep one sampling path and one kernel, at the cost of the guard band.
- **Dual-paraboloid maps for point lights.** Two views instead of six, but a paraboloid projection bends straight edges, which a rasterizer can't do per pixel. Large triangles (the alley's walls and street) come out visibly wrong unless they're tessellated.
- **One wide perspective view for a wide spot.** A single 170° view of an 85° lamp has a texel 11× coarser at its centre than a cube face's; the side faces' coverage of the street around a lamp is much better, and with culling, five faces cost about what one wide view does in draws.
- **A budget in lights (say 8 local casters).** Simpler to say, but six point lights cost what 36 spots do; the views are the cost.
- **Rasterizer depth bias** for the perspective views: rejected for the sun by ADR-0019 (it erodes shadows), and its slope term depends on the driver.
- **Linear (distance) depth instead of perspective depth.** A fragment stage in every shadow pipeline to write it, and a format of its own; with `Depth32Float`, near 0.05 m and range 16 m, perspective depth already resolves under a millimetre at 14 m.
- **A per-light near plane** to keep a lantern from shadowing its own light. Fragile (a cube face's near plane is a plane, not a sphere, and a lantern isn't a sphere either), and it would also drop shadows from anything else that close. An explicit per-mesh opt-out says what's meant.

## Consequences

- The alley's four wall lamps, its pole lamp (5 faces each) and the floodlight (one view) cast shadows, 26 of the 32 views: the car's shadow falls toward the garage door, the bins' along their wall, window reveals shade their panes. Their lanterns opt out: the frame's bars, centimetres from a point light, threw hard wedges right across the street, which a lamp with a real bulb's size wouldn't. That's soft shadows from a sized source, later (*alley P28*). The shadows read faintly in the full views, since the sky's image-based fill still lights everything (P1, P27). Before/after: `games/alley/screenshots/2026-12-03-m1-localshadow-{start,flood,lamp,car,bins}-{before,after}.jpg`.
- New goldens: `render_spot_shadow` (a narrow spot's one view and a wide spot's faces), `render_point_shadow` (a point light in a closed room, its shadow on the floor, the ceiling and two walls) and `render_cutout_local_shadow` (grilles' holes as pools of light from a spot and, through a double-sided grille seen from behind, a point light). radv and lavapipe differ by at most 6, 6 and 10 levels (3 pixels over 8). The cutout golden keeps the grille cards out of frame: their own hole edges under MSAA differed by up to 150 between drivers.
- Where two receivers meet in an inside corner (a floor against a wall, both lit by the same local light), each one's PCF kernel reaches the other's texels and darkens a line about a pixel wide, as the sun's does. It reads as a faint contact line; the acne test checks floors and walls separately for that reason.
- A frame with local shadows costs about 0.2 ms more per view in the alley, mostly draw submission. Clustered culling of lights doesn't change that; instancing (M2's *alley P12* item) would.
- The light list's shadow slot and the shadow-view buffer are ready for cascades to add views, if they go in the same array.

## Revisit when

- A scene wants a per-light resolution (a stadium floodlight 40 m away, or many small point lights that need less than 512²): then the atlas, with tiles allotted by size and distance, and the budget in texels rather than views.
- Cascaded shadow maps land (next in Now): their views could share this array and its PCF path, or stay a separate map; the sun's culling is already in place.
- A source with a size matters (lantern frames, *alley P28*; *campsite P34*'s sphere lights): contact-hardening (PCSS) with a blocker search sized by the light's radius, and then the lanterns' bodies can cast again.
- Draw submission dominates a frame: per-view instancing or GPU-driven culling, and caching a static light's views across frames instead of redrawing them every frame.
- A scene runs into the budget for real: a configurable budget, or shadows that switch off by distance from the camera.
