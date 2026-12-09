# ADR-0085: GPU-driven culling, indirect draws and a depth prepass for cutouts

- **Status**: accepted
- **Date**: 2026-12-09

## Context

The trail M4 list asks for GPU-driven culling and draw submission (*trail P22, P31*): cull, choose levels and compact instances on the GPU and draw indirect, so the CPU stops walking every view's drawables and the GPU draws only what survives. The trail's wood costs ~7–9 ms of main pass in a window, the steep middle drops a frame or two at 60 Hz, at 1920×1080 frames drop in ~80 s of a 138 s walk, and wind sway (ADR-0083) adds 1–2 ms walking.

Measuring first (release, radv on an RX 9060 XT, the five `bench` cameras of phase 90, `render --frames 30`, medians of 3), on HEAD before this ADR:

- **The CPU isn't the bottleneck.** `cpu_ms.cull` is ~0.1 ms standing (ADR-0058's memos) and 2.0–2.3 ms walking (`--moving`), out of a render CPU of 3.0–3.4 ms walking. The GPU frame is 12–15 ms standing and 21–25 walking at 1280×720.
- **The main pass is shading cutouts.** Its meshes section is 9.5–13.7 ms of 12–15. With a trivial fragment shader on the cutouts it fell from 13.3 to 6.2 ms on the switchback: ~7 ms is shading needle and leaf fragments, most of them later covered. Cutouts write a sample mask and may discard, so the hardware tests their depth only after shading (late Z), and a fragment behind a nearer needle is shaded anyway. Drawing the terrain first changed nothing, which confirms it. At 64×36, the geometry alone costs 3.4–4.5 ms.
- **What occlusion culling could remove is small.** Estimated from the terrain's depth (`tools/occl.py`), the share of in-frustum big firs the hill hides is 1% at the start, 10% at the switchback, 0% looking down, 69% at the top and 5% on the tread. The wood mostly hides itself, needle by needle, which object-level occlusion can't use.

So GPU culling alone moves the CPU's 2 ms of culling a walking frame off the CPU, and the GPU win, if any, has to come from not shading hidden cutout fragments.

## Decision

