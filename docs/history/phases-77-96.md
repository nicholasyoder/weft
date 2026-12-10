# History: phases 77–96 — Engine health and trail M2

Part of the [build log](README.md).

---

## Phase 77 — The error contract, everywhere — **done** (2026-12-07)

**Goal**: the second "Engine health, before trail M2" item: the remaining ways bad input becomes a panic, a hang or a silent no-op ([review](../reviews/2026-12-05-engine-review.md) 1.5, 1.9, 1.14, 1.16, 1.17, 3.1–3.3; *trail P6*). See [ADR-0072](../decisions/0072-backstops-for-panics-gpu-faults-and-runaway-scripts.md).

- **Entity context.** `SystemError` carries an optional entity, so physics, animation and audio errors have `context.entity`. `SceneName` moved to `engine-core`, and `entity_label` names the entity in those, in script errors and in render errors, which had used raw ids too (the review took them for named). — **done**
- **Script budgets and isolation**: 10 million instructions a call, 256 MiB, per-script globals and library tables. — **done**
- **A crash found on the way**: a script returning a table nested 200,000 deep overflowed the stack and aborted the process, which no panic handler catches. Returned tables are bounded. — **done**
- **Panics** are `INTERNAL_PANIC` on the CLI, under `--watch` and over MCP, whose tools now run on blocking threads. — **done**
- **GPU faults** are `RENDER_GPU_ERROR` and `RENDER_DEVICE_LOST`; a window past the texture limit is `RENDER_INVALID_SIZE`. — **done**
- **Dropped sounds** are warned about, counted in `play`'s `dropped_sounds`, and a source that failed to start is tried again. — **done**
- **Test-only components** (`Position`, `Velocity`, `DespawnAfter`, `Fuse`, `movement`, `despawn-after`) moved to `engine_cli::testbed` and its `engine-testbed` binary, which also has a `panic` system for the tests. — **done**

**Definition of done**:
- New `crates/engine-cli/tests/error_contract.rs`: entity context from physics and animation, an endless script, a script's `print` under `--format json`, a panic's envelope, and `engine` refusing the test-only components.
- `engine-script` tests for each way round the budget (`pcall`, `xpcall`, coroutines, `load`), a top-level loop, memory, the per-call reset, one script vandalising another's globals, and oversized results. `engine-render` unit tests for an uncaptured GPU error and a destroyed device. Watch and MCP tests for a panic, and an audio test for a refusing device.
- The lost-device path is tested with `Device::destroy`; a real driver reset wasn't reproduced.
- Gate: `cargo nextest run --workspace`, doc-tests, clippy `-D warnings` and fmt are clean.

## Phase 78 — The determinism guarantee — **done** (2026-12-07)

**Goal**: the third "Engine health, before trail M2" item: find out whether Lua's `pairs` order changes between processes, write down what "byte for byte" covers, and give scripts and systems one tick number ([review](../reviews/2026-12-05-engine-review.md#2-determinism) 2.1–2.3). See [ADR-0073](../decisions/0073-what-byte-for-byte-covers-sorted-lua-pairs-and-one-tick-number.md).

- **`pairs` order, reproduced.** Lua 5.4.8's `luai_makeseed` mixes `time()` with heap, stack and function addresses into the string hash seed: a script folding the `pairs` order of 12 string keys into a number printed five different numbers in five runs of the same scene. — **done**
- **Sorted `pairs` and `next`** in the sandbox: numbers, then strings by bytes, then `false`, `true`; `__pairs` honoured; a table, function or coroutine key fails the walk. A native Rust sort was tried and was slower than the Lua one on small tables (mlua's per-value cost). A six-key walk costs ~2.4 µs (Lua's own ~0.3 µs), a 1,000-key walk ~0.4 ms. — **done**
- **One tick number.** Scripts were called with `N + 1` while systems got `N`; both now get `N`, and a script error's context has `tick`. Three tests read one tick later and `mix_demo.golden.wav` was regenerated (its one-shot moved from tick 5's first sample to tick 6's, checked). — **done**
- **The guarantee written down**: one binary on one platform; not across platforms, not `render`'s pixels, not `play`, not addresses a script prints. The sim's `HashMap`s (physics, audio, animation) were checked: each is sorted by entity id before anything order-sensitive or only looked up. — **done**

**Definition of done**:
- `crates/engine-cli/tests/determinism.rs`: a script drawing `engine.random` inside `pairs` matches byte for byte across four processes (it fails without the fix), its last of 5 ticks is tick 4, and a script error's context names tick 0.
- `engine-script` tests: the sorted order through `pairs`, `next`, the component table, nested walks and fields cleared mid-walk; `__pairs`; table keys refused for `pairs` and `next` but fine to look up; `next` with a missing key.
- Gate: `cargo nextest run --workspace`, doc-tests, clippy `-D warnings` and fmt are clean.

## Phase 79 — Things that sit on the ground — **done** (2026-12-07)

**Goal**: the third "Trail M2 blockers" item: find out why the M1 play-test saw trees floating, then fix it at the source (*trail P8*). See [ADR-0074](../decisions/0074-grounded-placements-settled-on-the-terrain-at-load.md).

- **The cause, measured.** `fir_tree_01`'s trees stand on scanned root plates ~1.5 m across that rise ~0.25 m toward the model's −Z (about 15°), with the origin at the low side. The generator placed them by their origins, sunk `0.5 · tan(slope)`, with a random turn. At the rim (per 10° around the trunk, the lowest point of the plate's outer third), the median fir floated 9.6 cm over the collider's surface, 676 of 1,399 over 10 cm and 48 over 20 cm, level ground included. A side view shows a slab of roots with its shadow under it. — **done**
- **What wasn't.** The terrain's levels (replaying the renderer's choice, review 4.4: within 1.8 cm of the collider under a fir seen from 4 m, 3 cm from 20 m, 5 cm from 40 m), the mesh levels (a fir's trunk has none before its impostor) and the impostors (a fir on a plane as a mesh at 50 m and an impostor at 100 m, same pixels per metre: the base within a pixel). — **done**
- **`Grounded`**, a placement component: feet in the placement's space, a sink, an optional tilt toward the ground's normal. Settled on the scene's terrains after loading and before the first tick, in every command and `play` (`engine_scene::settle_on_ground` from Rust), and consumed. Like `Transform` it belongs to a placement: a multi-part instance can set it, a prefab's is its placements' default, and the entities of one placement move together through the `GroundAnchor` expansion records. — **done**
- **The trail's wood is Grounded.** The generator reads the kit meshes' undersides from the glTFs as feet (the lowest point per 25 cm cell of a fir's plate, a stump's rim, a log's length, a boulder's base; a ring of four for saplings and ferns), wraps each variant with its collider in a prefab (`fir_a`, `rock07`, `log`, `stump`), and writes heights of 0. A fir on a slope of 6° or more is turned so its plate falls downhill, ±40°. The heightmap, masks and placements are unchanged. No fir's rim floats more than 2.4 cm now, and the low side is buried as deep as before (median 23 cm, 21 before). The dump is 35.6 MB (the entities' names are a segment longer); settling takes ~40 ms in release. — **done**

**Definition of done**:
- New `crates/engine-cli/tests/grounded.rs`, through `engine inspect` on a 45° ramp: the origin, `sink`, feet across the slope, a raised foot, a turned and scaled placement, `align`; a multi-part instance settling as one, tilted about its anchor, and a prefab's `Grounded` overridden per placement; a moved and turned terrain; every error code with its context; settling from Rust, twice. Unit tests for the component's validation and for moving a part with its anchor.
- New `games/trail/tests/ground.rs`: every woodland placement in the settled scene has its highest foot at its sink (±1 cm) on the heightmap, every fir with at least 12 feet. `walk.rs` settles the scene and finds trunks in it; the whole-trail walk still passes.
- Screenshots: [`floating-fir`](../../games/trail/screenshots/2026-12-07-floating-fir.jpg) and [`floating-fir-slope`](../../games/trail/screenshots/2026-12-07-floating-fir-slope.jpg) before, [`grounded-fir`](../../games/trail/screenshots/2026-12-07-grounded-fir.jpg) and [`grounded-fir-slope`](../../games/trail/screenshots/2026-12-07-grounded-fir-slope.jpg) after, the same cameras.
- Gate: `cargo nextest run` on `engine-types`, `engine-scene`, `engine-cli` and `trail`, doc-tests for them, clippy `-D warnings` and fmt are clean.

## Phase 80 — A frame-time readout — **done** (2026-12-07)

**Goal**: the first "Trail M2 blockers" item: GPU and CPU milliseconds per pass in `render`'s `stats` and a readout in `play`, so frame-rate work is measured with the engine rather than a temporary bench (*trail P16*). See [ADR-0075](../decisions/0075-frame-time-from-timestamp-queries-and-repeated-frames.md).

- **CPU per step**: extract, probes, prepare, cull, upload, the recording of each pass, submit, and offscreen the readback (a window's acquire), from `Instant` laps on the rendering thread. — **done**
- **GPU per pass** from timestamp queries: each shadow view, the main pass split into meshes, terrain, impostors, sky and particles by timestamps inside it, bloom, the tone map and the UI. `null` without the adapter feature, or with `--no-gpu-times`. A window reads its timestamps a frame or two late, without waiting. — **done**
- **Repeated frames**: `render --frames N` medians over the frames after the first, with the first frame's and the fastest frame's totals; `--moving` forgets the views' memos and the shadow layers before each, as a moving camera does. Same image, same counts. `weft_render` takes `frames`, `moving` and `gpu_times`. — **done**
- **`play`**: `frame_times` in the exit report (fps, frame time median/p95/max, sim, CPU and GPU medians), and with `--frame-times` a line a second on stderr. No overlay yet (ADR-0075). — **done**
- **GPU hangs found on the way.** Measuring the trail, about 1 in 15 thirty-frame `--moving` renders lost the device to an amdgpu ring timeout. A first bisect blamed the timestamps (0 of 30 without, 3 of 54 with), but a re-run hung with them off too, every time while other GPU work ran on the machine, and 60 runs on a quiet machine hung none, with or without. radv flags GFX12 as not yet conformant; the hangs came back as `RENDER_DEVICE_LOST`. Not chased further here: worth watching in long `play` sessions. — **done**

**The trail, measured** (current main with the Grounded wood; release, radv on an RX 9060 XT, 1280×720, `trail render --frames 30 [--moving]`, the median of 3 runs of each, run to run within ~1 ms). The five views are the screenshots' (the start; 215 m in along the second switchback; 300 m in looking back down; near the top looking back; at the tread's edge 120 m in looking down), placed on `assets-src/trail.json`. Standing is a still camera, whose shadow maps aren't redrawn; walking (`--moving`) redraws every view. Milliseconds:

