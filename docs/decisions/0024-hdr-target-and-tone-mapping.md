# ADR-0024: HDR render target, tone mapping, and per-camera exposure

- **Status**: accepted
- **Date**: 2026-12-01

## Context

The main pass wrote lit radiance straight into the `Rgba8UnormSrgb` output, so anything brighter than 1.0 clipped to flat white. A bright sun, a specular highlight, or a strong point light near a surface all lost their shading. This was step 1 of the clustered-forward plan ([ADR-0022](0022-clustered-forward-rendering.md), [design](../design/rendering.md#1-hdr-pipeline)), and IBL, bloom, and physically scaled light intensities all depend on it.

## Decision

- **The 3D passes render into an `Rgba16Float` target.** A fullscreen-triangle tone-map pass then reads it with `textureLoad` and writes the output format. The UI/text pass draws after that, in its own pass with no depth attachment, so text colors are never tone-mapped.
- **The curve is selectable per camera:** `Camera.tonemap = "agx" | "aces" | "none"`, defaulting to **AgX** (Wrensch's minimal fit). AgX desaturates very bright colors toward white instead of skewing their hue, and maps 18% grey close to where the old clamp put it, so existing scenes shift the least. ACES (Hill's fit) is there for a punchier look. `"none"` is the old clamp, kept for debugging and A/B comparison.
- **Exposure is `Camera.exposure`, in stops (EV):** radiance is multiplied by `2^exposure`, default `0.0`. A non-finite value is a structured error (`RENDER_INVALID_EXPOSURE`). From a scene file, TOML `nan`/`inf` already fail at load time as `SCENE_COMPONENT_ERROR`, because they reach serde as JSON `null`.
- The 3D pipelines now always target `HDR_FORMAT`, so they're built once in `RenderContext::from_core` instead of cached per output format. The depth and HDR targets (plus the tone-map bind group) are cached by size instead of rebuilt every frame.
- The tone-map shader applies the sRGB transfer function itself when the output format isn't `*Srgb`, which a window surface can be.

## Alternatives considered

- **Exposure in `[environment]`.** The design doc first suggested this. Rejected because exposure is a property of the camera, not of the scene's lighting. A second camera (a security monitor, a cutscene) will want its own, and auto-exposure will be a per-view setting too. Putting it on `Camera` also needed no new plumbing, since `extract_scene` already reads the camera.
- **One fixed curve.** Simpler, but there's no way to compare against the pre-HDR look or isolate a lighting bug from a curve artifact. Three variants cost about 20 lines of WGSL.
- **Physical-camera exposure** (aperture/shutter/ISO, or absolute EV100). That only makes sense once light intensities are in physical units, and they aren't yet. Relative stops are enough for now and convert cleanly later.
- **Tone mapping in the main fragment shader.** No extra pass, but it breaks as soon as anything needs HDR values after shading: blending, MSAA resolve, bloom.

## Consequences

- Every lit golden image changed and was regenerated after review. Mid-tones moved little. Overexposed regions (the ambient fixture's ground, the multi-light hotspots) now roll off instead of clipping.
- The clear color also goes through the tone-map curve, so the background shifts slightly.
- MSAA (next in the plan) goes onto the HDR target and resolves before the tone-map pass. Bloom and color grading slot in as further passes before it.
- Light intensities are still unitless. Scenes authored now might need re-tuning if physical units arrive.

## Revisit when

- Light intensities move to physical units (lux / lumens). Exposure should then become EV100 or physical-camera based, and auto-exposure becomes worth building.
- Content needs a look that AgX's base curve can't give (AgX's "punchy" or "golden" variants, or a custom LUT). That's the point to add color grading.
- `Rgba16Float` bandwidth shows up in profiling on a target GPU. `Rg11b10Ufloat` is the usual cheaper alternative, if nothing needs alpha.
