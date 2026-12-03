# ADR-0052: Cascaded shadow maps: four sphere-fitted, texel-snapped cascades, blended

- **Status**: accepted
- **Date**: 2026-12-03

## Context

The directional caster had one 2048² orthographic map over a fixed box, ±26 m across and ±30 m deep, around the camera's look-at target (ADR-0019, ADR-0033). Its centre was snapped to whole texels so edges didn't crawl (campsite P29). Past the box nothing was shadowed, and the campsite's distant props and far ground lost their shadows (*campsite P17*). The alley's log said the moon's shadows stopped short of the far end of its 42 m street (*alley P18*). Every receiver got the same 2.5 cm texel, at 1 m and at 25 m.

What was there to reuse: the 3×3 bilinear PCF kernel with a normal offset in texels (ADR-0033); local views with biases in texels and a 5-texel guard band (ADR-0051); per-view frustum culling of bounding spheres, already applied to the sun's view; and the lighting group, whose binding 1 was the sun's 2D map.

## Decision

- **Four cascades** (`SHADOW_CASCADES`), each 2048² in one layer of a `Depth32Float` 2D array, which is now lighting binding 1 (`texture_depth_2d_array`). They're drawn only when a directional light casts.
- **Splits: the practical scheme**, λ = 0.75 of the logarithmic split plus 0.25 of the uniform one, from the camera's `near` to the shadow distance. For a 60° camera at 16:9 they fall at 6.7, 14.9, 32.1 and 100 m, with texels of 0.77, 1.7, 3.7 and 11.5 cm (the old single volume's were 2.5 cm everywhere).
- **The shadow distance is `Camera.shadow_distance`**, 100 m by default (the default `far`), clamped to `far`. It's a property of the view, like `exposure` and `bloom`, and is re-read every frame, so a script can change it. A value that isn't a finite distance past `near` fails with `RENDER_INVALID_SHADOW_DISTANCE`, whose context is `{shadow_distance, near}`. The cascade count, resolution and λ aren't settings.
- **Each cascade bounds its slice with a sphere**, whose radius depends only on the slice and the field of view, so a cascade's texel never changes size as the camera turns. Its centre is snapped to whole texels in light space, depth included. The texel grid stays fixed in the world, and a camera move that crosses no texel leaves the matrix bit for bit as it was. Each view is 5 texels wider than its sphere (the ADR-0051 guard), and reaches `SHADOW_CASTER_REACH` = 200 m toward the light past it, for casters outside the sphere (a 10 m wall at a 5° sun throws a shadow 115 m long).
- **Selection and blending.** The receiver's view depth picks the first cascade whose slice reaches it. Over the last 10% of a slice, the shader blends linearly into the next cascade, whose sphere is fitted to include that band. The last cascade fades to unshadowed instead, so shadows end softly at the shadow distance, not at a line.
- **PCF and biases per cascade.** The kernel is the same 3×3 bilinear grid in the cascade's own texels, so its penumbra is about 4 texels: sharper near the camera, softer far off. The biases are in the cascade's texels: a normal offset of 2.0 × sin θ, and a depth bias of 2.0 along the receiver's ray toward the light. That ray lowers the reference depth without moving the lookup's texel. They replace the fixed NDC `SHADOW_BIAS` and `shadow_texel_world`. Swept over a 400 m ground at elevations from 2° to 80°, with four azimuths and three cameras: 1.0/1.0 darkened open ground by up to 8 levels, 1.5/1.5 and 1.5/2.0 by 3 (and by 2.1 at 5° in the test), 2.0/2.0 by none.
- **Culling.** Each cascade culls its casters with the existing per-view frustum test, for that cascade's box.
- **One uniform buffer for every shadow draw of a frame.** Four cascades plus the local views raised the alley's shadow draws from 1 340 to 2 493. Each draw had written its own pooled buffer, and the frame went from 17.1 to 22.5 ms. Now every view's culled draws lay their `Uniforms` out once, at the adapter's offset alignment, in one buffer (allocated on first use, grown to a power of two), written once a frame and bound at a dynamic offset per draw. The shadow pipelines' group 0 is a dynamic-offset layout of the same `Uniforms`. The output is byte-identical.

  Alley, 1280×720, radv (RX 9060 XT), a frame through a reused context, median of 30:

  | view | before | cascades, a buffer per draw | cascades, one buffer |
  |---|---|---|---|
  | start | 17.1 ms | 22.5 ms | 14.9 ms |
  | gate | 16.4 ms | 23.0 ms | 14.2 ms |
  | long (from outside the mouth) | 16.8 ms | 21.8 ms | 14.5 ms |

  The cascades draw 231, 458, 462 and 462 casters in the start view. On lavapipe a frame goes from 2.17 s to 2.33 s, mostly the fill of three more 2048² layers.

