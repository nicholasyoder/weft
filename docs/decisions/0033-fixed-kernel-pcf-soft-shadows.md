# ADR-0033: Soft shadows from a fixed 3×3 bilinear PCF kernel, with a normal-offset bias

- **Status**: accepted
- **Date**: 2026-12-01

## Context

The shadow caster's visibility was one `textureSampleCompare` tap per fragment ([ADR-0019](0019-pbr-lighting-and-shadows.md)). The comparison sampler was already `Linear`, so that one tap was hardware 2×2 bilinear PCF. Its ramp is one shadow-map texel wide, though, and the shadow map's texels are 2.5 cm (a 2048² map over the fixed ±26 m ortho volume). At campsite distances a texel spans 3–4 screen pixels, so every shadow edge was a visible staircase with a one-pixel blend between steps. MSAA ([ADR-0032](0032-msaa-on-the-hdr-target.md)) smooths geometric silhouettes only, so the shadow edges were the jaggiest thing left in `screenshots/2026-12-01-msaa.jpg`. This is the last item in the campsite M1 group.

The constraints:
- Both the static and skinned pipelines must get it. They share `pbr_fragment.wgsl` ([ADR-0031](0031-cpu-prefiltered-image-based-lighting.md)), so one function covers both.
- Output must stay comparable across radv and lavapipe within the golden tolerance.
- The existing receiver-side `SHADOW_BIAS` (0.0015 NDC, about 9 cm along the light) was tuned for a single tap. ADR-0019 already found that a bigger depth bias erodes real shadows.

## Decision

