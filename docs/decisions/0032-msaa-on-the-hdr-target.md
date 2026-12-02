# ADR-0032: MSAA on the HDR target, per-camera sample count, resolved before tone mapping

- **Status**: accepted
- **Date**: 2026-12-01

## Context

The main pass rendered one sample per pixel (`sample_count: 1` everywhere), so every silhouette was a staircase. At 1280×720 the campsite's prop edges and its horizon line are visibly jagged (campsite P3). That's the fourth item in the campsite M1 group. The architecture is forward shading ([ADR-0022](0022-clustered-forward-rendering.md)), so hardware MSAA works through the existing pipelines with no G-buffer. [ADR-0024](0024-hdr-target-and-tone-mapping.md) already planned for MSAA to sit on the `Rgba16Float` target and resolve before the tone-map pass.

What the drivers we test on offer for `Rgba16Float` color and `Depth32Float` depth together:

| | WebGPU guarantee | radv (RX 9060 XT) | lavapipe |
|---|---|---|---|
| sample counts | 1, 4 | 1, 2, 4, 8 | 1, 4, 8 |

Counts other than 1 and 4 need wgpu's `TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES` and vary by driver. 2 works on radv but not lavapipe, which is what CI runs.

## Decision

- **The main pass is multisampled.** Its color target is a multisampled `Rgba16Float` texture that resolves into the existing single-sample HDR texture at the end of the pass. The tone-map pass reads that texture unchanged. The depth buffer has the same sample count. Everything in the main pass follows the count: the static and skinned PBR pipelines and the sky (whose far-plane depth test now runs per sample, so the sky fills exactly the samples a silhouette left uncovered). The shadow pass, tone-map pass, and UI/text pass don't. They have their own single-sample targets, and text keeps drawing after tone mapping at 1:1 in screen space ([ADR-0014](0014-text-rendering-and-minimal-ui.md)). The multisampled color is stored with `StoreOp::Discard`, since only the resolve is read again.
- **The sample count is `Camera.msaa`, default 4.** Like exposure and the tone-map curve ([ADR-0024](0024-hdr-target-and-tone-mapping.md)), it's a property of the view, and putting it on `Camera` makes it scene-authorable with no new plumbing. The same field drives `engine render`, `weft_render`, and `engine play`. 4 is the only multisampled count every adapter supports for these formats, so the default renders everywhere. `msaa = 1` turns MSAA off.
- **Bad counts fail loudly with stable codes. Nothing falls back.**
  - `RENDER_INVALID_MSAA` (`context.requested`): anything other than 1, 2, 4, 8, or 16. This is checked at scene extraction, before any GPU work. A negative, fractional, or string value is already a `SCENE_COMPONENT_ERROR` at load time.
  - `RENDER_MSAA_UNSUPPORTED` (`context.requested`, `context.supported`): a valid count this adapter can't do for both formats, with resolve. The device enables `TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES` when the adapter offers it, so the supported list is the driver's real one. Without it, the list is WebGPU's guaranteed `[1, 4]`. `RenderContext::supported_msaa()` exposes the list.

  Falling back, say from 8 to 4, would make the same scene render differently per machine with nothing in the output saying so. That's the silent-degradation failure mode the CLI contract rules out. A scene that wants 8× has asked for something specific. If it can't have it, it should be told which counts it can have.
- **Pipelines and frame targets are cached per sample count.** The three main-pass pipelines are built on first use for each count and kept in a map, since a pipeline's sample count must match its attachments. The frame targets are rebuilt when the size *or* the count changes. A live session whose camera switches `msaa` keeps working, and switching back reproduces the earlier frame exactly.
- **The resolve is the hardware box resolve, before tone mapping.** It averages linear HDR radiance per pixel, then the tone-map pass runs once per pixel.

## The HDR resolve tradeoff

Averaging *radiance* and tone mapping the average isn't the same as tone mapping each sample and averaging *display* values. On an ordinary edge (a prop against the ground, a rock against a 1–3× sky) the difference is small. Coverage still produces a ramp, slightly bent by the curve. In the campsite at default exposure, edges resolve cleanly (see `screenshots/2026-12-01-msaa.jpg`). On an extreme edge, where one side is 50× brighter than the other (a sun disc or a specular glint against a dark silhouette), one bright sample in four dominates the average, the pixel tone-maps nearly white, and the edge looks aliased again. That's the classic "HDR MSAA" artifact.

The fix for that is a custom resolve that tone-maps (or Karis-weights, `1/(1+luma)`) each sample before averaging, then un-weights. That's cheap here, because the tone-map pass already reads the HDR target with `textureLoad`. It could read the multisampled texture per sample directly. It isn't done now, for two reasons:
- Nothing in the current scenes shows the artifact.
- Bloom and other post passes planned between the resolve and tone mapping want a resolved HDR buffer anyway.

A weighted resolve would keep producing that buffer and only change how samples are combined.

## Alternatives considered

- **A CLI flag (`--msaa`) or a global render setting.** An agent could flip it per run without editing a scene. But it would split one visual property across two places, and the MCP tool would need a matching parameter. The design doc's constraint is that rendering settings are scene-authorable. A flag can be layered on later as an override, if a use for one turns up.
- **Fallback to the nearest supported count.** Rejected above: silent, and machine-dependent.
- **Only 1 and 4.** Simpler, and identical on every adapter. But it would refuse 8× on hardware that has it. The explicit error keeps that case loud without forbidding it.
- **FXAA/SMAA (post-process AA).** Cheap, and it covers shading aliasing too, but it blurs texture detail and isn't geometric. The planned path is MSAA now and TAA later (the rendering backlog), which also fixes specular shimmer.
- **Tone-map-weighted resolve now.** Better on extreme edges, but it needs its own resolve shader variants for each sample count, for an artifact no current scene shows. See above.

## Consequences

- Every golden image changed, at silhouette edges only. Interiors and textures are untouched, since shading still runs once per pixel. All 13 were regenerated on radv and reviewed side by side with ×4 difference images. radv and lavapipe agree closely: within 3 per channel, apart from the textured goldens' known filtering outliers ([ADR-0026](0026-cpu-mip-chains-and-anisotropic-sampling.md)) and one pixel. That pixel, where the shared ground plane's edge leaves the frame, is covered by one sample more on lavapipe. With one of four samples flipping, a pixel can move by a quarter of an edge's contrast, so the golden outlier cap went from 32 to 48.
- Tests that measure shading at a silhouette (the IBL rim tests) set `msaa = 1`, because MSAA blends rim pixels with the background by design.
- Memory per frame grows by a 4× `Rgba16Float` color target, and the depth target goes from 1 to 4 samples. That's about 40 MB more at 1280×720. Fill cost grows at edges only.
- MSAA smooths geometric edges only. Shadow-map edges (the next M1 item, PCF) and specular aliasing on normal-mapped surfaces aren't touched.

## Revisit when

- Bright-edge aliasing shows up in real content (a sun-lit sky through foliage, bright emissives, specular glints on silhouettes). Then move to a tone-map-weighted resolve, as above.
- TAA lands. MSAA's cost and its interplay with TAA should be re-judged then, and the default may drop to 1 or 2.
- Transparent/alpha-tested foliage arrives. Alpha-to-coverage is the MSAA-native answer for cutout edges and needs the pipelines' `alpha_to_coverage_enabled`.
- A deferred or visibility-buffer path is ever considered. MSAA is a large part of why forward shading was chosen.
