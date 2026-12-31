# ADR-0105: Screen-space ambient occlusion

- **Status**: accepted
- **Date**: 2026-12-31

## Context

The environment lights every point as if it saw the whole sky, but for what a material's occlusion map ([ADR-0043](0043-occlusion-maps-and-specular-occlusion.md)) or a light probe's box ([ADR-0054](0054-local-light-probes.md)) says. Nothing darkens where one thing meets another, so a figure standing in shade floats: its shoes and the ground under them are equally bright. The hiker's M4 is about looking right up close, and the sun's shadow maps do nothing in the shade.

It has to work with a forward renderer with MSAA and no G-buffer, run on lavapipe, touch only the environment's light, not shimmer without temporal anti-aliasing (there is none), and leave every scene that doesn't ask for it byte for byte as it was.

## Decision

**Ground-truth ambient occlusion (GTAO, Jimenez et al. 2016, in the form of Intel's XeGTAO) from the main pass's depth, taken off the environment's light after the pass and before bloom.** Off by default.

```toml
[environment.ambient_occlusion]
strength = 1.0       # 0 (the default: off) to 4: the power the share of sky seen is raised to
radius = 0.5         # metres within which a surface hides the sky, 0.01-10
quality = "medium"   # "low" (8 samples a pixel), "medium" (18), "high" (48)
```

It sits in `[environment]` beside `haze` and `wind`: it's about how the sky's light arrives, a system can write it, and the world dump always has it. A bad value is `RENDER_INVALID_ENVIRONMENT` (`ambient_occlusion.<field>`), an unknown key or quality `SCENE_PARSE_ERROR`.

**How it reaches only the environment's light.** With it on, the main pass has a second HDR target, resolved like the first, for the part of each pixel's color that is the environment's (diffuse and specular, haze's transmittance included). Then

`frame − (1 − visible^strength) · environment`

is one blended pass. The sun, lamps and glows aren't in the second target, so a scene lit by them alone doesn't change by a bit. The sky and particles don't write it.

**The passes**, all at full resolution:

1. Depth, its first sample, as metres in `R32Float`, and four coarser levels for far samples.
2. The visible share. Normals come from the depth's nearer neighbours. Each slice's two horizons are the highest samples within `radius`, fading out from 0.4 of it, so a thing in front of a distant wall draws no outline there. Under about a pixel and a half of radius it fades out.
3. A blur across and down, over exactly the 4×4 tile the sampling pattern repeats on. A pixel off the middle one's plane counts less or not at all, so nothing crosses a silhouette.
4. The subtraction.

The pattern is fixed: no random numbers, nothing kept from the last frame, so a frame is still a pure function of the world and tick.

**Two departures from XeGTAO**, both found by tests on flat surfaces:

- The share is divided by what the same slices would see with nothing in the way, which has a closed form. A few slices only average to 1 over many pixels; divided, an open surface is exactly 1 at each pixel, and there is that much less noise to blur.
- A sample must rise off the surface's own plane, by 1–5% of its distance, to count. Snapped to a pixel it isn't quite in its slice, and a floor at a grazing angle hid itself.

**Off is off.** The second target's code is behind `override AMBIENT_OCCLUSION`, as haze's is, and pipelines are cached by samples, haze and ambient occlusion. The hiker's scene and every engine fixture that renders give the same PNG from the build before and this one.

**Tuned on the hiker** at `strength = 2`, `radius = 0.5`. 1 is what's measured, and beside a wall as high as the radius a surface keeps ~70% of its sky; 2 plants the shoes in open shade without dirtying the face.

### Cost

RTX 5000, 1280×720, 4× MSAA, 30 frames, the hiker's scene; GPU ms:

| | Frame, standing | `--moving` | Its own passes | Main pass |
|---|---|---|---|---|
| Off | 9.33 | 14.55 | – | 9.14 |
| Low | 10.00 | 15.23 | 0.38 | 9.33 |
| **Medium** | **10.12** | **15.37** | **0.52** | **9.33** |
| High | 10.51 | 15.79 | 0.94 | 9.33 |

So 0.8 ms at medium: 0.5 in its passes, 0.2 for the main pass's second target, and 0.1 between passes. At 1920×1080 its passes take 1.16 ms, in proportion to the pixels.

## Alternatives considered

- **A depth pass of everything first, then ambient occlusion sampled in the main pass's shading.** The usual way, and each MSAA sample would be darkened by its own surface. But the wood's depth is most of its vertex cost over again, skinned and terrain passes would need prepass twins, and every material's bind groups a new texture. The second target costs 0.2 ms.
- **Multiplying the finished frame.** No second target, but it darkens sunlight, which is wrong and looks like dirt.
- **Hemisphere SSAO** (Crytek, Alchemy). Simpler; needs more samples for the same noise, and its strength is a look rather than a share of sky.
- **HBAO+.** Similar in cost and result; GTAO weighs by the cosine exactly, so its share of sky can be checked against a known answer, as the tests do.
- **Half resolution.** Most of the 0.5 ms back, for halos around foliage and hair, which this scene is full of.
- **Temporal accumulation**, as XeGTAO expects. It needs motion vectors and makes a frame depend on the last, which `render` can't.
- **Bent normals and specular occlusion from them.** Reflections are darkened by the same share as diffuse light. Worth it with glossy things in corners.
- **Ray-traced or baked.** Hardware this doesn't require, or things that don't move.

## Consequences

- Contact darkening everywhere the camera sees, for anything the main pass draws: skinned, cutout, terrain, impostors, scatter.
- It knows only what's on screen. What's behind the camera or hidden behind something hides no sky, and contact fades at the frame's edge.
- Leaves and grass count as solid to the depth behind them within the radius, so undergrowth darkens a little more than it should. With the camera creeping by a fraction of a pixel, the hiker's view flickers 9% more than without (the mean second difference between frames), nearly all of it in the foliage; the hiker and the path, 0.5%.
- At a silhouette under MSAA the pixel's whole environment light is darkened by its first sample's share.
- It multiplies a material's occlusion map: the map holds detail finer than depth sees, but where both describe one crevice it's counted twice.
- Light probes are captured without it.

## Revisit when

- Temporal anti-aliasing arrives: fewer samples and noise that moves.
- A scene shows a polished thing in a corner reflecting sky it shouldn't: bent normals.
- 0.8 ms is wanted back at higher resolutions: half resolution with an upsample that knows depth.
