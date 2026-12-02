# ADR-0038: Energy-conserving bloom from a 13-tap/tent mip chain, at a Camera strength

- **Status**: accepted
- **Date**: 2026-12-02

## Context

Emissive materials (ADR-0037) let campsite M3's embers carry real HDR energy, but under AgX an ember at `[4, 0.9, 0.12]` only rolls off to a pale, flat shape. A hot thing reads as hot when its light spreads into the dark around it. The [rendering design](../design/rendering.md#emissive-and-bloom) had sketched the shape: a blur chain of the resolved HDR image between the MSAA resolve and tone mapping, firefly-safe, fixed taps, added back at a `Camera` strength that is off by default.

Constraints: scene-authorable and runtime-mutable like `exposure`; off must be an exact no-op so all 14 existing goldens stay byte-identical; one implementation for `engine render`/`weft_render`, a reused `RenderContext`, and `engine play`'s window (all three already share `RenderContext::draw`); any frame size, down to 1×1, without panics or wgpu validation errors; deterministic and golden-testable on lavapipe; bad values fail loudly with a stable code.

## Decision

- **`Camera.bloom: f32`**, default `0.0`, valid in `[0, 1]`. It is the fraction of each pixel's HDR radiance replaced by the blurred image: `mix(hdr, blur, bloom)`, before exposure and the tone curve. Around `0.04`–`0.1` reads as a lens glow; `1` is the blur alone. Re-read every frame (it's extracted with the rest of `Camera`), so a system or Lua script can change it live.
- **Energy-conserving mix, no threshold.** The blur *replaces* part of the frame rather than adding to it, so total radiance is unchanged and every pixel blooms in proportion to its energy. In an HDR frame that's the right selectivity on its own: a lit wall at 0.5 spreads 8% of 0.5 into neighbors that are already about as bright, so nothing visibly changes, while an ember at 8 spreads 8% of 8 into darkness and glows. That's how lens scatter behaves, and it's one parameter with no discontinuity to tune.
- **The chain** (Jimenez, "Next Generation Post Processing in Call of Duty: Advanced Warfare", SIGGRAPH 2014): one `Rgba16Float` texture with one mip per level, level 0 at half the frame size. Downsample passes write level `i` from the resolved HDR frame (for `i = 0`) or level `i − 1`, with the 13-tap filter (five overlapping 2×2 boxes from bilinear taps, weights 0.5 centre / 0.125 corners). The first downsample Karis-averages the boxes (each weighted by `1 / (1 + luma)`), so a single specular firefly can't dominate a box and flicker. Upsample passes walk back up, each blending (`One + One`) a 3×3 tent of level `i + 1` onto level `i`'s own downsample. The tone-map pass does the last tent upsample to full size, divides by the number of levels (level 0 then holds a sum of one blurred copy per level, so this makes it an average), and mixes.
- **Level count.** `bloom_level_count` stops the chain two halvings short of one texel on the short side, so the last level is 4–7 texels across and the glow's reach is a fixed fraction of the frame at any resolution (6 levels at 256², 7 at 1280×720, 8 at 1080p and capped there). It's never 0: a 1×1, 2×1 or 7×7 frame gets one 1-texel-minimum level, and every level size is clamped to at least 1. The chain lives in `FrameTargets`, rebuilt only when the frame size or MSAA count changes.
- **Off costs nothing.** With `bloom = 0` the passes aren't encoded and the tone-map shader's bloom read sits behind a uniform branch, so its arithmetic is the old arithmetic. The chain's textures are still allocated (about a third of the HDR target), so the tone-map bind group always has a level 0 to bind and doesn't change shape when bloom toggles.
- **Validation.** Negative, above 1, or non-finite is `RENDER_INVALID_BLOOM` at render time, with `context.bloom` holding the value (`null` when non-finite). A TOML `nan`/`inf` or a non-number fails earlier as `SCENE_COMPONENT_ERROR`, like every other float field, since scene components pass through JSON.

## Alternatives considered

- **Additive bloom with a brightness threshold (soft knee).** The classic look, and lets the strength exceed 1. But a threshold is a discontinuity in an HDR pipeline (where is "bright" before exposure?), it needs a second knob, and adding energy makes the frame brighter overall as strength rises, so exposure and bloom fight. The energy-conserving mix needs neither, and already leaves dim content untouched in practice (the new golden's sub-1 blue emitter and lit cubes don't move). It's also what the design doc's "firefly-safe filter" pairs with in the reference (Jimenez; Bevy's default is the same mix).
- **A Gaussian blur at full or half resolution.** Wide glows need very large kernels; the mip chain gets a wide, smooth falloff from 13 + 9 taps per level, at a fraction of the cost.
- **Only blooming emissive surfaces (a separate buffer).** Already rejected in ADR-0037: bright specular highlights and the sun's disc should bloom too, and it would cost a target and a bind slot.
- **Bloom strength in the `[environment]` table, or a separate post-processing component.** It's a property of the lens, next to `exposure` and `tonemap`, so it belongs on `Camera`. A post-processing stack can absorb it later if color grading wants the same home.
- **A fixed number of levels.** At 256² a 7-level chain bottoms out at 2×2 and the glow spans the whole frame; at 4K it's a pinprick. Scaling the count with the short side keeps the look the same at the golden size and the game's window size.
- **Allocating the chain only while bloom is on.** Saves a third of an HDR target when off, but the tone-map bind group would need a dummy binding and a rebuild on every toggle. Not worth it yet.

## Consequences

- Hot emitters and highlights glow: the new `render_bloom` golden (256², night, bloom 0.08) shows a soft orange glow around an ember at `[8, 2, 0.3]` and a white one around a cube at `[6, 6, 6]`, while the dim blue emitter, the lit cubes and the sky stay crisp. radv and lavapipe differ by at most 2 per channel on it.
- **Every existing golden is byte-identical.** All 14 golden scenes were rendered at 256² and 64² with the previous commit's binary and this one, on radv and on lavapipe, and every PNG matches byte for byte.
- `TonemapParams` grows from 16 to 32 bytes, and the tone-map bind group gains the bloom level 0 view and a sampler (bindings 2 and 3).
- Bloom on costs 2 × levels − 1 small fullscreen passes per frame plus a 9-tap read in the tone map; at 1280×720 that's 13 passes over at most a quarter of the frame's pixels.
- Because the mix also lightly blurs ordinary content, very high strengths (≥ 0.3) look soft and dreamy across the whole frame. That's the documented meaning of the number, not a bug; the useful range is small.
- The campsite at bloom 0.06 in daylight is essentially unchanged (nothing is hot), with a faint softening at the bright horizon. M3's fire is where it shows.

## Revisit when

- Color grading lands: decide whether bloom, grading and exposure move into one post-processing component, and whether a lens-dirt texture joins bloom.
- The engine adopts physical light units (ADR-0037's revisit): the mix is unit-free and shouldn't need to change, but check the useful strength range.
- Profiling shows the always-allocated chain or the pass count matters on a target device; then allocate lazily or cap the level count lower.
- TAA lands: bloom should run on the resolved, stabilized frame, and the Karis average may become unnecessary.
- Something needs bloom wider than a fraction of the frame (a very large sun), or a per-level tint/radius ("bloom shape"): add a radius control then, not before.
