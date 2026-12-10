# ADR-XXXX: A detail setting, a triangle ceiling for levels of detail, and shadow layers kept by their casters

- **Status**: accepted
- **Date**: 2026-12-10

## Context

Hiker P16: the hiker's third-person view at the trail's start cost about twice the trail's first-person frame at the same spot (in a window, GPU 27.5 ms against 14.4; offscreen standing 17.4 against 12.35, nearly all of it the main pass's meshes, 14.1 against 9.5). Measuring it found three things.

1. **The shadow layers redrew every tick.** Two causes in how a sun cascade's layer is kept (ADR-0058, ADR-0076, ADR-0085). A changed drawable dirtied every layer its bounds reached whether it cast a shadow or not, so the animated hiker with no shadow, or hidden, redrew the cascades. And `CascadeReceivers::reached_by` (with the cull shader's `reaches_region`) kept a caster whose sweep down the light was inside each plane at one end or the other, one plane at a time: a caster just ahead of the camera, its sweep passing far under the far cascades' slices, reached all four.
2. **The camera's 50° field of view moves every level switch out 1.24×** against the trail's 60°. That's ADR-0068 working as designed: the firs are bigger on screen, so finer levels draw. Nearly all the main pass is the firs' alpha-tested needle cards. Per fir a, the twig levels are 4.07 million, 1.02 million, 254,000 and 64,000 triangles, budgeted at one triangle per pixel of the sphere's bounding square on a 1080-pixel screen.
3. **A fir within ~12 m (at 50°) draws its whole 4.07-million-triangle twig mesh.** That costs about 3 ms of GPU for one fir a, mostly out of frame: from the hiker's camera a fir that near shows its trunk, its crown above the top of the view, and every vertex is shaded anyway.

The user's decisions: keep the hiker's camera at 50°; keep level choice resolution-independent by default (ADR-0068 stands); and give the engine a general detail setting and a sane ceiling on the finest level, rather than tuning the hiker alone.

## Decision

### Shadow layers kept by their casters, receivers clipped by every plane

- `LayerWatch` records what each drawable casts (its shadow class). Only a changed caster, before or after the change, dirties a layer. A mesh that casts no shadow, or is hidden, can move every tick without redrawing a cascade.
- A caster reaches a cascade if some point of the segment its bounding sphere's centre sweeps down the light is within the radius of every receiver plane at once. The segment is clipped by each plane in turn, on the CPU (`CascadeReceivers::reached_by`) and in the cull shader (`reaches_region`). It's still conservative, so no pixel changes: the trail's frames and stats are the same.

### A detail setting: one factor on screen sizes

`engine_render::Detail` is `Scale(f32)` or `Resolution`. Every screen size the camera's view and its shadow views choose levels by is multiplied by its factor before the comparison, so it applies to mesh levels, impostors (ADR-0069), terrain chunks (ADR-0070) and scatter cells (ADR-0078) alike, through the one `LodEye::scale` they share. Above 1, finer levels draw further out; below 1, coarser ones draw nearer.

- `Scale(1.0)` is the default and changes nothing: the same pixels and stats as before, at any resolution.
- `Resolution` is the frame's height over the importer's 1,080-pixel reference: the same triangles per pixel at any resolution. It's a mode, not the default, because a 256-pixel test render or a 4K screenshot would then choose different levels from the 1080p frame they stand for.
- A sun cascade's cap (ADR-0076) is applied after it and isn't scaled: what a cascade's texels resolve doesn't depend on the camera's quality. Light-probe captures choose from the probe, as before.
- It belongs to the renderer, not the scene: `RenderContext::set_detail` (and `WindowRenderer::set_detail`), `render --detail` / `weft_render`'s `detail` (a number, or `"resolution"`), and `play --detail`. Nothing is added to a scene file or the world dump, as with `--width`. `render`'s JSON reports it as `detail`. Anything but a finite number above 0 or `resolution` is `RENDER_INVALID_DETAIL` (`context.detail`).
- It's a pure function of the frame's size, and part of each view's culling key through the eye's scale, so `render` stays deterministic and a reused context draws what a fresh one does.

### A ceiling on the finest level: the reference screen's pixels

`engine import --lod` gives no part a drawn mesh of more triangles than the 1080p reference screen has pixels (`lod::MAX_TRIANGLES`, 1920 × 1080 = 2,073,600). The levels are switched at one triangle per pixel of the sphere's bounding square. A sphere never covers more than the whole screen, however near it comes, so a level with more triangles than that never meets the budget. A part over it with a generated level within it draws that level as its own mesh (`lod::finest_in_budget`), the levels before it are dropped, and its finer form isn't stored. Its `bounds`, and so its group's level sphere and every other switch size, stay the source mesh's. A part with no level within the ceiling keeps its mesh.

For the trail's firs, fir a's twig draws 1,016,532 triangles at its finest (was 4,066,119) and fir b's 551,825 (was 2,207,296). Nothing else in the trail's or the hiker's stores is over it.