| View | | GPU frame | shadow (cascades 1 / 2 / 3 / 4) | main | meshes | terrain | impostors | sky | tonemap | CPU extract | prepare | cull | encode | submit | render CPU w/o readback |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| start | standing | 10.0 | – | 10.0 | 7.6 | 1.6 | 0.66 | 0.10 | 0.02 | 4.5 | 1.3 | 0.3 | 0.30 | 0.38 | 6.8 |
| start | walking | 22.6 | 12.6 (1.9 / 2.8 / 3.9 / 4.0) | 9.9 | 7.6 | 1.5 | 0.64 | 0.10 | 0.02 | 4.7 | 1.4 | 2.0 | 0.35 | 0.65 | 8.7 |
| switchback | standing | 11.7 | – | 11.6 | 10.0 | 1.1 | 0.38 | 0.12 | 0.02 | 4.5 | 1.4 | 0.3 | 0.27 | 0.34 | 6.7 |
| switchback | walking | 26.7 | 15.5 (1.6 / 2.9 / 4.9 / 6.1) | 11.2 | 9.7 | 1.0 | 0.36 | 0.12 | 0.02 | 4.7 | 1.4 | 2.0 | 0.30 | 0.63 | 9.3 |
| down | standing | 11.4 | – | 11.4 | 9.7 | 1.1 | 0.44 | 0.12 | 0.02 | 4.5 | 1.3 | 0.3 | 0.23 | 0.32 | 6.6 |
| down | walking | 26.6 | 16.0 (1.4 / 3.1 / 5.1 / 6.3) | 10.5 | 9.0 | 1.0 | 0.40 | 0.12 | 0.02 | 4.7 | 1.3 | 2.0 | 0.33 | 0.55 | 9.2 |
| top | standing | 10.5 | – | 10.5 | 9.0 | 0.9 | 0.37 | 0.14 | 0.02 | 4.6 | 1.4 | 0.3 | 0.29 | 0.40 | 7.0 |
| top | walking | 24.9 | 14.8 (1.6 / 3.2 / 4.9 / 5.1) | 10.0 | 8.7 | 0.8 | 0.35 | 0.14 | 0.02 | 4.7 | 1.3 | 2.0 | 0.36 | 0.61 | 9.0 |
| tread | standing | 2.5 | – | 2.4 | 1.1 | 1.1 | 0.10 | 0.07 | 0.02 | 4.4 | 1.3 | 0.3 | 0.23 | 0.27 | 6.6 |
| tread | walking | 21.0 | 18.7 (2.1 / 3.6 / 6.0 / 6.9) | 2.2 | 1.0 | 1.0 | 0.10 | 0.07 | 0.02 | 4.6 | 1.4 | 1.9 | 0.31 | 0.53 | 8.8 |