- **Kernel: a 3×3 grid of hardware 2×2 bilinear comparison taps, one texel apart, equal weights.** It's `shadow_visibility` in `pbr_fragment.wgsl`, using `textureSampleCompareLevel` (no derivatives, so it's legal anywhere in the light loop). The footprint is 4×4 texels. Against a hard occluder edge the response is a smooth, monotonic, piecewise-quadratic ramp about 4 texels (~10 cm) wide, instead of one texel. In the penumbra test, 5 pixels per line fall in the middle 60% of the ramp, where the single tap had 1.
- **No per-pixel rotation, jitter, or noise.** Every fragment uses the same nine offsets, so every driver evaluates the same taps, and the only cross-driver difference left is the hardware's bilinear-weight precision. That was already there with one tap. A rotated Poisson disk would hide the grid's slight squareness better, but its per-pixel rotation comes from screen position or a hash, which makes the noise pattern part of the golden images and turns into shimmer without TAA to resolve it.
- **The filter radius isn't configurable.** There's no new scene key. A per-`Light` radius in texels would change meaning as soon as cascaded shadow maps give each cascade a different texel size. A radius in world units would need a variable tap count to stay smooth at large radii. And a key on a `Light` that doesn't cast shadows would silently do nothing. The fixed kernel fixes the aliasing, which is what M1 needs. Variable softness belongs with contact-hardening (PCSS), when a scene asks for it.
- **Bias: keep `SHADOW_BIAS`, and add a normal offset of 1.5 texels × sin θ.** The kernel's outer taps reach two texels from the receiver. On a surface tilted away from the light, the receiver's own depth there is deeper than the reference depth, and the fixed depth bias stops covering it below a ~20° sun. Measured on flat ground against a non-casting reference (256², `msaa = 1`):

  | Sun elevation | Old single tap | Kernel, no offset | Kernel + 1.5-texel normal offset |
  |---|---|---|---|
  | 5° | 54% of pixels darkened (max 14) | 100% (max 11) | 0% (max 2) |
  | 10° | 27% (max 11) | 100% (max 14) | 0% |
  | 20° | 0% | 48% (max 9) | 0% |
  | 30°, 45° | 0% | 0% | 0% |

  So the offset fixes the kernel's acne, and also the old single tap's acne at a low sun (M3's sunset). The receiver's lookup point moves along its geometric normal by `shadow_texel_world × 1.5 × sin θ`, where θ is the angle between normal and light. That's zero for a surface facing the light and largest at grazing angles, which is where acne happens. `shadow_texel_world` is a new field in the lighting uniform (it took one of the two padding words), so the offset follows the texel size if the volume or resolution changes. Lowering `SHADOW_BIAS` to 0.0005 with a 2-texel offset was also acne-free. But it changes a value ADR-0019 tuned against erosion, and the current one shows no peter-panning at solid contacts (measured: the shadow starts at the base of a cube at 10° and 29°). So it's left alone. Thin casters (a 2 cm plank) can still leak light at their contact with the current depth bias, which was already true.
- **Fragments outside the shadow volume are unshadowed.** If the lookup falls outside the map's UV range, or past its far plane, visibility is 1. Before this, a clamp-to-edge lookup or a reference depth past the far plane darkened ground downwind of the ±26 m box. It never showed while the campsite's ground was 40 m, and turned the horizon dark as soon as the ground grew to 400 m for P11. Shadows simply end at the volume's edge, which is what the fixed volume already meant. Cascades are the fix for range.

## Alternatives considered

- **One tap, with the shadow map's resolution raised (4096² or 8192²).** It makes steps smaller but never removes them, and costs 4–16× the memory and shadow-pass fill.
- **Castaño's weighted tent kernel (The Witness).** It gets a wider tent from the same bilinear taps by weighting them, with fractional-texel offsets. It's a slightly better filter per tap, but the offsets depend on the receiver's sub-texel position, which makes it more code to reason about. The 3×3 grid's ramp is already monotonic and smooth enough that nobody can see the difference at campsite scale. Worth revisiting if the kernel grows.
- **Rotated Poisson disk.** It hides grid structure, but needs per-pixel rotation (see above).
- **VSM/ESM/MSM (filterable shadow maps).** They allow mipmapped, blurred shadows, at the cost of light bleeding, a different texture format, and a blur pass. That's too much for an edge-softening fix.
- **Slope-scaled bias from screen-space derivatives (receiver-plane depth bias).** It's precise, but needs `dpdx`/`dpdy` of the shadow coordinates. Those are undefined inside the non-uniform light loop, and noisy at MSAA edges. The normal offset needs nothing beyond the geometric normal the shader already has.
- **Rasterizer depth bias.** Rejected by ADR-0019 (it erodes shadows), and it doesn't help with kernel-width acne anyway.

## Consequences

- Shadow edges in the campsite are soft, about 10 cm wide, and the staircase is gone (`games/campsite/screenshots/2026-12-01-pcf.jpg`). Five goldens (the shadow-casting ones) changed at their shadow outlines only, by at most 53 at a few pixels. radv and lavapipe still agree within the existing tolerance.
- Cost: nine filtered comparison fetches per shaded fragment for the one shadow-casting light, instead of one. At 1080p on lavapipe (a CPU rasterizer), `render_shadow`'s end-to-end render time didn't change measurably (0.25–0.26 s, dominated by setup). On a GPU it's 36 texel reads from a cache-friendly 4×4 footprint, small next to the IBL lookups.
- The penumbra is the same width at every distance from the occluder, and the same for every light. It isn't physically sized (a sun's penumbra grows with distance from the occluder). That's PCSS, later.
- The bias is now two-part: a fixed depth offset, plus a normal offset in texels. Anyone changing the shadow map's resolution or volume gets the offset scaled for free through `shadow_texel_world`. Anyone changing the kernel's radius must scale `SHADOW_NORMAL_OFFSET_TEXELS` with it.
- Out-of-volume fragments are lit, so shadows end abruptly 26 m from the camera target. Nothing in the current scenes casts that far away.

## Revisit when

- Cascaded shadow maps land. Then the kernel's world size differs per cascade. Check that the normal offset (already per-texel) still clears acne, and consider blending kernels across cascade seams.
- A scene wants physically sized penumbrae (contact-hardening), like a tall object's shadow blurring with distance, or a softer overcast sun. Then the blocker search and a variable radius of PCSS, and a scene-authorable softness. That's where a per-light key becomes meaningful.
- TAA lands. Then a rotated Poisson disk with temporal accumulation gives a wider kernel for the same tap count.
- Thin-geometry light leaks show up (foliage cards, planks). Then revisit lowering `SHADOW_BIAS` and leaning on the normal offset instead, per the table above.
