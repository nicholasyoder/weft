# ADR-0107: See-through surfaces, sorted in a pass of their own

- **Status**: accepted
- **Date**: 2027-01-01
- **Supersedes**: the blend stand-in of [ADR-0048](0048-alpha-modes-cutout-and-a-blend-stand-in.md)

## Context

`alpha_mode = "blend"` was drawn opaque, as the surface over black. Glass hid the room behind it (*alley P23*), smoke couldn't be drawn at all, and water, the next thing on the roadmap, is see-through by nature: bent, tinted by its depth and mirror-like at a slant.

Three things in the frame stood in the way. Ambient occlusion ([ADR-0105](0105-screen-space-ambient-occlusion.md)) needs the finished opaque scene and mustn't darken glass, so glass has to come after it, but it worked on the resolved image, when the samples that keep edges smooth were already gone. The GPU culls and compacts draws without an order ([ADR-0085](0085-gpu-driven-culling-indirect-draws-and-a-depth-prepass.md)). And a shader can't read the targets it's drawing to.

It also has to cost nothing, and change nothing, in a scene without it.

## Decision

**A pass after ambient occlusion and before bloom, drawn back to front into the same multisampled target, with copies of the opaque scene's depth and color for its shaders to read.**

The order is now: shadows, main pass (opaque, cutouts, sky), ambient occlusion, **see-through**, bloom, tone map, UI.

- **Edges.** The main pass keeps its samples when something see-through follows, ambient occlusion is subtracted from them as well as from the resolved image, and the pass draws over them and resolves again. Glass has the same antialiasing as everything else, with no layer to composite.
- **Order.** The list is made on the CPU, whichever side culls the rest: what's in view, farthest center first, equal depths in entity order. A double-sided surface is two draws, back faces then front. A scatter's placements and crossfading levels sort like entities.
- **What the shaders read.** The scene's depth in metres, one sample a pixel, and its color, haze included. Each is copied only if something drawn reads it. The color is copied again before a clear surface with something drawn behind it since the last copy, so a pane shows in the pane in front of it, at most 8 times a frame; past that the farthest go without. "Behind" is by rectangles on screen, each where the mesh's box and sphere meet.
- **It's opt-in by being there.** With nothing see-through in view there's no list, no copies, no kept samples and no pipelines.

**What a material says:**

```toml
alpha_mode = "blend"
alpha = 1.0                            # how much of what's behind the surface covers, as ever
transmission = 1.0                     # 0 (default) to 1: how much of its body is clear
ior = 1.33                             # 1-3, 1.5 by default: how much it reflects and bends
refraction = 1.0                       # 0-1: how much of that bending to show
thickness = 0.0                        # metres through it; 0 (default): to whatever opaque is behind
absorption_color = [0.25, 0.7, 0.8]    # what's left of white light...
absorption_distance = 0.8              # ...after this many metres
```

`alpha` and `transmission` are different things, as in glTF. Alpha is coverage: what isn't covered is simply behind. Transmission is what the covered part is made of: glass instead of paint.

- **Reflection.** The surface is lit as any other, by the sun, lamps, environment and probes, with its face-on reflectance from `ior` rather than the fixed 4%. What isn't reflected gets in.
- **Refraction.** The view ray is bent by Snell's law and followed for `thickness` (a slab), or to the opaque surface behind (a body such as water); the scene's color is read where it ends on screen.
- **The guard.** That place may be of something in front of the surface. If any of the four texels the lookup blends is nearer than the surface, it's read straight behind instead.
- **Absorption.** Beer-Lambert, `exp(-σ · metres)`, over the same path.
- **Haze.** The scene's color has the haze from the eye to it. What lies this side of the surface is taken off and the surface has its own, so nothing is hazed twice.

Every default leaves plain blending, and the six new fields are left out of a dump at their defaults. A value out of range is `RENDER_INVALID_MATERIAL` naming the field. So is any of them on a material that isn't `"blend"`, where it would do nothing.

**Light probes** don't sort, so a `"blend"` surface is still captured over black. One with any `transmission` isn't captured, so a probe sees the room behind clear glass.

### The alley

Its walls are shells, and with real glass the sky showed through them. `scenes/rooms.toml` puts dark storeys behind every facade, and a furnished, lit room with its own lamp behind ten windows, one of them at street level. One window, where a room would cut into the next building's, still glows. Reference images that changed: `render_alpha.golden.png` (its pane now shows the box behind it), and a new `render_see_through.golden.png`.

### Cost

RTX 5000, 1280×720, 4× MSAA; GPU ms:

| | Before | After | The pass |
|---|---|---|---|
| Hiker, standing | 10.16 | 10.18 | – |
| Hiker, `--moving` | 15.41 | 15.44 | – |
| Alley as it was, its glass blended | 3.9 | 4.0 | 0.15 |
| Alley with its rooms, lamps off | | 4.3 | 0.21 |
| **Alley as shipped** | 3.9 | 5.2 | 0.23 |

Of the alley's 1.3 ms, 0.9 is ten more lamps that every pixel loops over, which clustered lights would take back. The hiker draws nothing see-through; the difference is within what two runs of one build differ by. The alley's figures are medians of 150 frames, after the GPU's clock had settled: shorter runs varied twofold.

The hiker, the campsite as it was and 34 engine fixtures, on the RTX 5000 and lavapipe, give the same PNG from the build before and this one, but for `render_alpha`.

## Alternatives considered

- **A separate multisampled layer, composited.** Needs its own alpha and can't be refracted into; drawing over the kept samples needs neither.
- **Drawing in the main pass.** No copy of what's behind could exist, and ambient occlusion would darken glass.
- **Order-independent transparency** (weighted blended, per-pixel lists). No sorting trouble, but the first is wrong for strongly covering surfaces and the second wants memory without a bound. Refraction needs an order anyway.
- **Sorting on the GPU.** Worth it for thousands of see-through things. Scenes have tens.
- **One color copy a frame**, as most engines do. Cheaper, but panes vanish behind panes, which a street of windows shows at once.
- **Rough refraction from a blurred chain.** Frosted glass. Nothing asks for it yet.

## Consequences

- Surfaces that cross each other, or a large one around a small one, sort by their centers and can be wrong. Split them.
- Only what's on screen can be seen through a surface: a bent view that leaves the frame repeats its edge, and the guard's straight view beside a foreground object doesn't quite meet the bent one.
- A surface's roughness blurs its reflection but not what's seen through it.
- See-through surfaces write no depth and ambient occlusion doesn't see them. They still cast an opaque surface's shadow: give clear things `casts_shadow = false`.
- An impostor of a `"blend"` mesh is drawn opaque, as it was baked.
- Each one is its own draw unless its neighbour in the order shares everything.

## Revisit when

- The lake needs reflections of what's on screen: this pass has the depth and color they'd march through.
- A scene has hundreds of see-through things in view: sort on the GPU.
- Frosted glass is wanted: a mip chain of the copy.