## Alternatives considered

- **A per-group or per-part triangle cap below the screen's pixels** (500,000, say). It was measured. Capping fir a at 254,000 and fir b at 552,000 saves 2 ms at the hiker's start, but each kept needle card is then scaled 4× to keep the coverage, and up close the crowns read as coarse straw. The screen's pixels follow from the budget the levels already use; a smaller number is a look choice, and the detail setting already makes that choice per machine.
- **A lower triangles-per-pixel budget for pruned foliage.** It would move every foliage switch nearer, the same as a detail below 1 but for foliage alone and baked into the store. A renderer setting can be changed without re-importing, and covers terrain and impostors too.
- **Clipping the budget's pixels to the screen at every switch** (`min(s, 1) · min(s, aspect) · H²` rather than `s² · H²`). It gives the same ceiling and moves only switches of levels between 1080² and 1920 × 1080 triangles, which nothing has. Not worth the second rule.
- **A per-card simplification** (each folded needle card made one quad), keeping every card at its size with a quarter of the triangles. It would fix the close-up coarsening, but needs a card-shape detector that generalises beyond Poly Haven's firs. Recorded below as the next step.
- **Detail in the scene file or the world dump.** It's a quality setting of the machine drawing the scene, like the resolution, not part of the world. A game that wants a default can pass one.
- **A narrower field of view's levels compensated automatically** (screen size computed at a fixed reference FOV). That would draw a zoomed-in view with levels too coarse for what's on screen. The user kept resolution- and FOV-correct selection as the default.

## Consequences

Offscreen, release, radv on an RX 9060 XT, 1280×720, `render --frames 30`, medians of three interleaved runs (GPU frame / main pass / meshes, ms). "walk" is the hiker five metres up the trail, a fir a beside it, its crown above the view. Medians of five interleaved runs:

| view | before | ceiling | ceiling + `--detail 0.8` |
|---|---|---|---|
| trail start, standing | 12.31 / 12.11 / 9.46 | 12.30 / 12.10 / 9.45 | |
| trail start, `--moving` | 21.14 / 12.10 / 9.45 | 21.13 / 12.08 / 9.44 | |
| hiker start, standing | 17.35 / 17.15 / 14.09 | 17.33 / 17.14 / 14.09 | 11.93 / 11.74 / 8.56 |
| hiker start, `--moving` | 27.34 / 17.13 / 14.08 | 27.32 / 17.11 / 14.07 | 20.01 / 11.72 / 8.56 |
| hiker walk, standing | 18.93 / 18.73 / 15.66 | 15.91 / 15.72 / 12.66 | 12.04 / 11.84 / 8.89 |
| hiker walk, `--moving` | 31.21 / 18.66 / 15.62 | 26.89 / 15.71 / 12.65 | 21.24 / 11.80 / 8.88 |

"Before" includes the shadow-layer fix; it changes no offscreen frame (each is either one still frame or every view forgotten), only a window's frames with ticks between them: the hiker's start in a window went from 27.5 to 24.1 ms of GPU (shadows 10.1 → 6.6), cascades 2 and 3 redrawn on the wind's schedule as on the trail.

- The trail's and the hiker's start views don't draw any fir at its finest level, so the ceiling changes neither: their main-pass levels and stats change by a few instances in the finest band, their timings are within noise. Walking past a fir, it saves 3 ms of GPU at the walk pose (one fir a within reach), and with it out of frame, the frame is the same to the eye (mean difference 0.06 of 255 in the crowns' region).
- The look cost of the ceiling is close up: looking up into a fir a's crown from 5 m, its needle cards are drawn twice as long (a quarter of them, each scaled 2× about its centre). Further than ~10 m, or with the crown above the view as from the hiker's camera, it can't be told apart.
- The detail setting is the lever for the hiker's 50°: `--detail 0.8` (about 60° / 50°'s ratio) puts its start view under the trail's frame. Coarser levels read a little fuller and greener (pruned cards are closer to a supersampled look, ADR-0068), and impostors take over nearer. The hiker keeps 1 until its look is judged in play.
- Default renders are byte-identical: every golden and stat is unchanged.
- The kit library `games/trail/scenes/kit/firs.toml` changes two twig `MeshRef`s; no new blobs (the levels were already in the stores).

## Revisit when

- Looking up into a near crown (first person, or a camera that tilts up) shows the coarse needles in play: a per-card simplified finest level that keeps every card at its size.
- A scene draws many objects at their finest level at once: a per-frame triangle budget in the renderer, scaling detail down while a frame is over it (that needs frame history, which `render` doesn't have, so a window-only mode).
- Detail is wanted per kind of object (foliage coarser than rocks): a per-`MeshRef` bias multiplied with the global one.
- Displays well above 1080p become the norm: `Resolution` as the default for `play`, with renders kept at 1.