## Alternatives considered

- **Keeping the old single volume as a setting** (a `shadow_cascades = 1` that's byte-identical to before). It would have kept the shadowed goldens still, but it's a second shadow path to maintain for a look nobody wants: the volume ends at a box, its texel is coarser near the camera, and it's centred on a target that a first-person camera puts 1 m ahead. The goldens moved instead, each reviewed.
- **Fitting each cascade to its slice's light-space bounding box.** That's tighter (up to 2× fewer texels wasted in the wide far cascade), but the box changes size as the camera turns, and with it the texel size, so every edge swims. Stable cascades need a fixed size.
- **Picking the cascade by which map holds the receiver** (the finest cascade whose square contains it), instead of by view depth. It uses more of each map, but the blend band between maps is harder to define, and a depth-selected band is a plain function of distance that the tests can find in a picture.
- **A constant penumbra in world units** (the kernel's taps spread further apart in fine cascades). Taps more than a texel apart give a stepped ramp. At game resolutions a near cascade's 4-texel ramp is still 3 to 6 pixels wide; only a low-resolution frame sees it under a pixel (so the 128² penumbra test now renders at 720²). A physically sized penumbra is PCSS.
- **Fewer cascades (3) or smaller maps** to cut draws. Draw submission was the cost, not fill, and batching the uniforms paid for all four.
- **Fitting the caster reach to the scene's bounds** each frame instead of a fixed 200 m. It's exact, but it's another per-frame pass over the casters. Ortho `Depth32Float` resolves well under a millimetre over 450 m of depth anyway.

## Consequences

- **Shadows reach as far as the camera sees by default, at any position.** The campsite's distant view (the camp 35 m off, across the sun) is shadowed now; before, the props cast nothing: `games/campsite/screenshots/2026-12-03-cascades-distant-{before,after}.jpg`. Its standard view is nearly unchanged, its shadows a little crisper (`…-standard-…`).
- **In the alley the visible change is small.** With the moon high in the south-west, the old box was stretched along the street and already reached the gate from the start, so P18's "the far end is unshadowed" was mostly wrong. The start and gate views change only at shadow edges. The long view from outside the mouth gains shadows near the camera (the car, the street beyond the east wall): `games/alley/screenshots/2026-12-03-m1-cascades-{start,gate,long}-{before,after}.jpg`. What does keep the moon's shadow off the street is the facades. They're one-sided shells facing into the alley, single-sided casters cull back faces in the shadow pass (ADR-0049), and the moon sees their backs, so it shines through the west wall, shadowed only by the window reveals (`…-start-moon20x.jpg`, the moon at 20×). That's *alley P31*.
- **Goldens.** Twelve moved, all only at sun-shadow edges, which are sharper now: the near cascade's texels are a third or less of the old 2.5 cm. Each was reviewed by eye, with no new acne or detachment. Six had moved past the tolerance (`render_alpha`, `render_emissive`, `render_ground`, `render_hdr`, `render_occlusion`, `render_two_sided`); six were still within it but were updated too (`render_ambient_environment`, `render_bloom`, `render_shadow`, `render_skybox`, `render_sun_disc`, `render_uv_tiling`). In `render_two_sided`, the dark band under the far grille's bottom holes was there before, only blurred. Goldens without a sun caster are byte-identical. All pass on radv and lavapipe.
- **Tests.** In `crates/engine-cli/tests/cascaded_shadows.rs`:
  - a pillar 60 m out casts its shadow, and none with `shadow_distance = 40`;
  - a one-pixel camera step over shadowed ground, at a height in each cascade, moves the image by exactly a pixel and changes nothing else (unsnapped: 19 levels);
  - a wall's shadow strip crosses every split with no jump in level or edge, and no darkening beside it (it fails with spheres fitted too small);
  - no acne at 2° to 20°;
  - `inspect`, errors, and a script.

  Unit tests cover the splits, the guard band for four sun directions, texel size under rotation, the grid fixed in the world, and bit-identical matrices. There's also a reused context that's byte-identical to a fresh one.
- **Memory.** The sun's maps are 64 MiB of depth, allocated with the context (16 MiB before).
- **Trade-off.** A cascade's penumbra grows with distance (0.03 m near, 0.46 m past 30 m), and there's a gradient across each blend band rather than a step.

## Revisit when

- A scene's camera has a narrow field of view and a long distance (a scope), or a wide world wants more than 100 m: then a configurable count, or a map-based selection.
- The caster reach clips a real shadow (a mountain at sunset), or a dense world draws too much toward the light: fit the reach to the casters' bounds.
- Draw submission dominates again: instancing and GPU culling (*alley P12*), and caching the far cascades of a static scene across frames.
- PCSS lands: a blocker search sized per cascade, and the penumbra in world units.
- One-sided shells need to cast from behind (*alley P31*).
