# ADR-0075: Frame time from timestamp queries and repeated frames

- **Status**: accepted
- **Date**: 2026-12-07

## Context

Nothing in the engine reported how long a frame took (*trail P16*). `render --format json` gave draws and culls ([ADR-0055](0055-frustum-culling-and-instanced-batches.md)) but no milliseconds, and `play` had no readout. Every number in the trail's and the alley's logs came from a temporary bench rendering on a reused context, rebuilt for each question and thrown away. The next roadmap item, "Faster frames on the trail", is judged by measurement, so the engine needs to measure itself, on both surfaces, in a shape an agent can read.

Three things make one headless render a poor measurement. The first frame on a fresh context creates every pipeline, uploads every mesh and texture and prefilters the environment (~5.9 s on the trail). A frame after it on an unchanged world replays what the kept caches hold ([ADR-0058](0058-drawables-kept-across-frames.md)): the views' culled batches, and shadow layers that already hold their depth aren't drawn at all, so a still camera hides the cost of walking. And GPU work is asynchronous: CPU time around `submit` says nothing about which pass the GPU spent its time in.

## Decision

**Times sit beside what a frame drew, never in what's covered by determinism.** `render`'s `stats` (and `weft_render`'s, the same JSON) gains `timing`; `play`'s exit report gains `frame_times`. Neither is in a world dump or a WAV, and nothing reads them back into the sim, so [ADR-0073](0073-what-byte-for-byte-covers-sorted-lua-pairs-and-one-tick-number.md)'s guarantee is untouched. `RenderStats` stays `Eq` and unchanged; the new `RenderReport` flattens it and adds `timing`.

**CPU time per step**, measured on the rendering thread with `Instant` laps: `extract` (reading the world and syncing the kept drawables), `probes` (a light-probe capture, its GPU wait and CPU prefiltering included), `prepare` (pipelines, targets, sky, new drawables' GPU state, frame tables), `cull` (levels, culling and batching every view, or replaying their memos), `upload`, the recording of each pass (`shadow`, `main`, `post`, `ui`), `submit`, and then either `readback` (offscreen: submission until the pixels are on the CPU) or `acquire` (in a window). `total` is the whole call.

**GPU time per pass from timestamp queries**, where the adapter has `TIMESTAMP_QUERY`: every pass gets `timestamp_writes` at its start and end (portable, WebGPU core). Shadow passes are reported per view, in `stats.shadow`'s order (the sun's cascades nearest first, then local lights), `null` for a layer not redrawn. Bloom's chain is summed. Where the adapter also has `TIMESTAMP_QUERY_INSIDE_PASSES`, the main pass writes a timestamp at the first draw of each run of `meshes`, `terrain`, `impostors`, the `sky` and the `particles`, classified by pipeline, so terrain and sky get their own numbers though they share a pass with the meshes. Draws overlap on the GPU, so the split is approximate; the pass's own time isn't. The sections stop short of the last 128 of 1,024 queries, so a main pass that alternates sections thousands of times leaves them `null` rather than starving the passes after it. `frame` is from the first pass's start to the last one's end. Light-probe captures aren't timed on the GPU: they wait for the GPU themselves, so their CPU time is their cost.

Timestamps are resolved into a buffer and copied into one of four readback buffers. Offscreen, the frame waits for the pixels anyway, so its timestamps are read then. In a window nothing waits: each frame's buffer is mapped asynchronously and read a frame or two later, without blocking, and a frame with no free buffer goes untimed on the GPU.

**Without timestamp queries every GPU value is `null`**, `gpu_timestamps` says which source was used (`"passes"`, `"sections"` or `null`), and nothing fails. GPU timing is on by default and can be turned off (`--no-gpu-times`, `gpu_times: false`, `RenderContext::set_gpu_timing`).

**Repeated frames make a headless render a measurement.** `render --frames N` (1 to 1,000; `INVALID_FRAMES` otherwise) renders the final world N times on one context and reports each value's median over the frames after the first, the first frame's totals on their own, and the fastest frame's. The image and the draw counts are the last frame's, and identical to one frame's. `--moving` forgets each view's memo and every shadow layer's contents before each frame (`RenderContext::forget_views`), which is what a moving camera does to them: every view is culled again and every shadow view drawn. Still and moving are both real: standing, and walking.

**`play`** collects each frame's wall-clock interval, the time its ticks took, and the renderer's times as they arrive. `--frame-times` prints one line a second to stderr (frame rate, frame time median/p95/max, CPU by step, GPU by pass); the exit report's `frame_times` summarises the session's frames after the first (its last 18,000 at most): `frames`, `fps`, `frame_ms {median, p95, max}`, `sim_ms`, `cpu_ms`, `gpu_ms`, `gpu_timestamps`.

Every value is in milliseconds, rounded to the microsecond.

## Alternatives considered

- **Timestamps between passes on the encoder** (`TIMESTAMP_QUERY_INSIDE_ENCODERS`). Native only, and wgpu warns the driver may reorder them around the commands they sit between. Pass timestamp writes are WebGPU core and bracket exactly the pass.
- **Timing values inside `RenderStats`.** It's `Eq` and compared whole by tests and callers to check what a frame drew; floats that differ every run would break that and tempt comparisons that can't hold.
- **An on-screen overlay in `play`.** It needs a font asset in every game's store and draws into the frame it measures. The stderr line and the JSON summary serve both a person watching a terminal and an agent reading the report; an overlay can come later on top of the same `FrameTimeLog`.
- **Mean instead of median.** One frame that stalls on the compositor or a page fault moves a mean of 30 frames by a millisecond; the median doesn't move, and the fastest frame is reported beside it.
- **GPU timing off by default.** While measuring the trail, about 1 in 15 thirty-frame `--moving` renders lost the device to a GPU ring timeout (radv, RX 9060 XT, GFX12, which radv itself flags as not yet conformant). A first bisect pointed at timestamps (0 of 30 without, 3 of 54 with), but a larger run found the hangs with timestamps off as well, all while other GPU work ran on the machine, and none in 60 runs either way once it was quiet. So the hangs aren't the queries', and the readout stays on by default with an off switch. Each hang was reported as `RENDER_DEVICE_LOST` ([ADR-0072](0072-backstops-for-panics-gpu-faults-and-runaway-scripts.md)), not a crash.

## Consequences

- Frame-rate work is measured with `trail render --frames 30 [--moving] --format json` and `trail play --frame-times`, on both surfaces, with the same numbers in the same shape.
- `render` makes one more small allocation (an 8 KiB readback buffer) and a few dozen timestamp writes a frame; `play` maps one 8 KiB buffer a frame. Neither shows in the measured times.
- Offscreen `readback` includes more than the GPU's frame: the copy and mapping 3.7 MB at 1280×720 adds ~7 ms on the dev machine. It's an artefact of offscreen rendering, not of a frame in a window, which is why it's its own field.
- The main pass's sections depend on `TIMESTAMP_QUERY_INSIDE_PASSES`, which tile-based GPUs generally lack; they'd report `"passes"` and no sections.

## Revisit when

- A frame's cost needs attribution finer than a pass section (per material, per batch): pipeline statistics queries, or a GPU profiler capture.
- A driver is found where the timestamp queries themselves change a frame or fail: make the default per adapter.
- `play` needs a readout without a terminal (a packaged game): the overlay.
