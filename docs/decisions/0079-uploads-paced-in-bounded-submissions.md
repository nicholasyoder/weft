# ADR-0079: Uploads paced in bounded submissions

- **Status**: accepted
- **Date**: 2026-12-08

## Context

On 2026-12-07, `trail render`s hit 25 amdgpu `ring gfx_0.0.0 timeout`s and ring resets on the dev machine (RX 9060 XT, radv). Each one froze the desktop's compositor for about 2 s, which is amdgpu's job timeout. The same runs explained two known issues: frames of all zeros reported with `status: "ok"`, and about 1 in 15 thirty-frame `--moving` runs failing with `RENDER_DEVICE_LOST`. All of them happened with other GPU work running, usually three renders started at once.

A trail frame's passes take 13–19 ms on the GPU, but an offscreen first frame's `readback` (from submission until the pixels arrive) took **1,772 ms** with nothing else running. Submitting the frame's pending writes on their own, before any pass, took 1,744 ms, and the frame's own commands then read back in 29 ms. So the slow job was the asset upload. `queue.write_texture` and `write_buffer` (and `create_buffer_init`, whose mapped-at-creation contents wgpu copies the same way) stage their bytes and ride along with the next `submit`, so the trail's first frame was one GPU job carrying **692 MB** of textures and meshes.

The time came from memory placement, not from the copies themselves. wgpu's staging buffers are `gpu-allocator`'s `CpuToGpu`, which prefers memory that is host-visible *and* device-local. Without resizable BAR, that's a **256 MB** window of VRAM, and the compositor's buffers share it. During a trail render, visible VRAM went from 45 MB to 237 MB within a second, and GTT grew by 1.3 GB as staging spilled to system memory. Timing each texture with a flush after it showed the cliff: the first 19 textures copied in well under 1 ms each, two then took 177 ms and 367 ms as the kernel evicted buffers, and every texture after that took 30× longer (~7.7 ms per 1024² with mips, its staging now in system memory). The allocator keeps a 64 MB block per memory type once it's used, so even per-texture flushes left the window too full. Under contention, that one job ran past 2 s.

The other candidates were small: light-probe captures are 33–55 ms per submission on the alley, shadow layers are inside the measured frame, and the impostor bake runs on the CPU.

## Decision

Every write to the GPU goes through `GpuQueue` (`crates/engine-render/src/gpu/queue.rs`), a wrapper around `wgpu::Queue` with no `Deref`, so nothing can go around it:

- It counts the bytes staged since the last submission. When a write would take the count past `UPLOAD_CHUNK` (16 MB), what's staged is submitted on its own first, after **waiting for the chunk submitted before it**. At most two chunks of staging are alive at once, and each of those jobs takes a few milliseconds.
- A texture write larger than a chunk is split into its layers and then into bands of rows, each at most a chunk (one row at least). A buffer write is split into chunk-sized pieces.
- `GpuQueue::create_buffer_init` replaces wgpu's mapped-at-creation path: it creates the buffer and writes its contents through the queue, zero-padded to a word as wgpu pads them. Meshes, terrain chunks, joint palettes and UI buffers all use it.
- `submit` sends everything staged with the frame's commands, as before. Small per-frame writes never reach a chunk, so a steady-state frame is still one submission.

As a backstop, an offscreen frame whose readback has any pixel with alpha below 255 is `RENDER_DEVICE_LOST` ("the frame came back undrawn"). The tone-map pass writes alpha 1 over every pixel and the UI blends without lowering it, so such a frame is one the driver dropped. That's what the all-zero frames were: their submission was lost in another process's ring reset, and wgpu reported nothing.

## Alternatives considered

- **Flush after every texture or mesh.** Bounds each job but not the live staging: the allocator's retained blocks still filled the window, and uploads stayed in the slow regime (1.17 s in total).
- **Upload sRGB textures through a unorm texture with an sRGB view.** Tried, because the sRGB textures looked slowest. They were just the textures that hit the cliff; the timings and the image were identical.
- **A transfer queue or a staging belt of our own in system memory.** wgpu exposes one queue, and our own staging would still need the copies to be bounded. The pacing is what fixes the timeout.
- **Making the driver's timeout longer** (`amdgpu.lockup_timeout`). That's a setting on the user's machine, not a fix, and it would leave the compositor frozen for the whole job.

## Consequences

- The trail's first frame: `readback` 1,772 → 25 ms and its whole first frame 7.9 → 5.8 s; peak visible VRAM 237 → 109 MB. Three renders at once, and fifteen thirty-frame `--moving` runs three at a time, gave no ring timeout, all `ok`. The campsite, the alley and the trail render byte-identically to the previous binary, and the alley's first frame is 0.5 s faster (its probe captures upload through the same path).
- Loading waits on the GPU between chunks. In practice that overlaps with decoding, and loading got faster.
- A steady-state frame that uploads more than a chunk (a burst of new drawables in `play`) is split the same way, and stalls on the chunk before. That's the price of never handing the driver a job it can't finish.
- One frame of all-transparent pixels is now an error, not a picture. A future pass that writes alpha below 1 on purpose (a transparent screenshot) would need its own way to tell undrawn from transparent.

## Revisit when

- A frame's own passes (not uploads) approach a few hundred milliseconds on any target GPU. The frame itself would then need splitting.
- wgpu gains a way to choose staging memory, or a transfer queue, that keeps staging out of the BAR window.
- Loading shows the waits between chunks (a load-time profile where `prepare` is dominated by them rather than decoding). Then raise the chunk, or keep more than one in flight.