**One compute pass culls every view.** Each frame's candidates are the kept drawables (ADR-0058) at each level of detail they may draw, every scatter placement at each level (ADR-0078) and every terrain chunk level (ADR-0070), as one storage buffer of instances: a world sphere, a world box, a level sphere and band, and the slots it writes. A view is a uniform record: its frustum planes, a sun cascade's receiver region (ADR-0076), a spot's cone, where its levels are chosen from (ADR-0068), and its slot and argument bases. `cull.wgsl` runs one invocation per candidate per view and ports the CPU's tests exactly: sphere and box against the frustum, the cascade's receivers and the spot cone, then the level by screen size with the camera's crossfade weight (rounded as Rust's `round`), so the GPU and CPU choose the same levels and fade codes. It writes a flag and a visible-list entry (model index and fade code, ADR-0068) per slot, and counts the view's stats by atomics: entities by a bitset of drawable spans (an entity counts once however many levels it draws), levels, faded, instances, draws.

**A prefix sum compacts.** `cull_scan.wgsl` is a block scan (256 threads × 4 elements, 1,024 a block) over every view's flags at once, up to four levels (a billion slots); `cull_compact.wgsl` writes each survivor to its draw's run of the visible list; `cull_args.wgsl` writes one `DrawIndexedIndirect` per (view, class): the class's index count, its survivors, and its first instance. The CPU lays the classes out once per change of the tables (`CullLayout`, a stable counting sort), not per frame. Every draw is `draw_indexed_indirect`, needing `INDIRECT_FIRST_INSTANCE` (radv, lavapipe and the other desktop drivers have it).

**The CPU keeps a cheap pre-cull of whole classes.** An indirect draw costs ~1.5–2 µs of GPU even with zero instances, and the trail has ~1,570 main classes and ~750 shadow ones a view: drawing all of them added ~2.6 ms of empty draws. Each class keeps the union of its candidates' boxes and level bands (`GroupBounds`), and a view issues only the classes whose union reaches it at a level it can draw (a 1e-3 margin on screen size), which leaves the tens it sees. The main view's classes are drawn in section order (meshes, terrain, impostors) for the section timestamps.

**Shadow layers are kept as before, and the GPU decides the doubtful ones.** A shadow layer that holds this frame's depth is not drawn again (ADR-0058, ADR-0076). The CPU can no longer see what each view culled to, so each layer's key is split in three: what decides it must be drawn (its view, the casters that changed inside it, the wind when it may hold a swaying caster, ADR-0082), what its culling reads besides (the eye its levels come from, the cascade's receivers), and nothing else. A layer whose first part changed is drawn; one where nothing changed is kept; one where only the culling's inputs changed (the camera moved) is left to the GPU: `decide` compares a 96-bit digest of its survivors (sum, xor and count of hashed entries) with the one the layer holds and, when they match, zeroes its draws and skips the layer's clear. A redrawn layer is cleared by a depth-only full-screen triangle, indirect, so it costs nothing when kept.

**A depth prepass for cutouts and crossfades.** At the start of the main pass, every cutout (`alpha_mode = "mask"`) and crossfading (ADR-0068) class is drawn depth only, through a fragment stage that computes only its sample mask (`fs_prepass_*`), into a color target with an empty write mask. Then every class is drawn as before, except that those are drawn with depth `Equal` and no depth write: a cutout through plain `fs_main`, which sets no sample mask and never discards, so the hardware tests depth before shading and shades only what the prepass left in front; a crossfade through its own faded entry point, keeping its dither so its two levels' surfaces, which can meet at one depth, never both write a sample. The clip position is `@invariant`, so both draws compute the same depth. Skinned meshes, impostors and terrain are drawn once, as before. The prepass is part of the main pass, so its time is in `main_sections.meshes`.

**Stats and contracts.** `render`'s `stats` are what the CPU's culling reports, counted on the GPU and read back with the frame: the tests hold them equal, field for field, to the CPU path's on every scene they draw. `stats.timing.gpu_ms` gains `cull` (the compute pass; `null` when culled on the CPU), and `cpu_ms.cull` is now laying the views out. A frame whose buffers would pass one storage binding (128 MiB: ~1.2 million candidates, or two million main slots and their shadow views) is culled on the CPU instead, the same frame; `RenderContext::last_culled_on_gpu` says which. `RenderContext::set_gpu_culling(false)` and `set_depth_prepass(false)` switch either off, for tests and measurement.

**Measured** (release, radv on the RX 9060 XT, the five views, `render --frames 30`, medians of 3; HEAD before → this ADR):

GPU frame, ms:

| | 1280×720 standing | walking | 1920×1080 standing | walking |
|---|---|---|---|---|
| start | 12.23 → 12.89 | 21.39 → 22.16 | 17.48 → 16.30 | 26.61 → 25.58 |
| switchback | 15.21 → 13.59 | 23.86 → 22.27 | 21.30 → 16.78 | 29.85 → 25.46 |
| down | 14.86 → 13.80 | 23.36 → 22.35 | 20.82 → 17.02 | 29.26 → 25.59 |
| top | 15.12 → 15.28 | 25.14 → 25.41 | 20.77 → 18.48 | 30.75 → 28.56 |
| tread | 13.15 → 14.07 | 24.81 → 25.91 | 17.95 → 16.83 | 29.68 → 28.65 |

(tread re-measured one run each: two of its three bench runs caught the GPU at a higher clock, shadows included.) The main pass's meshes section, which holds the prepass, is where it moves: switchback at 1080p 17.84 → 13.79. `gpu_ms.cull` is 0.14–0.15 ms. Render CPU walking, before readback: 2.86–3.39 → 1.38–1.94 ms, of which `cull` 2.00–2.30 → 0.13–0.16; standing 0.66–0.97 → 0.94–1.48 (the views are laid out every frame). Without the prepass (`set_depth_prepass(false)`), GPU culling alone gave −0.5 to +0.7 ms on the GPU frame. `stats` are identical on every view and mode.

In a window (`trail play --max-ticks 600 --frame-times`, standing at the start in the breeze, 581 frames): 60 fps before and after at both sizes. Render CPU before submit 2.24 → 0.44 ms (`cull` 2.05 → 0.15: the standing capsule's camera moves a fraction of a millimetre every tick, so the CPU culled every view every frame). GPU 14.31 → 14.40 ms at 1280×720 and 15.29 → 15.94 at 1920×1080, of which shadows 4.8–5.3 (*trail P31*'s standing cost in the wind, measured in a window for the first time). The start is the view where the prepass gains least.

## Alternatives considered

- **GPU culling without the prepass.** Measured: the GPU frame is unchanged within ±0.7 ms (the culling's own 0.15 ms, and the main pass's indirect draws a little slower than direct ones), the CPU's culling 2.0–2.3 → 0.13–0.15 ms walking. It's the CPU half of the item, not the GPU's.
- **Hierarchical-Z occlusion culling.** The terrain hides 0–10% of the in-frustum firs from four of the five views; the wood hides itself, needle by needle, which a per-object test can't use and the prepass does. Revisit for interiors, towns or a ridge line.
- **A full depth prepass of every mesh**, opaque included. The opaque meshes and the terrain are already tested before shading; drawing them twice costs their vertices again for nothing.
- **Cheaper cutout shading** (a separate pass with a simpler BRDF for far foliage). A look change; the prepass gets most of the same saving with the same pixels.
- **A compact GPU vertex and vertex pulling** (ADR-0084's deferral). The geometry is 3.4–4.5 ms of a 12–15 ms frame at 64×36, a smaller share than the shading, and the prepass draws the cutouts' vertices twice, so this is the next GPU lever. Left for when it's measured on its own.
- **Culling on the GPU but keeping the CPU's per-view batches** (indirect counts only). It keeps the CPU walk the item asks to remove.

## Consequences

- Walking, the render CPU's culling is gone: `cull` ~2 ms → ~0.15, and the CPU no longer grows with the drawables a moving view sees. Standing, the render CPU is 0.3–0.5 ms higher than with ADR-0058's memos, since the views are laid out every frame.
- At 1920×1080 the GPU frame is 1.0–4.5 ms faster on every view; at 1280×720 it's −1.6 to +1.1 ms (faster at the switchback and looking down, slower at the start and on the tread, where few needles lie behind needles and the cutouts' vertices are drawn twice).
- Pixels: GPU culling alone draws the CPU's frame but for a few dozen pixels a frame (0.001–0.002%), isolated ones in the foliage, where a value computed on the GPU rounds the other way; the tests' scenes draw byte-identically both ways. The prepass changes ~0.3% of pixels, isolated samples along needle edges where the shading's derivatives differ, a mean of 0.02 levels of 255.
- Two culling paths stay, the CPU's for devices without `INDIRECT_FIRST_INSTANCE`, light-probe captures (still CPU-culled) and frames past a binding. The tests hold them to the same frames and stats.
- A shadow layer's keep is decided partly on the GPU, so `stats.shadow` and `gpu_ms.shadow_views` are read back after the frame, as the stats already were.

## Revisit when

- A view's indirect draws, even pre-culled, cost more than ~0.5 ms (many classes in view): multi-draw-indirect-count, or bindless materials so classes merge.
- The prepass costs more than it saves on a slice with few cutouts behind cutouts, or the geometry share grows (dense near meshes): the compact vertex and vertex pulling, or a prepass only for the nearest classes.
- Interiors, a town or a ridge make object occlusion worth it: Hi-Z from the prepass's depth.
- Light probes recapture often enough that their CPU culling shows.