No bloom on the trail, no particles or text; upload ~0.01 ms and probes 0. The start view draws 12,035 drawables (130 terrain chunks): main 5,884 instances in 243 draws, shadows 4,851 instances in 279 draws over the 4 cascades. The first frame takes ~5.9 s of CPU (uploads, the environment's prefilter, pipelines) and ~18 ms of GPU.

- **Walking is GPU-bound, and the shadows are most of it**: 12.6–18.7 ms of a 21–27 ms GPU frame, the two far cascades 9–13 ms of that (4–7 ms each). Standing, the shadow maps are kept and the GPU frame is 10–12 ms. Cheaper far cascades (foliage casting from coarser levels or not at all past some distance, lower resolution, updating them less often) are the largest single saving.
- **The main pass is the wood**: meshes 7.6–10 ms, the terrain 0.8–1.6 ms, impostors under 0.7 ms, the sky 0.1 ms, the tone map 0.02 ms. Looking at the ground (the tread) the whole main pass is 2.4 ms.
- **CPU, every frame**: ~4.5 ms syncing ~12,000 drawables (`extract`) and ~1.4 ms in `prepare` even when nothing changed, then 2 ms culling when the camera moves: ~9 ms walking, before the sim. Only syncing what changed and skipping `prepare`'s unchanged work would halve it.
- `readback` (10–34 ms here) is the offscreen path's own wait and copy, not a window's cost.

**Definition of done**:
- New `crates/engine-cli/tests/frame_time.rs`: `stats.timing`'s keys and nulls, GPU times off with `--no-gpu-times`, `--frames`/`--moving` giving the same image and counts as one frame with the shadow views not redrawn standing and redrawn moving, bloom and UI timed when drawn, `INVALID_FRAMES`, the human line, and (ignored, needs a window) `play --frame-times`'s line and `frame_times`.
- `engine-render` unit tests: medians and the first frame apart, nulls without timestamp queries, pass and section times from timestamps, a timed frame's pixels equal to an untimed one's, and `forget_views` redrawing every shadow view without changing what's drawn. `engine-cli` unit tests for `play`'s log; `weft_render` with `frames`, `moving` and `INVALID_FRAMES` in the MCP test.
- Checked on lavapipe as well as radv (both have timestamps inside passes); `play` under Xvfb.
- Gate: `cargo nextest run` on `engine-render`, `engine-cli`, `engine-mcp` and `sandbox`, doc-tests for them, clippy `-D warnings` and fmt are clean.

## Phase 81 — Faster frames on the trail: the sun's cascades — **done; 60 Hz not yet steady** (2026-12-07)

**Goal**: the "Trail M2 blockers" item "Faster frames on the trail": measure with the readout and cut the biggest costs, toward a steady 60 Hz walking the trail at 1280×720 on the dev machine (*trail P22*). See [ADR-0076](../decisions/0076-sun-cascades-cast-what-they-resolve-and-what-can-be-seen.md).

- **Re-measured after P26's haze**: the same as phase 80 within noise. Walking, the GPU frame was 22.8–27.3 ms, of which shadows 13.9–18.7. Counting each view's triangles found the cause: every cascade's sphere holds the camera, so the firs beside the player were drawn whole into all four cascades. That was 6–22 million triangles a cascade, and 14 million in the main pass. — **done**
- **Each cascade casts no finer than its texels resolve**: the camera's level, or the one the caster's size in the cascade's texels would pick at the importer's 1,080-pixel reference, whichever is coarser. It depends only on the cascade's size, so it adds no switch while walking. The last cascade went from 4.4–6.9 ms to 0.3–0.7 ms. — **done**
- **Each cascade draws only casters whose shadow can be seen**: their sphere, swept down the light, must reach the camera's view between the depths that read the cascade, with 10 texels of margin. This changes no pixel (bit for bit on the five views) and cuts cascades 2–3's triangles by 20–40% on four of the five views. — **done**
- **Tried and dropped**: vertex-cache ordering of every mesh's indices at upload (meshoptimizer) made no measurable difference. — **done**
- **Not done, measured**: `extract`'s ~4.5 ms is the sync comparing ~11,900 entities' components (~400 ns each, mostly reads of the asset hashes' heap strings). `prepare` is 1.5 ms. In a window CPU and GPU overlap and the CPU's ~8.5 ms (plus 0.8 ms of sim) fits in the frame, so neither moves the frame rate while the GPU is the limit. Review 4.1/4.2 stay open. — **deferred**

**The trail, measured** (release, radv on an RX 9060 XT, 1280×720, `trail render --frames 30 --moving`, the median of 3 runs, the five screenshot views; milliseconds, before → after). Offscreen, the GPU idles while each frame is read back and its clocks drop, so these are higher than in a window:

| View | GPU frame | shadow (cascades 1 / 2 / 3 / 4) | main (meshes) | render CPU w/o readback |
|---|---|---|---|---|
| start | 22.8 → 17.5 | 13.9 (2.2 / 3.0 / 4.2 / 4.4) → 7.6 (2.2 / 2.8 / 2.2 / 0.3) | 8.9 (6.6) → 9.9 (7.3) | 9.4 → 9.0 |
| switchback | 26.4 → 19.9 | 15.3 (1.6 / 2.9 / 4.8 / 6.0) → 7.2 (1.6 / 2.5 / 2.7 / 0.3) | 11.0 (9.5) → 12.6 (10.9) | 9.0 → 9.6 |
| down | 27.3 → 19.0 | 16.3 (1.5 / 3.2 / 5.2 / 6.5) → 6.6 (1.4 / 2.5 / 2.4 / 0.3) | 10.9 (9.3) → 12.3 (10.5) | 9.0 → 8.8 |
| top | 24.5 → 18.2 | 14.6 (1.6 / 3.2 / 4.8 / 5.1) → 6.7 (1.7 / 2.5 / 2.2 / 0.4) | 9.9 (8.5) → 11.4 (9.9) | 9.4 → 9.0 |
| tread | 21.0 → 13.7 | 18.7 (2.2 / 3.7 / 6.0 / 6.9) → 11.1 (2.2 / 3.5 / 4.7 / 0.7) | 2.2 (1.0) → 2.5 (1.1) | 9.0 → 8.9 |

The main pass draws the same triangles before and after. Its ~1.5 ms rise is the clock: the lighter frame leaves the GPU idle longer. Standing still, the frames are unchanged (9.3–11.8 ms, tread 2.5).

**In a window** (`trail play --frame-times`, a scripted camera walking the whole trail at 4 m/s for 140 s, with every shadow view redrawn as it moves; per-second lines):

| | seconds under 59.5 fps | under 50 fps | slowest second | GPU median / worst second | shadow worst | main worst |
|---|---|---|---|---|---|---|
| before | 129 of 136 | 108 | 30.0 fps | 23.2 / 32.0 ms | 23.3 | 9.5 |
| cascade cap | 25 of 137 | 0 | 58.4 fps | 15.2 / 19.6 ms | 10.7 | 9.6 |
| + receiver cull | 13 of 137 | 0 | 58.6 fps | 13.8 / 18.5 ms | 9.6 | 10.7 |
| (the cap at 2× texels, not taken) | 0 of 137 | 0 | 59.8 fps | 11.7 / 17.2 ms | 6.4 | 11.3 |

The median frame is 16.7 ms throughout the walk. The seconds that drop a frame or two are on the steep wooded middle (~130–170 m and ~250–330 m in), where the GPU frame is 16–18.5 ms. Taking the cap to twice the texel size makes the walk steady at 60 Hz, but the twigs' shadows near the player get blobbier, a look for the user to judge in play (ADR-0076). Every frame's CPU is ~8.5 ms plus 0.8 ms of sim, so the GPU is the limit.

- **No GPU hangs** in ~60 renders and six 2–3-minute `play` sessions, run one at a time on a quiet machine.

**Definition of done**:
- `engine-render` unit tests: each cascade's cap matches its texel and is the same wherever the camera stands, nearer cascades allowing finer levels; a caster behind the camera is culled from every cascade with the sun ahead and kept with the sun behind, a tree far to the side culled; a rendered cube whose shadow falls behind the camera leaves the frame bit for bit unchanged and isn't drawn, and the same cube with the sun behind is drawn.
- `lod` tests updated: a cascade never casts finer than the camera's level, nor crossfades; the main view's levels are compared without the sun's shadows.
- Screenshots: [`shadow-lod-before`](../../games/trail/screenshots/2026-12-07-shadow-lod-before.jpg) → [`shadow-lod`](../../games/trail/screenshots/2026-12-07-shadow-lod.jpg), and `-switchback`, `-down`, `-top`, `-tread` of each, the same cameras and build. The campsite's and the alley's goldens are unchanged.
- Gate: `cargo nextest run` on `engine-render`, `engine-cli`, `engine-mcp`, `campsite`, `alley`, `trail` and `sandbox`, doc-tests for `engine-render`, clippy `-D warnings` and fmt are clean.

## Phase 82 — Only sync what changed — **done** (2026-12-07)

**Goal**: the "Trail M2 blockers" item "Only sync what changed": a still world costs nothing to sync into the renderer, and one changing drawable stops rebuilding every frame table (*trail P19, P22*; review §4 4.1). See [ADR-0077](../decisions/0077-change-stamps-in-the-ecs-and-a-sync-that-skips-what-nothing-wrote.md).

- **Change stamps in the ECS**: hecs 0.10.5 vendored at `vendor/hecs` and patched in, with a structure stamp per archetype and a stamp per column and per row, replaced by every way of handing a component out mutably or writing it (`vendor/hecs/WEFT.md`). Never in a dump; the sim doesn't read them. — **done**
- **The sync skips what nothing wrote**: when no drawn archetype's stamps moved it returns at once; otherwise only rows handed out since the last sync are compared (ADR-0058's bit-for-bit comparison). A first version with column stamps only left one moving fir costing the whole 12,000-entity archetype (4.7 ms), so rows got stamps too. — **done**
- **What's derived follows only what changed**: `prepare` visits only rebuilt drawables; the pipelines the drawables need are kept and grown, not found again every frame (that was ~1.2 ms of `prepare`); the frame's tables are patched in place when a rebuilt drawable keeps its material and classes (a mover), else rebuilt as before; the joint and terrain sweep runs only after a sync that could have dropped one. — **done**
- **Found on the way**: in `play`, the trail's standing first-person capsule settles by a fraction of a millimetre every tick, so the camera never holds still and every view re-culls every frame (`cull` ~2.1 ms standing in a window, against 0.2 offscreen). — **not addressed** (the controller)
- **Not done**: the views' memos still scan every drawable's stamp when anything changed, and the draw buffers are still copied and uploaded whole every frame (review 4.1's second half; ~0.2 ms of `cull` on the trail). The asset caches' eviction thrash (review 4.2) is untouched. — **deferred**

**Measured** (release, radv on an RX 9060 XT, 1280×720, the trail's start view, medians of 30 frames on a reused context; milliseconds, before → after):

| | extract | prepare | cull | ui (sweep) | render CPU before submit |
|---|---|---|---|---|---|
| `render --frames 30`, standing | 4.47 → 0.008 | 1.49 → 0.033 | 0.29 → 0.18 | 0.14 → 0 | 6.8 → 0.3 |
| `render --frames 30 --moving` | 4.62 → 0.011 | 1.51 → 0.044 | 2.0 → 2.2 | 0.27 → 0 | 8.5 → 2.4 |
| one fir moving every frame (temporary bench) | 4.90 → 0.10 | 2.60 → 0.04 | 0.46 → 0.38 | | 8.7 → 1.2 (w/o readback) |
| `trail play`, standing, 900 ticks | 4.67 → 0.012 | 1.86 → 0.02 | 2.1 → 2.1 | 0.20 → 0 | 9.0 → 2.4 |

The GPU frame and the image don't change. The alley in `play`: extract 0.40 → 0.06, prepare 0.15 → 0.03; the campsite (few drawables) is unchanged at ~0.02.

**Definition of done**:
- New `crates/engine-core/tests/change_stamps.rs`: reading marks nothing; each single-entity write (`get`, `query_one_mut`, an entity reference, a replacing insert, a query reaching one row, `get_unchecked`) marks its row and column only; a query or a mutable column marks every row; a row's stamp moves with it on a swap-remove; spawning, moving, despawning and clearing replace the structure stamp; two worlds never share a stamp.
- `engine-render`'s `kept_drawables` test also writes through `query_mut`, an entity reference, a whole-component insert and a mutable column, and hands every `Transform` out without writing any; a reused context draws each frame as a fresh one does, with the same stats.
- Renders of the campsite (ticks 60, 300), the alley (60, 720) and the trail (the start, three more cameras, and `--frames 10 --moving`) byte-identical to the previous binary's, with identical `stats`; `inspect` dumps of all three at tick 300 byte-identical.
- Gate: `cargo nextest run` on `engine-core`, `engine-render`, `engine-cli`, `engine-mcp`, `campsite`, `alley`, `trail` and `sandbox`, doc-tests, clippy `-D warnings` and fmt are clean; hecs's own tests pass on the vendored copy.

## Phase 83 — Instanced scatter — **done** (2026-12-07)

**Goal**: the "Trail M2 blockers" item "Instanced scatter": placements of a mesh with no entity each, for foliage by the ten thousand, declared in a scene, Grounded on the terrain, culled and drawn as instances with levels of detail, costing CPU per batch rather than per placement; and the trail's 3,408 ferns moved onto it (*trail P9, P19*). See [ADR-0078](../decisions/0078-instanced-scatter-placements-without-entities-culled-by-cell.md).

- **First, ground cover as entities again, on current main** (the parked branch `trail-p19-groundcover`, d1aa1f7, its scenes loaded by the current binary; the branch is untouched). Its 1,332 verge patches add ~0.1 ms of `cull` walking (2.19–2.27 → 2.28–2.38 ms), ~0.02 standing and 0.2–0.25 ms of GPU: since phase 82 they're no longer expensive. A covered floor, 10,902 patches (the branch's generator with the far floor kept: 3,218 grass, 7,548 moss, 136 branch piles), is 22,937 drawables and adds 1.1–1.2 ms of `cull` walking and 0.35 standing. — **measured**
- **`Scatter { placements, cell }`** (`engine-types`): rows of `[x, y, z, yaw?, scale?]`; placement `p` draws the entity's `MeshRef` and `Material` at `p · Transform`. A placement in prefabs, like `Transform` and `Grounded`, so it reaches every part of a module. `Grounded` settles each placement (`context.placement` when one is off the terrain). Dumped as `{placements, cell, bounds, digest}`. `ComponentRegistry::exclude` and `SCENE_COMPONENT_CONFLICT` refuse what would act once at the entity (bodies, lights, sounds, cameras, ...). — **done**
- **Cells**: the placements grouped into square cells on the world grid (64 m by default); each cell and level is one kept drawable whose matrices are appended to the model table, so a visible-list entry names a placement and the shaders are unchanged. A view culls a cell, then each placement in a cell it sees by its own bounds; a cell's screen-size bounds decide its level for every placement unless it straddles a switch. It draws exactly what entities at the placements would (pixels, levels, crossfades, shadows, impostors). — **done**
- **Found on the way**: the memos kept visible entries across a rebuild that moved the appended matrices (a reused context panicked when a scatter's cells changed), so the tables now carry a layout generation that a memo checks. And the draw buffers copied and uploaded the whole model table every frame: it's now kept and uploaded only when it changes, the trail's standing `cull` 0.18 → 0.06 ms with or without a scatter (half of review 4.1's second item). — **done**
- **The trail's ferns** are four scatters, one per variant, from the generator (`assets-src/hillside.py`), the rest of the scene regenerating byte for byte; `tests/ground.rs` checks every fern placement's feet on the ground. — **done**
- **Not done**: the ground cover itself (the next step, on the parked branch's design); colliders on scatter placements; patching a changed cell in place. — **deferred**

**Measured** (release, radv on an RX 9060 XT, 1280×720, `render --frames 30`, five cameras: start, switchback, down, top, tread; milliseconds):

| | drawables | `cull` walking | `cull` standing | GPU walking |
|---|---|---|---|---|
| trail, previous binary | 12,035 | 2.19–2.27 | 0.18–0.20 | 12.6–15.1 |
| trail, this binary, ferns as entities | 12,035 | 2.08–2.16 | 0.06 | 12.6–15.1 |
| trail, ferns as scatters | 8,771 | 1.59–1.81 | 0.04–0.06 | 12.6–15.1 |
| + the 10,902-patch floor as entities | 22,937 | 2.87–2.93 | 0.09 | 13.1–15.4 |
| + the same floor as four scatters (64 m) | 12,428 | 2.23–2.30 | 0.06 | 12.9–15.3 |

With the ferns as scatters, main and shadow draws and instances are identical to the entities' at every camera, and each image differs in 0.02–0.18% of its pixels (the turns are now written as yaw to 5 decimals). `trail play`, standing at the start for 900 ticks in a window (vsync'd, 59.9 fps both): `cull` 2.05 → 1.65 ms, GPU 13.45 ms both. Cell size on the dense floor (walking `cull`, before the placements were tested one by one): 8 m 3.2–4.3, 16 m 2.7–3.1, 32 m 2.4–2.5, 64 m 2.25, 128 m 2.2–2.3, 512 m 2.3. Screenshots: `games/trail/screenshots/2026-12-07-scatter-before*.jpg` and `2026-12-07-scatter*.jpg`.

**Definition of done**:
- `engine-types`: rows, defaults and refusals; the summary's digest follows every bit. `engine-scene`: `first_conflict`.
- New `crates/engine-render/tests/scatter.rs`: a scatter draws exactly what an entity at each placement draws, at 1 m, 12 m and 1,000 m cells (pixels, levels, crossfades, instances, shadow instances, `scatter_cells`); the entity's `Transform` poses the mesh in every placement; a reused context draws as a fresh one does as the camera walks and the placements change; bad scatters are `RENDER_INVALID_SCATTER`. `impostor.rs`: a scattered impostor draws as entities do. Unit tests: a cell's judgment against per-placement selection over 400 random cells and eyes; per-placement culling; cell order.
- New `crates/engine-cli/tests/scatter.rs`: the dump's summary and digest, `engine test`, a prefab's parts, `Grounded` per placement and `SCENE_GROUND_OFF_TERRAIN`'s `placement`, `render`'s `scatter_cells`, `SCENE_COMPONENT_ERROR`, `SCENE_MISSING_COMPONENT`, `SCENE_COMPONENT_CONFLICT`.
- Renders of the campsite and the alley (ticks 60 and 720) byte-identical to the previous binary's, with identical `stats`; the trail's five cameras with its ferns as entities byte-identical too.
- Gate: `cargo nextest run --workspace`, doc-tests, clippy `-D warnings` and fmt are clean.


## Phase 84 — Trail: ground cover between the ferns — **done; to judge in play** (2026-12-07)

**Goal**: game-side trail M2, "ground cover between the ferns" (*trail P19*): the covered forest floor M2 calls for, on the instanced scatter of phase 83, within about a millisecond of frame time.

- **The parked branch's generator, ported** (`trail-p19-groundcover`, d1aa1f7): `grass_medium_01`'s tufts and `moss_01`'s cushions composed into patches of their own by `assets-src/hillside.py`, imported with levels of detail, no sun shadow and an empty last level; `dry_branches_medium_01`'s kit as branch piles; everything Grounded by its pieces' bases and laid on the slope. The fetch entries and credits come with it. — **done**
- **As scatters**: `groundcover` is one `Scatter` per variant, 13 in all (6 grass, 4 moss, 3 branch piles), each placement a row Grounded on the variant's feet, the same shape as the ferns. A branch pile is a multi-part module, so its scatter reaches the entity it spawns. — **done**
- **Denser than the branch**: grass patches 1.4 m in radius instead of 2 (the same triangle budget, so twice as thick), 2.6 m apart instead of 3.6, drifts over more of the hill, over the whole floor rather than within 12 m of the trail, drawn to 45 m (grass) and 30 m (moss) instead of 32 and 22. 7,748 grass patches, 5,880 moss, 144 branch piles. — **done**
- `tests/ground.rs` checks every ground-cover placement's feet on the terrain, through its scatter. — **done**
- **Not done**: the floor past 30–45 m is still the terrain's texture (softened by the haze), and the moss reads as pale strips at a grazing angle in the middle distance; both to judge in play. — **open**

**Measured** (release, radv on an RX 9060 XT, 1280×720, `render --frames 30`, the five cameras of phase 83; milliseconds):

| | drawables | scatter cells | GPU walking | `cull` walking | GPU standing | `cull` standing |
|---|---|---|---|---|---|---|
| before | 8,771 | 144 | 12.59–15.12 | 1.65–1.78 | 6.36–9.19 | 0.04–0.05 |
| with the ground cover | 9,165 | 538 | 12.94–15.47 | 1.79–2.06 | 6.64–9.44 | 0.05–0.06 |

Per camera the GPU frame rises 0.24–0.35 ms walking and 0.25–0.33 standing (all in the main pass's meshes), and walking `cull` 0.12–0.36 (most at the start and the top, which look over the most floor). In a window (`trail play --frame-times`, a scripted camera walking the whole trail at 4 m/s for 140 s, vsync'd), no second fell under 59.5 fps before or after; the GPU median went 16.8 → 17.2 ms (meshes 7.98 → 8.44) and `cull` 1.66 → 1.80.

**Definition of done**:
- `scenes/hillside.toml` regenerates byte for byte; the rest of the wood is unchanged.
- Screenshots: [`ground-cover-before`](../../games/trail/screenshots/2026-12-07-ground-cover-before.jpg) → [`ground-cover`](../../games/trail/screenshots/2026-12-07-ground-cover.jpg), and `-switchback`, `-down`, `-top`, `-tread` of each, the same cameras and build.
- The trail's tests (with the release-only whole-trail walk and `play`), clippy and fmt are clean.


## Phase 85 — Uploads in bounded submissions — **done** (2026-12-08)

**Goal**: engine health after trail M2, "GPU jobs that outrun the driver's timeout". On 2026-12-07, trail renders hit 25 amdgpu ring timeouts, each freezing the desktop for ~2 s; find the job and fix it.

- **Found**: alone, a trail render's first frame waited 1,772 ms in `readback`, its passes 13 ms. Submitting the frame's pending writes ahead of it took 1,744 ms: the whole scene's upload, 692 MB, was one GPU job. Its staging (wgpu's `CpuToGpu`) goes to the 256 MB host-visible VRAM window first (no resizable BAR); visible VRAM went 45 → 237 MB and GTT grew 1.3 GB as it spilled, and past the 19th texture every copy was ~30× slower. Under contention the job passed amdgpu's 2 s timeout. Probe captures (33–55 ms a submission on the alley), shadow layers and the impostor bake (CPU) were not it. — **done**
- **`GpuQueue`** (`gpu/queue.rs`): every write goes through it. Past 16 MB staged, the staged bytes are submitted on their own once the chunk before is done; larger texture writes are split by layer and row band, buffer writes by chunk; `create_buffer_init` writes through it instead of mapping at creation. The frame's own submission is unchanged. — **done**
- **Undrawn frames**: an offscreen frame with any pixel's alpha below 255 is `RENDER_DEVICE_LOST`. It explains, and now reports, the known issue of all-zero frames with `status: "ok"`; that issue and the 1-in-15 `--moving` device loss are removed from the known issues. — **done**

**Measured** (release, radv on an RX 9060 XT, 1280×720, one `render` each; milliseconds):

| | before | after |
|---|---|---|
| trail: first frame `readback` | 1,772 | 25 |
| trail: first frame total | 7,905 | 5,792 |
| trail: peak visible VRAM (MB) | 237 | 109 |
| alley: `probes` / total | 3,495 / 4,082 | 3,049 / 3,549 |
| campsite: total | 1,133 | 1,053 |

Three trail renders at once: all `ok` and byte-identical, `readback` 25–48 ms. Five rounds of three parallel `--frames 30 --moving` runs: 15 of 15 `ok`. No `ring gfx` timeout in the kernel log over the whole session. The old binary in parallel wasn't rerun, to spare the desktop.

**Definition of done**:
- New unit tests in `gpu/queue.rs`: writes within a chunk stay whole, larger ones split into row bands covering each row once with their offsets, array layers one by one, a row wider than a chunk one row at a time, buffer pieces.
- New GPU tests in `gpu/mod.rs`: a 20 MB texture written through the queue lands byte for byte in bounded submissions; a buffer made through it holds its contents padded to a word; the undrawn-frame check.
- Renders of the campsite, the alley and the trail byte-identical to the previous binary's.
- Gate: `cargo nextest run --workspace`, doc-tests, clippy `-D warnings` and fmt are clean.

## Phase 86 — Live component edits — **done** (2026-12-08)

**Goal**: engine health after trail M2, "Live component edits": a component changed after its entity's first tick takes effect or fails loudly, never silently ([review](../reviews/2026-12-05-engine-review.md) 1.1–1.3, 1.15). See [ADR-0080](../decisions/0080-live-component-edits-rebuilt-in-place.md).

- **Physics rebuilds in place.** `PhysicsState` keeps what each body was built from and compares it every sync. A changed `RigidBody` (type, damping), `Collider` (shape, offset, friction, restitution, sensor, groups) or terrain (heightmap, size, height range) is checked like a new body and applied with rapier's setters, keeping handles, contacts and velocity; touching bodies are woken. Nothing needed refusing, so there's no `PHYSICS_COMPONENT_CHANGED`. — **done**
- **Bodies registered at tick start.** `physics_sync` runs before every system as a tick-start hook (`Scheduler::add_tick_start`, `SystemRegistry::tick_start`), and again in `physics_step`. A body not yet stepped starts at a written `Transform`. Every `PhysicsState` call naming an entity returns `Result`: `PHYSICS_UNKNOWN_BODY` (new), `PHYSICS_BODY_NOT_DYNAMIC` (new, `apply_force`), `PHYSICS_BODY_NOT_KINEMATIC` (kinematic targets), `PHYSICS_POSE_CONFLICT` (a second target in a tick). — **done**
- **Audio follows its component.** `playing = false` or removing the `AudioSource` stops the voice (and its `AudioHeard`); setting it back restarts it. A new `clip`, or an `AudioSpatial` added or removed, starts the new sound; `volume` (and `[audio]` `master`/`music`) and `looping` change the playing voice, the volume ramped over the tick in `mix`. — **done**
- **Script write-back merges.** A returned component is merged over the current dump one field deep, like a prefab override; `Scatter` is `written_whole`. The resulting set is checked against `require`/`exclude`: `SCRIPT_MISSING_COMPONENT`, `SCRIPT_COMPONENT_CONFLICT` (new). `engine.overlapping`/`engine.raycast` pass physics errors on. — **done**
- **Sync cost.** The first version sorted every body and looked each up, twice a tick: a trail tick (release, 2,130 bodies) went from 0.347 to 0.87 ms. One archetype-order query that diffs and finds new bodies, and a count that skips the id-ordered completeness walk unless something is incomplete, brought it to 0.369 ms. — **done**

**Changed outputs**: the first-person body moves in its first tick, so a standing player rests 0.1 mm lower (the campsite, the alley, the trail, the `first_person` fixture; in the alley what the camera hears moves with it). The other 58 fixture scenes inspect byte-identically, and the `mix_demo` golden WAV is unchanged. The alley's `the_props_stop_the_player_at_their_sides` slid round a round bin for 120 ticks and was already 0.4 mm inside its 4 cm tolerance; it now stops at 80 ticks, after arriving, with 4.5 cm.

**Definition of done**:
- Physics unit tests: a system before `physics` reaches a body in its first tick; a `Transform` written before the first step is the start; a collider made a sensor drops what rests on it; shape and offset, body type and damping, and a terrain's heightmap rebuilt in place; an invalid change fails the tick; all six entity calls on an unregistered entity give `PHYSICS_UNKNOWN_BODY`; a second move or rotation conflicts.
- Audio unit tests: stop and restart, a new clip, placement or removal replaces the voice, volume and looping change the playing one.
- `crates/engine-cli/tests/live_edits.rs`: a partial `Transform` keeps rotation and scale, a trapdoor made a sensor by `{Collider = {sensor = true}}` drops the crate, a hum switched off loses its `AudioHeard`, the scene is deterministic, `SCRIPT_MISSING_COMPONENT`, and every component in the fixture scenes (plus `Terrain` and `Grounded`) loads back from its own dump.
- Gate: `cargo nextest run --workspace` (1,039 tests), doc-tests, clippy `-D warnings` and fmt are clean.

## Phase 87 — One operations layer for CLI and MCP — **done** (2026-12-08)

**Goal**: engine health after trail M2, "one operations layer for CLI and MCP" (review 1.7, 1.8, 1.10, §5.3). The CLI and MCP shared each operation's core but each applied its own defaults, checks and output JSON, and had drifted: `weft_render` needed a `scene` where `campsite render` didn't. Make the operation own all of it.

- **`lib.rs` split** (a pure move, its own commit): `sim.rs` (`SimSource`, the script host, step and dispatch), `ops.rs` (the `Game` operations), `import/` (the import operation, and the fragment builders out of `commands/import.rs` into `import/fragment.rs`). `lib.rs` is the module list and re-exports. — **done**
- **Requests and responses** (`ops.rs`): `Game::run_op(RunRequest)`, `test_op`, `inspect_op`, `replay_op`, `render_op`, `mix_op`, `import_op`. A request's optional arguments are `None` when omitted; the operation applies the engine's and the game's defaults, checks the arguments, and its response's `into_json` is both surfaces' output. `ticks = 0` is a request rule (`INVALID_TICKS`); the building blocks below accept it, for tick-0 dumps. — **done**
- **The CLI only formats**: each command builds its request and hands the response to `commands::finish`. The requests derive `JsonSchema` and are the MCP tools' parameters, so each tool is one line. — **done**
- **MCP's `scene`** is optional on `weft_run`, `weft_render` and `weft_mix`, defaulting to the game's scene; with none, `INVALID_PARAMS`. — **done**
- **`--watch`**: `engine_scene::load_reaching` reports the prefab files a load reached even when it fails, the broken or missing one included, and the build adds the scripts before loading them. A failed reload watches what it reached; a scene broken at startup is reported and watched instead of ending the process; a file not written yet is watched by its directory and name. — **done**
- **`play`** builds through `SimSource::build_with_scripts` like every batch command; `live::play` takes the `&Game`. — **done**

**Definition of done**:
- New `crates/engine-cli/tests/parity.rs`: 27 tool calls, every operation with a success and its errors, through an in-process MCP server and through `engine-testbed` with the command line derived from the same arguments by name; identical JSON but for `render`'s `stats.timing` and `import`'s `out`. A second test: MCP's `scene` falls back to the game's default scene, and without one is `INVALID_PARAMS`.
- New tests: a scene broken at startup (a library not written yet) is watched and reruns when the library appears (`tests/watch.rs`); `load_reaching` reports a broken and a missing library (`engine-scene/tests/prefabs.rs`).
- `engine-mcp`'s schema-rejection test now leaves out `weft_render`'s `to`, since `weft_run`'s `scene` is no longer required. Every other existing test passes unchanged.
- ADR: [ADR-0081](../decisions/0081-one-operations-layer-for-cli-and-mcp.md).
- Gate: `cargo nextest run --workspace` (on lavapipe), doc-tests, clippy `-D warnings` and fmt are clean.

## Phase 88 — Wind sway for foliage — **done; to judge in play** (2026-12-08)

**Goal**: trail M3, "wind sway for foliage" (*trail P17*). The wood stood perfectly still. Bend what opts in by height, in a scene-level wind, in every pass that draws it, from the sim's time, at no cost and byte for byte the same frame for a scene without it.

- **The wind**: `[environment.wind]` (`EnvironmentSettings::wind`, `Wind` in `engine-types`): `strength` 0–1 (0, still, by default), `direction` `[x, z]`, `gust`, `gust_size`, `gust_speed`. In the world dump with all five keys; a system can write it. Unknown keys `SCENE_PARSE_ERROR`; values out of range `RENDER_INVALID_ENVIRONMENT` naming `wind.<field>`. — **done**
- **The opt-in**: a `Sway` component (`base`, `height`, `bend`, `flutter`, `frequency`) in the mesh's metres at strength 1. Needs `Transform` and `MeshRef`, excludes `Animator`; a skinned mesh built in Rust is `RENDER_INVALID_SWAY`. A placement component, like `Scatter`: on a multi-part instance or a part placing a kit's module it reaches every entity spawned, and a part override can't set it. — **done**
- **The bend** (`sway` in `draw_bindings.wgsl`): lean downwind by `bend · h²`, a cross-wind rock, two gust fronts moving downwind, a phase per entity origin (so a scatter's placement sways as an entity there would), flutter per vertex, and a drop that keeps a stem's length. Time is `tick × dt` (`RenderContext::set_sim_time`), modulo 4,096 s with every frequency rounded to make the wrap seamless; gust phases in `f64` on the CPU. — **done**
- **Every pass**: main, crossfades and cutouts (`vs_main`), depth-only and cutout shadows, impostor cards bent in their sphere's space with the fragment's world position moved alike, scatter placements. Light probes see the world still. — **done**
- **Off is byte-identical**: a `WIND` pipeline override; a pipeline is built with it only for a swaying mesh while the scene has wind, and the frame's variant key is `(msaa, haze, wind)`. Campsite and alley at ticks 60 and 720: identical PNGs and `stats` to the previous binary. — **done**
- **Culling**: a swaying mesh's bounds grow by `Sway::reach`, the most the strongest wind moves it. — **done**
- **Shadow layers**: a layer drawing a swaying caster is stamped with its wind, so it's redrawn when the time moves; a sun cascade's casters bend at the time held for 1, 2, 4 or 8 ticks, nearest first, staggered, so standing in the wind doesn't redraw every cascade every tick. — **done**
- **The trail** (game side): `hillside.py`'s `SWAY` gives the firs (on the part placing the kit's module), saplings, ferns and grass a `Sway`; `trail.toml` a breeze of 0.3 toward the south-east with gusts (a big fir's crown leans ~0.3 m). — **done; to judge in play**

**Measured** (release, radv on an RX 9060 XT, 1280×720, `render --frames 30`, five cameras: start, switchback, down, top, tread; GPU medians, milliseconds; previous binary, no wind → this binary, the trail's breeze):

| | standing | walking (`--moving`) | main pass | shadows walking | `cull` walking |
|---|---|---|---|---|---|
| start | 11.04 → 11.27 | 18.90 → 19.59 | 11.01 → 11.23 | 7.85 → 8.30 | 1.97 → 2.08 |
| switchback | 14.97 → 15.16 | 22.22 → 23.04 | 14.93 → 15.13 | 7.26 → 7.86 | 1.86 → 1.98 |
| down | 13.80 → 13.91 | 21.25 → 21.60 | 13.76 → 13.87 | 7.42 → 7.67 | 1.79 → 1.90 |
| top | 13.57 → 14.20 | 22.24 → 23.44 | 13.53 → 14.16 | 8.66 → 9.27 | 2.06 → 2.19 |
| tread | 10.08 → 10.68 | 18.73 → 20.76 | 10.04 → 10.64 | 8.65 → 10.13 | 1.88 → 2.04 |

`render --frames` repeats one tick, so its standing column keeps every shadow layer, as a paused sim would. Standing in a wind that moves, the nearest cascade is redrawn every tick and the others in steps: from the per-cascade times walking (start 2.41 / 2.99 / 2.54 / 0.36, tread 2.70 / 3.53 / 3.46 / 0.45), ~4.6–5.4 ms of shadows a tick on average and 5.4–6.2 on the worst, where a still wood costs none. `trail play` couldn't be measured here: the window, opened from a non-interactive session, never drew. Screenshots: `games/trail/screenshots/2026-12-08-wind-before.jpg` → `2026-12-08-wind.jpg` (tick 60) and `-later.jpg` (tick 150), `-moved.jpg` the difference between them ×4; the same for `-tread`.

**Definition of done**:
- New `crates/engine-render/tests/wind.rs`: no wind or no `Sway` draws the same pixels (and a `Sway` whose base is above the mesh moves nothing); the wind bends a swaying mesh by the time, a breeze less than a gale, the same time the same pixels; a mesh out of view moves its shadow; a reused context follows the wind and the time (shadow layers kept and redrawn) as fresh ones do; a scatter sways as entities at its placements do, levels and crossfades included; culling allows for the bend; impostors sway and a scattered impostor sways as entities do; `RENDER_INVALID_SWAY` and `RENDER_INVALID_ENVIRONMENT` with the field named.
- New `crates/engine-cli/tests/wind.rs` and fixture `tests/fixtures/scenes/wind.toml`: the posts bend by the tick, still air and no `Sway` draw alike, the dump carries the wind and each `Sway`, `engine test` is deterministic, a `Sway` reaches every part of its placement, and the load and render failures with stable codes.
- Unit tests: `Wind`'s defaults and checks, `Sway`'s parsing, checks and `reach`, the cascades' stepped times.
- The parity test reads the CLI's answer past a driver's warning on stderr (radv prints one).
- ADR: [ADR-0082](../decisions/0082-wind-sway-bent-in-the-vertex-shader-by-the-sims-time.md).
- Gate: `cargo nextest run --workspace`, doc-tests, clippy `-D warnings` and fmt are clean.

## Phase 89 — Wind sway reworked: a placement's bend and its pieces' own motion — **done; to judge in play** (2026-12-08)

**Goal**: the play-test of phase 88 (*trail P17, P30, P32*): "the entire trunk ... is rippling ... like it's a rope", "the ferns and grass ... the entire object is kind of jiggling back and forth; the tips should move the most", "it's all pretty much consistently oscillating between two positions". Rework the sway the established way (Crytek's vegetation animation in GPU Gems 3 ch. 16, Unreal's SimpleGrassWind and Pivot Painter): a bend of the whole placement, smooth in height with one phase, plus a detail motion per piece with a constant phase, weighted by its distance from what it hangs on. See [ADR-0083](../decisions/0083-wind-sway-a-placement-bend-and-per-piece-detail.md).

- **The diagnosis, checked**: the flutter's phase took `dot(local, ...)`, a wave running up the trunk at five times the frequency over every vertex (the rope); the bend was by height alone, so fronds and blades with low tips moved as a block; the lean was one sine between two fixed leans plus one sine of rock. The suspected fourth cause, parts of a placement in different mesh spaces, doesn't hold for the trail's firs (the kit module's four meshes share its origin; the trunk's collider part, 1.5 m up, has no `Sway`) but did for a prefab with offset parts. — **done**
- **The bend**: `bend · h²` in the placement's heights, one phase and amplitude per placement; the lean `0.55 + 0.45 · n(t)` and a rock, `n` three sines at the frequency and 2.13 and 0.41 times it; each placement takes 65–100% of the wind. Every frequency rounded to 1/4,096 Hz so the time period still wraps seamlessly. — **done**
- **The detail**: `detail · (r / detail_reach)²` per piece, `pivot = "stem"` (distance out from the axis, phase by the direction and height the piece grows from: needles follow their branch, the trunk stays) or `"base"` (height above the piece's root: grass blades). Pieces welded by position and joined by triangles (union–find) when a mesh is first drawn swaying, 8 bytes a vertex in a second vertex buffer cached by mesh and pivot, read by new `vs_main_sway` entry points; `vs_main` is back to its pre-wind form. Every level and scatter placement gets it; impostor cards bend only. — **done**
- **`Sway`'s fields**: `base`, `height`, `bend`, `frequency`, `detail`, `detail_reach`, `detail_frequency`, `pivot`, `frame`; `flutter` removed. `frame`, written by the prefab expansion for a part placed elsewhere in its placement, makes heights, origin and metres the placement's. `Sway::pad` bounds both motions. — **done**
- **The trail** (game side): `hillside.py`'s `SWAY` retuned and `hillside.toml` regenerated (assets unchanged): firs bend 1.05/0.8 m at full strength at 0.2–0.23 Hz with branches bobbing 0.25–0.3 m at 3 m out; saplings likewise smaller and faster; ferns barely bend, their fronds move 0.1–0.14 m at their tips; grass blades bend 0.2 m at 0.5 m up about their roots. The breeze stays 0.3. — **done; to judge in play**

**Checked visually** (release, `trail render` at ticks 60–240, one process a frame, never in parallel): an isolated fir trunk in a gale traced row by row moves in one phase, its top ~10 px (~0.3 m) and its base 0, no ripple (`2026-12-08-wind2-trunk-strip.jpg`); an isolated fern and grass patch's motion over 3 s is at the frond tips and blade tops, the centre, roots and ground still (`-fern-alone-moved`, `-grass-alone-moved`); in the trail, strips of a crown, the ferns and the grass by the start over 1.4 s (`-crown-strip`, `-fern-strip`, `-grass-strip`) and their differences ×4 (`-moved`), and the five views (`2026-12-08-wind2.jpg`, `-switchback`, `-down`, `-top`, `-tread`).

**Measured** (release, radv on an RX 9060 XT, 1280×720, `render --ticks 60 --frames 30`, five static cameras placed on `trail.json`; GPU frame milliseconds, phase 88's build → this one, same breeze):

| | standing | walking (`--moving`) | main pass standing | shadows walking |
|---|---|---|---|---|
| start | 9.98 → 11.27 | 17.54 → 19.40 | 9.95 → 11.23 | 7.03 → 7.86 |
| switchback | 11.72 → 12.44 | 19.22 → 20.67 | 11.69 → 12.41 | 7.03 → 7.84 |
| down | 12.53 → 13.16 | 20.53 → 21.75 | 12.50 → 13.13 | 7.46 → 8.28 |
| top | 10.71 → 11.23 | 18.45 → 19.48 | 10.68 → 11.20 | 7.17 → 7.82 |
| tread | 1.41 → 2.29 | 13.23 → 15.12 | 1.37 → 2.26 | 11.85 → 12.80 |

These cameras aren't phase 88's (not recorded), so compare across the arrow only. Loading the trail takes ~2.1 s longer (a render 6.5 → 8.7 s), finding the pieces of the firs' 5.4-million-vertex needle cards. No ring timeouts in the kernel log.

**Definition of done**:
- `engine-render`'s `tests/wind.rs`: a piece's tip moves and what it hangs on doesn't (branches off a stem with no bend; blades about their roots); a part placed up its placement with its `frame` bends as the whole post does, and far less like it without; the existing tests with the new fields. Unit tests: pieces welded across seams, reach and one phase per piece around a stem and above a base, deterministic data, the noise wrapping round the stem; `Sway`'s parsing, dump (`frame` left out when identity), checks, `pad` and frame maths.
- `engine-cli`'s `tests/wind.rs`: the dump's new fields, `frame` written for the shrub's leaves a metre up its placement and absent elsewhere.
- Campsite and alley at ticks 60 and 720: identical PNGs and `stats` to phase 88's binary.
- ADR: [ADR-0083](../decisions/0083-wind-sway-a-placement-bend-and-per-piece-detail.md), superseding ADR-0082's motion.
- Gate: `cargo nextest run --workspace`, doc-tests, clippy `-D warnings` and fmt are clean.


## Phase 90 — Meshes stored quantized and compressed — **done** (2026-12-09)

**Goal**: the first "Trail M4 blockers" item (*trail P14*): stores and packages that are mostly vertices get several times smaller, drawn and imported the same within a stated error. The trail's fresh store was 1,108 MB and its package 897 MB, 749 MB of which was the scene's 132 meshes and their tangents at 48 bytes a vertex (13.0 million vertices). See [ADR-0084](../decisions/0084-meshes-stored-quantized-and-compressed.md).

- **Chosen by measurement**: a bench over the trail's meshes tried `f32` through meshoptimizer's codecs (442 MB), quantization alone (436), quantized through the codecs (212), then zstd (137), and 8-, 10-, 12- and 16-bit octahedral normals, 12–16-bit UVs, vertex-cache ordering (smaller indices, larger total), deflate and zstd levels 3–19. — **done**
- **The stored form**: positions on a power-of-two grid of at least 2^16 steps across the mesh (at most 1/131,072 of its size off; round numbers exact), UVs on a 2^-15 grid (0.03 texels at 2K), normals and tangents as 12-bit octahedral pairs (at most 0.07°), one 24-byte vertex through meshopt's vertex codec, indices through its index codec, zstd 9 over the whole. Decoding gives the quantized values exactly and re-encoding them the same bytes. 748.8 → 119.8 MB, 9.2 bytes a vertex; encoding 3.9 s, decoding 0.74 s. — **done**
- **Old blobs still load**: a mesh or tangent blob without the `weftmsh1`/`wefttan1` magic is the `bincode` form before. The campsite, the alley and the test fixtures are unchanged, and the trail's old store and scenes render byte-identically through the new binary. — **done**
- **The importer** derives tangents, bounds and levels from the file's precision, as before, and quantizes each mesh only as it's stored, so the levels and their switch sizes are unchanged. Quantizing first was tried: a grass patch's pruned levels came out as other subsets of its blades and simplified levels' switch sizes moved by up to 3%. — **done**
- **Corrupt blobs** fail as `ASSET_ENCODE_ERROR` before any allocation from their counts. — **done**
- **The GPU vertex** stays 48 bytes of `f32`: a compact one is for GPU-driven culling's vertex pulling to decide, measured (ADR-0084). — **deferred**
- **The trail** (game side): the store re-fetched and `hillside.py` re-run with the new engine; the libraries' hashes change and nothing else in them. — **done**

**Measured** (release, radv on an RX 9060 XT, 1280×720):

| | before | after |
|---|---|---|
| trail store, fresh (`polyhaven.py`, `hillside.py`, `direct.py`) | 1,107.8 MB | 274.5 MB |
| `trail package` | 897.4 MB (`tar.gz` 556.6) | 269.2 MB (`tar.gz` 235.6) |
| the package's meshes + tangents | 748.8 MB | 82.8 + 37.0 MB |
| the fetch and generator, wall clock | 51 s | 46 s |

The package is now textures (82 MB: JPEG 38, PNG 44 with the 16 impostor atlases) and sound, sky and heightmap (34 MB) as much as meshes.

`trail render --frames 30`, five static cameras on `trail.json` (start: 2 m behind the first point looking up the trail; switchback: point 43 toward 46; down: point 60 back down to 50; top: point 106 back to 100; tread: point 24, 0.35 m up, toward 26), the median of 3 runs; GPU frame milliseconds, phase 89's build and store → this one:

| | standing | walking (`--moving`) | main pass standing | shadows walking | first frame (CPU) |
|---|---|---|---|---|---|
| start | 12.26 → 12.27 | 21.48 → 21.49 | 12.23 → 12.24 | 9.22 → 9.23 | 7.95 → 7.86 s |
| switchback | 15.29 → 15.29 | 23.96 → 23.97 | 15.25 → 15.26 | 8.67 → 8.67 | 7.95 → 7.88 s |
| down | 14.92 → 14.92 | 23.45 → 23.45 | 14.88 → 14.88 | 8.56 → 8.56 | 7.94 → 7.89 s |
| top | 15.17 → 15.18 | 25.23 → 25.23 | 15.13 → 15.14 | 10.11 → 10.11 | 7.99 → 7.89 s |
| tread | 13.24 → 13.24 | 24.98 → 24.97 | 13.21 → 13.20 | 11.83 → 11.84 | 7.94 → 7.83 s |

`stats` are identical on every view. **Pixels**, before → after at tick 60: in still air (the scene with the wind's strength 0) a mean of 0.23–0.40 levels of 255, 7.6–11.7% of pixels differ at all and 0.6–1.0% by more than 8: isolated pixels at the needles' cutout edges and in the ground cover, nothing with structure ([`quantized-diff-top`](../../games/trail/screenshots/2026-12-09-quantized-diff-top.jpg), ×8). Re-encoding the old store's own meshes (the same levels and atlases) gives 0.18–0.36 and 0.5–0.9%, so the rest is the impostors' re-bake. In the trail's breeze a mean of 1.0–3.2 levels: a grass blade's phase is a hash of its root's position bits, so the grass is dealt new phases from the same distribution and moves differently, blade by blade ([`quantized-diff-top-wind`](../../games/trail/screenshots/2026-12-09-quantized-diff-top-wind.jpg)). Wind sway's piece count is unchanged on every swaying mesh; 4 moss meshes, which don't sway, lost a quarter of their pieces to vertices closer than half a step. Screenshots: [`quantized-before`](../../games/trail/screenshots/2026-12-09-quantized-before.jpg) → [`quantized`](../../games/trail/screenshots/2026-12-09-quantized.jpg), and `-switchback`, `-down`, `-top`, `-tread`. No ring timeouts in the kernel log.

**Definition of done**:
- `engine-assets` unit tests: round trips within the stated errors, determinism, re-encoding a decoded mesh or tangent set giving the same bytes, the octahedral fold, round numbers exact and a grid that never outruns `f32` far from the origin, non-triangle and empty meshes, old `bincode` blobs decoding, and bad meshes and truncated blobs failing as `ASSET_ENCODE_ERROR`.
- `engine-assets`' `tests/import.rs`: the pinned default-import hashes updated; a mirrored node's triangles compared up to the corner the index codec starts them at.
- New `engine-render` `tests/stored_mesh.rs`: a lit, glossy, normal-mapped lumpy sphere close up, stored both ways, draws within 3 levels on under 2% of its pixels (1–2 levels on ~1% under lavapipe).
- ADR: [ADR-0084](../decisions/0084-meshes-stored-quantized-and-compressed.md).
- Gate: `cargo nextest run --workspace`, doc-tests, clippy `-D warnings` and fmt are clean.

## Phase 91 — GPU-driven culling and a depth prepass — **done** (2026-12-09)

**Goal**: the second "Trail M4 blockers" item (*trail P22, P31*): culling, level choice and instance compaction on the GPU with indirect draws, so the CPU stops walking every view's drawables and the GPU draws only what survives. See [ADR-0085](../decisions/0085-gpu-driven-culling-indirect-draws-and-a-depth-prepass.md).

- **Measured first**: on the five bench views the render CPU's culling was ~0.1 ms standing and 2.0–2.3 walking, and the GPU frame 12–15 ms standing. ~7 ms of the main pass was shading cutout fragments that ended up covered (late Z: cutouts set a sample mask and discard); the terrain hides 0–10% of the in-frustum firs from four of the five views (69% from the top). So culling on the GPU saves CPU, and the GPU's saving has to come from not shading hidden needles. — **done**
- **GPU culling**: one compute pass culls every view's candidates (drawables at each level, scatter placements, terrain chunks) by frustum, cascade receivers and spot cone and chooses each level with the camera's crossfade, as the CPU does; a block prefix sum (up to four levels) compacts the survivors into each draw's instances; every draw is `draw_indexed_indirect`. Stats are counted on the GPU and read back. A CPU pre-cull of whole classes by their union bounds keeps ~1,570 mostly empty indirect draws a view from costing 2.6 ms. — **done**
- **Shadow layers**: kept as before when nothing they read changed, drawn when their view, casters inside them or the wind changed, and otherwise left to the GPU, which compares a digest of the layer's survivors with what it holds and skips the draw and the clear when they match. — **done**
- **Depth prepass**: cutout and crossfading classes are drawn depth only at the start of the main pass, then shaded with depth `Equal` (a cutout through `fs_main`, so tested before shading); `@invariant` clip position. — **done**
- **Fallback**: a device without `INDIRECT_FIRST_INSTANCE`, and a frame too large for one 128 MiB storage binding, are culled on the CPU, the same frame. `set_gpu_culling`, `set_depth_prepass` and `last_culled_on_gpu` on `RenderContext`. — **done**
- **Hi-Z occlusion culling**, **a compact GPU vertex**: not taken, by the measurements above (ADR-0085's alternatives). — **deferred**

**Measured** (release, radv on an RX 9060 XT, `render --frames 30` on the five views of phase 90, medians of 3; GPU frame ms, phase 90 → this phase):

| | 1280×720 standing | walking | 1920×1080 standing | walking |
|---|---|---|---|---|
| start | 12.23 → 12.89 | 21.39 → 22.16 | 17.48 → 16.30 | 26.61 → 25.58 |
| switchback | 15.21 → 13.59 | 23.86 → 22.27 | 21.30 → 16.78 | 29.85 → 25.46 |
| down | 14.86 → 13.80 | 23.36 → 22.35 | 20.82 → 17.02 | 29.26 → 25.59 |
| top | 15.12 → 15.28 | 25.14 → 25.41 | 20.77 → 18.48 | 30.75 → 28.56 |
| tread | 13.15 → 14.07 | 24.81 → 25.91 | 17.95 → 16.83 | 29.68 → 28.65 |

(tread re-measured, one run each: two of the bench's three runs caught a higher GPU clock.) `gpu_ms.cull` 0.14–0.15. Render CPU walking before readback 2.86–3.39 → 1.38–1.94 ms (`cull` 2.0–2.3 → 0.13–0.16); standing 0.66–0.97 → 0.94–1.48. GPU culling alone, without the prepass, moved the GPU frame by −0.5 to +0.7 ms. `stats` are identical on every view and mode. **In a window** (`trail play --max-ticks 600 --frame-times`, standing at the start, 581 frames) 60 fps before and after at both sizes; render CPU before submit 2.24 → 0.44 ms; GPU 14.31 → 14.40 (1280×720) and 15.29 → 15.94 (1920×1080), shadows 4.8–5.3 standing in the breeze (*trail P31*). A walk wasn't measured: `--max-ticks` stands still.

**Pixels**, at 1920×1080 and in still air: GPU culling alone differs from the CPU's frame on 0.001–0.002% of pixels; with the prepass 0.19–0.27% of pixels differ, a mean of 0.016–0.022 levels of 255, isolated samples along needle edges ([`gpu-cull-diff-switchback`](../../games/trail/screenshots/2026-12-09-gpu-cull-diff-switchback.jpg), ×8). Screenshots: [`gpu-cull-before`](../../games/trail/screenshots/2026-12-09-gpu-cull-before.jpg) → [`gpu-cull`](../../games/trail/screenshots/2026-12-09-gpu-cull.jpg), and `-switchback`, `-down`, `-top`, `-tread`. No ring timeouts in the kernel log.

**Definition of done**:
- `engine-render` tests: the reused-context tests of kept drawables, levels of detail, scatter and wind also render through a CPU-culling context and require the same pixels and stats at every step; a scatter of 490,000 placements (three scan levels) draws what the CPU draws, and one of 600,625 falls back to the CPU; a cutout drawn depth first draws what it draws without, one- and two-sided.
- `engine-cli`: `gpu_ms.cull` in the timing keys and the `--frame-times` line.
- ADR: [ADR-0085](../decisions/0085-gpu-driven-culling-indirect-draws-and-a-depth-prepass.md).
- Gate: `cargo nextest run --workspace`, doc-tests, clippy `-D warnings` and fmt are clean.

## Phase 92 — Engine health, before the fourth slice: the known issues — **done** (2026-12-09)

**Goal**: clear ROADMAP's Known issues before a third-person character builds on skinning and the controller.

- **Skinned meshes shaded at their weighted position** ([review](../reviews/2026-12-05-engine-review.md#1-the-error-contract-panics-and-silent-no-ops) 1.6): the three skinned vertex stages (main and prepass, shadow, cutout shadow) share `skin.wgsl`, which divides the joint blend by the weight sum, so lighting and haze no longer drift where weights don't sum to 1. `SkinBounds` drops its weight-sum widening (ADR-0065 amended). No golden moved: stored weights already sum to 1. — **done**
- **A heightmap past the GPU's texture size draws** (review 1.4): a side over 8,192 samples resamples its normals, corner to corner, to the largest texture that fits, and the shader samples by the texture's size. Heightmaps that fit are unchanged (ADR-0070 updated). A full 8,193² terrain still builds every chunk level up front (review 4.3). — **done**
- **A dumped environment loads back** (review 1.13): a key that applies only with a `map`, only with a `map_b` or only without a map loads at its default and is still `SCENE_PARSE_ERROR` at any other value, so the recipe is just "drop the `null` keys". — **done**
- **No zero UVs under a textured material**: a primitive without `TEXCOORD_0` whose material samples a texture fails import with `ASSET_GLTF_MISSING_UVS` (node, mesh, primitive, material, texture slots). A scan of every game's 85 source glTFs found nothing relying on the zero fill (the trail's fir trunk c is patched with UVs before import). — **done**
- **The first-person capsule comes to rest**: rapier's character controller pushes a cast move 0.1 mm back out along the hit normal (`normal_nudge_factor`), so a grounded body's gravity pull left it 0.1 mm up and the next tick's snapped it back: a ±0.1 mm bob every tick in every game, and a creep downhill on slopes (~2.5 mm/s on the trail). `move_character_with` now treats a pull straight down, resting within 1 mm of the skin on fixed walkable ground with no moving body near, as no move; steep slopes still slide and movers still push. Body and camera hold bit-exact. In a window, standing CPU `cull` 0.154 → 0.112 ms (GPU culling had already removed most of phase 82's 2.1 ms). — **done**

**Definition of done**:
- Tests: halved skin weights render the same pixels; an 8,193×2 terrain draws like a 4,097×2 one; four environments round-trip through a dump and 11 non-default values still fail; `ASSET_GLTF_MISSING_UVS`'s context from the library and the CLI; `engine-controller/tests/first_person.rs` (resting bit-exact standing, after walking, jumping, climbing 10–40° and falling; sliding at 55°), physics unit tests on boxes, half-spaces and slopes, an engine-cli fixture, and a trail test at four spots.
- Gate: `cargo nextest run --workspace`, doc-tests, clippy `-D warnings` and fmt are clean.

---

## Phase 93 — Fourth vertical slice scaffold: the hiker — **done** (2026-12-09)

**Goal**: with the trail signed off at M4, start a fourth slice that pushes the character side of the engine, where the three first-person slices didn't go: a realistic rigged character walked in third person, on the trail's hillside so the effort goes to the engine. M0 proves the assets, builds the game with the engine as it is, and logs what hurts. See [ADR-0086](../decisions/0086-the-hiker-as-the-fourth-vertical-slice.md).

- **Assets**: `games/hiker/assets-src/rocketbox.toml` fetches Microsoft Rocketbox's Male_Adult_05 (MIT) and 14 Biped clips at a pinned commit; `tools/asset-fetch/rigs/rocketbox.py` (a `blender_convert.py` hook; `direct.py` gained multi-file entries, `[[asset.file]]`, converted in Blender through `[asset.convert]`) converts them in headless Blender to one skinned glTF with every clip in place, printing the ground motion it took out. 7,836 triangles in three skinned parts on one 80-joint skeleton, seven 2,048² textures, 4.37 MB of clips; ~41 MB in the store. — **done**
- **The world is the trail's**: `scenes/hillside.toml` and `scenes/kit` are symbolic links to the trail's generated libraries (lexical prefab resolution keeps them inside the scene's directory for `package`, which copies them as files), and the hiker's store is filled by the trail's Poly Haven fetch and `hillside.py` run with `--assets-dir games/hiker/assets`, which rewrite the trail's files byte for byte unchanged. ~280 MB store. The registry starts from `trail::components()` (the firs' `Perch`). — **done**
- **New `games/hiker` crate**: `engine_cli::Game` with the default scene, the store, a 1280×720 default, `hiker mcp` and `NOTES.md` (controls; the Rocketbox MIT notice; the trail's Poly Haven credits). A thin third-person controller over the engine's `FirstPerson` capsule, whose yaw and pitch are the camera's orbit: `Hiker` (on every part of the character's prefab) places the parts on the body, turns them toward the direction of travel and picks idle, walk or run by speed with 0.25 s crossfades, at a playback rate matching the body's speed; `OrbitCamera` puts the camera 3.6 m behind and 0.5 m right of a shoulder pivot, pulled in short of one ray's hit. — **done**
- **`scenes/hiker.toml`**: the trail's sky, sun, haze and wind, the hiker's three-part prefab, the capsule at the bottom of the trail with the clips' walk and run speeds, the orbit camera, and the trail's eight hillside prefabs. — **done**
- **`games/hiker/ROADMAP.md`**: M0, proposed M1–M4 (a character that moves right; on the slope; behaviour; close up and shipped) and a 20-item pain-point log, triaged into `/ROADMAP.md` (a new "Hiker M1 blockers" group: one animator per skeleton and clips by name, root motion, a third-person controller and camera with shape-casts, input in recordings, mouse scroll, the raised view's frame time; backlog tags for the M2–M4 items; a Known issue for a closed stdout panicking), the game, or accepted. — **done**

**Definition of done**:
- Screenshots in `games/hiker/screenshots/` (1280×720), reviewed: `2026-12-09-m0.jpg` (`hiker render`, tick 60: the hiker at the bottom of the trail from behind and above, the path climbing into the wood), `-close` (the camera at 1.7 m over the shoulder) and `-walk` (walking at tick 100, from a body started at walking speed with no acceleration or braking, since a render has no input: P15). The figure sits in the scene's light; the hair cards fleck dark on the crown up close (P8).
- Tests: `games/hiker/tests/walk.rs` (the three parts on the body facing up the trail; W walks ~2.4 m in 2 s playing the walk, sampled, on every part; W+D turns the hiker half right and leaves the camera; the camera behind, and pulled in out of the ground when looking up; letting go from a run crossfades to the idle) and `tests/cli.rs` (inspect, run and test over a copy of the scene whose idle is the walk, the real scene failing with `ASSET_NOT_FOUND` on the idle, errors, `hiker mcp`, the links to the trail's files, the fixture store's two blobs, the credits), with a 152 KB fixture store (the skeleton and the walk); unit tests for the gait, turning and both components' checks; `tests/play.rs` ignored as usual. No GPU needed.
- Measured (release, radv on an RX 9060 XT): `hiker package` 283 MB, and the packaged binary runs from another directory. In a window standing at the start, 30 fps where the trail holds 60 (GPU 27.5 against 14.4 ms); hiding the character changes nothing (P16).
- Gate: `cargo nextest run -p hiker`, clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- The controller's first tick is airborne (`grounded` starts false, so air acceleration), too slow to start the walk; the gait starts walking above 0.1 m/s and stops below 0.05, and the tests set `grounded` before stepping (P19).
- Starting the body at walking speed with zero acceleration and braking was the only way to render a walking frame headless (P15).

---

## Phase 94 — One animator per skeleton, and clips by name — **done** (2026-12-10)

**Goal**: the first Hiker M1 blocker (*hiker P2, P3*). One `Animator` drives every skinned part on a skeleton, sampled once a tick, and clips are named as the import names them, with the import writing the set. See [ADR-0087](../decisions/0087-one-animator-per-skeleton-and-clips-by-name.md).

- **`PosedBy { animator }`** (engine-anim): a skinned mesh posed by another entity's `Animator`, named as the scene names it. After sampling each animator once, `animation_step` gives every follower its animator's `Transform` and `JointPalette`, written only where they differ. A follower needs a `Transform` and a `MeshRef` and excludes `Animator`, `RigidBody` and `Collider`; `Scatter` and `Sway` exclude it. A name no animator has, or two share, is `ANIMATION_UNKNOWN_ANIMATOR`. Without an asset store nothing is sampled but followers still follow. — **done**
- **`Animator` is a placement component** in a prefab (engine-scene), like `Sway`: set on the prefab or an instance, it merges through the placement frames, and the expansion puts it on the placement's first skinned entity and a `PosedBy` naming it on each other skinned one. A part override can't set it. — **done**
- **Clips by name**: `Animator.clips` maps names to hashes and `clip` (with `sampled.clip` and `fading.clip`) names one. Checked at load (`SCENE_COMPONENT_ERROR` listing the names; a script's write is `SCRIPT_COMPONENT_ERROR`), at the tick for a Rust system's write (`ANIMATION_UNKNOWN_CLIP`); `fade` must be finite and non-negative. — **done**
- **Import**: any number of mesh nodes may carry the file's one skin (a character's clothes), its skeleton and clips built once. The fragment writes one `Animator` with an `[...Animator.clips]` table (each clip's length in a comment) on the prefab, the first skinned entity (the others `PosedBy` it) or each skinned kit module. `polyhaven.py`'s one-prefab library keeps a multi-part prefab's shared `Animator` shared. — **done**
- **Games**: the hiker's prefab has one `Animator` with the import's 14 clips; `Hiker` is on the body and picks `idle`/`walk`/`run` by name (its defaults), moving and driving one entity. The rat's kit has its set (`scurry`, `sniff`), and `Rat` names them by default. The sandbox's rig and the engine-cli fixtures moved to `clips`. No store blob changed: the import's assets are byte-identical, only its fragment is new. — **done**

**Definition of done**:
- Tests: `crates/engine-cli/tests/one_animator.rs` (a character made from the two-joint fixture with a `jacket` node on the body's skin and two named clips: `--prefab` gives one `Animator` with both clips by name; an instance plays `wave` by name; the jacket is `PosedBy` the body with its palette and `Transform`; `engine test` passes; the entity layout's `PosedBy`; an unknown clip at load, a part override, a script's unknown clip, a `PosedBy` naming nobody and one beside an `Animator`, each with its code), `crates/engine-anim/tests/posed_by.rs` (an unnamed animator followed by id, moved before the system and followed that tick; `ANIMATION_UNKNOWN_CLIP` from a Rust write; two animators by one name), unit tests for both components' checks; the hiker's walk and CLI tests check one `Animator` on the body and the head and hair posed by it; the rat's fixture-store test reads the hashes from the set; the crossfade tests and import test by name.
- Checked: `hiker render` draws the character whole, the head and hair on the body.
- Gate: `cargo nextest run --workspace` (1,135 tests), doc-tests, clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- The rat's `kit/rat.toml` was regenerated by `prefab_library` from a fresh import of its cached conversion, keeping its committed mesh and tangent hashes: a fresh import stores the rat's mesh quantized (ADR-0084), new hashes the alley's store doesn't hold, which is a re-fetch's business, not this phase's.
- Followers take the animator's `Transform`, so a system that moves a character runs before `"animation"`; a script's write reaches them the tick after, as every script write does.

---

## Phase 95 — Root motion — **done** (2026-12-10)

**Goal**: the second Hiker M1 blocker (*hiker P1, P4*). A clip's ground motion and turn, extracted at import and applied to the body each tick, through the character physics for a kinematic capsule, so starts, stops and turns plant their feet; phase-matched switching between loops. See [ADR-0088](../decisions/0088-root-motion-extracted-at-import-and-carried-by-the-body.md).

- **Extracted at import** (engine-assets): `AnimationClip.root_motion`, a track of `[x, z, yaw]` keys of the skeleton's first root joint's ground motion since the clip's start (its x and z, and the twist of its rotation about +Y, unwrapped), keyed at that joint's keys. The joint tracks stay as authored. `GroundMotion` (a planar rigid motion: compose, invert, repeat in closed form, lerp). Clips are now stored `weftclp2` + bincode; a clip stored before still decodes, without motion. The import's `clips` gain `root_motion: {x, z, turn, distance, speed}`, and the fragment's clip table notes each clip's motion. — **done**
- **Applied by the animator** (engine-anim): `Animator.root_motion` is `"off"` (default, bit-identical to before), `"transform"` (the motion moves the entity's `Transform`, the pose kept over it) or `"controller"` (the motion is left in a new `RootMotion { translation, turn }` component for a body to move by on the next tick, the pose drawn ahead of the entity by it meanwhile, so the world pose is exactly the clip's). The motion follows the clock: loops add a cycle per wrap, `speed` scales it, a crossfade blends both sides' motion by its weight, writing `time` moves nothing, and with no asset store a stale `RootMotion` is removed. `Animator.sync` starts a switched-to clip at the old clip's phase. `clip_info` (a clip's length and whole motion) and `moved_by` (a body's motion) are the hooks for a controller. — **done**
- **Carried by the body** (engine-controller): `MovedBy { animator }` on a `FirstPerson` capsule makes its move along the ground that animator's `RootMotion` instead of `velocity · dt`, through the same `move_character_with` call, so walls, steps and slopes still hold; gravity and jumps are as before. A name no animator has is `ANIMATION_UNKNOWN_ANIMATOR`, an animator not in `"controller"` mode `ANIMATION_ROOT_MOTION_MODE`, `MovedBy` without `FirstPerson` `SCENE_MISSING_COMPONENT`, and a clip without a track under root motion `ANIMATION_NO_ROOT_MOTION`. — **done**
- **Rocketbox keeps its motion**: `tools/asset-fetch/rigs/rocketbox.py` adds a `root` joint as the pelvis's parent, keyed with the `MotionExtractionHelper`'s ground track, and keys the pelvis relative to it, so the import reads the helper's smooth motion (walk 1.496 m at 1.402 m/s, run 2.357 m at 3.075 m/s, turns ±90°/180°, as the hook prints). Re-imported into `games/hiker/assets`: new skeleton, clip and skin hashes, meshes unchanged. — **done**
- **The hiker is carried by its clips**: the `Animator` is in `"controller"` mode and the capsule `MovedBy` it. `Hiker` is a seven-state gait: from standing `walk_start`/`run_start`, cut to the loop when it ends (on the loop's first frame); walk ↔ run crossfaded in step (`sync`); letting go, `walk_stop` begun in step with the walk (its first 0.55 s are the walk's first half-cycle), `run_stop` at the run's top; cut to the idle when the stop ends. The model takes the motion's turn, then turns toward the heading. The fixture store holds the skeleton, walk, walk_start and walk_stop (548 KB). — **done**

**Definition of done**:
- Tests: `crates/engine-cli/tests/root_motion.rs` (a walker built from the two-joint fixture with a walk, a faster walk and a 90° turn: the import's `root_motion` and fragment notes; `"transform"` moving the entity by the clip, the pose in place, loops accumulating, the turn, `"off"` unchanged; `sync`, cuts and crossfades from a script; a `FirstPerson` capsule `MovedBy` the animator carried at the clip's speed and stopped by a wall, `engine test` byte-identical; every new error code, and `ANIMATION_NO_ROOT_MOTION` from a clip stored before), unit tests for the format, legacy decode, `GroundMotion` and extraction; `games/hiker/tests/walk.rs` (holding W starts, then walks up the trail carried by the clips; **starts and stops plant their feet**: a toe down two ticks running moves under 0.5 m/s through start, walk and stop, ending at rest; running then letting go runs in step and stops to the idle) and `tests/cli.rs` (`root_motion = "controller"`, `MovedBy` and a `RootMotion` in `inspect`; the four-blob fixture store).
- Measured on the trail through start, walk and stop: a planted toe moves at most ~0.43 m/s (the clip as authored rolls its toes at up to ~0.35 m/s), against 1.4 m/s walking; the stop's last second is still to 0.03 m/s. The capsule gets ~97.5% of the clips' motion (rapier's skin and the gravity pull; the velocity path loses the same).
- Checked: `hiker render` draws the re-imported character whole, standing and walking, on the new `root` joint.
- Gate: `cargo nextest run --workspace` (1,145 tests), doc-tests, clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- "animation" runs after "physics", so the body moves by the motion one tick late; drawing the pose ahead by that same motion makes it exact without reordering any scene, and is what keeps starts and stops planted (a lagging body slid ~2 cm at each).
- `walk_stop` replays the walk's first half before stopping, so a stop asked in the walk's second half waits for it to come round (at most 0.52 s), and the walk carries on to the stop's 1.39 m less what was walked in step: a stop takes longer than the old 12 m/s² brake. A feel question for M1's play-test.
- The odd tick on the trail the character physics mostly blocks (6% of the motion at worst) is a one-frame slip root motion shows and a speed curve hid; noted in ADR-0088's revisit list.

---

## Phase 96 — Mouse scroll, and the mouse in Lua — **done** (2026-12-10)

**Goal**: the third Hiker M1 blocker (*hiker P12*, and the backlog's *campsite P13*). Mouse scroll as a per-tick delta, readable from systems and Lua, in the shape input in recordings can feed; the hiker's wheel zooms its orbit camera. See [ADR-0089](../decisions/0089-one-input-a-tick-with-mouse-motion-and-scroll-in-lines.md).

- **One `Input` a tick** (engine-types): `Input` holds the keys and buttons held and, now, the mouse's motion and scroll since the previous tick: `mouse_delta()`/`set_mouse_delta()` and `scroll()`/`set_scroll()`. `union` adds the deltas. `MouseDelta` is only the motion's type, no longer a resource; the first-person controller, the sandbox's mouse look and the campsite's test read and set it on `Input`. — **done**
- **Scroll in lines** (engine-cli's live loop): `WindowEvent::MouseWheel` is gathered with the presses and motion since the last tick and handed whole to the next one (`LiveInput.since_tick`). Vertical only, positive away from the player (winit's sign); `LineDelta` as is, `PixelDelta` divided by the window's scale factor and by `SCROLL_PIXELS_PER_LINE` (20). — **done**
- **Lua**: `engine.mouse_delta()` returns the tick's `dx, dy`, `engine.scroll()` its lines, from the same `Input` as `engine.key_held`; zeros in batch commands. — **done**
- **The hiker zooms**: `OrbitCamera` gains `min_distance` and `max_distance` (1.5 and 8 m by default, `0 < min ≤ distance ≤ max` checked at load); each line of scroll away brings the camera 15% closer, toward the player takes it out, the distance kept on the component. NOTES.md lists the wheel. — **done**

**Definition of done**:
- Tests: `live.rs` (motion and scroll reach exactly one tick however frames and ticks line up; a wheel's lines and a touchpad's pixels at two scale factors become lines), `engine-script/tests/host.rs` (`engine.mouse_delta()` and `engine.scroll()` read the dispatched `Input`, zero without), unit tests for `Input`'s deltas and the orbit's zoom and range checks, and `games/hiker/tests/walk.rs` (scrolling two lines brings the walking hiker's camera to 0.85² of 3.6 m, placed there; no scroll keeps it; ±30 lines clamp to 8 and 1.5 m).
- Gate: `cargo nextest run --workspace` (1,150 tests), doc-tests, clippy `-D warnings` and fmt are clean.
- To judge in play: the zoom's 15% a notch and a touchpad's 20 pixels a line.

**Implementation notes**:
- Motion moved into `Input` rather than scroll joining `MouseDelta` so a tick's input is one value: the next item, input in recordings, stores one `Input` per tick and inserts it, and scripts already receive it.
- A test that inserts one `Input` and steps several ticks applies its motion and scroll every tick, as a lingering `MouseDelta` resource did; the live loop replaces it each tick.
- The zoom is instant, like the ray's pull-in; easing it belongs to the engine's third-person camera, the next item.
