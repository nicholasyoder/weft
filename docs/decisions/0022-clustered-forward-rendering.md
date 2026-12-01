# ADR-0022: Clustered forward rendering as the target architecture

- **Status**: accepted
- **Date**: 2026-12-01

## Context

Weft's goal is realistic, high-fidelity 3D games. `engine-render` today is a plain forward renderer ([ADR-0019](0019-pbr-lighting-and-shadows.md)): every fragment loops over a fixed uniform array of at most 4 lights. Lighting cost is roughly objects × lights, so the cap exists. Realistic scenes need far more lights than that (interiors, night scenes, practical lights), alongside HDR, image-based lighting, MSAA or TAA, and transparency.

The lighting bind group is also at wgpu's default 4-bind-group limit on the skinned pipeline. So the next lighting feature forces a restructure either way, and it's the natural moment to pick the long-term architecture.

## Decision

**Evolve the existing forward renderer into a clustered forward (Forward+) renderer**, with an HDR target, tone mapping, and image-based lighting. Lights move into a storage buffer. A compute pass bins them into a view-space froxel grid, and the forward shader loops only over the lights in its cluster. Per-frame resources are consolidated into one bind group. The step-by-step plan lives in [`docs/design/rendering.md`](../design/rendering.md).

## Alternatives considered

- **Deferred shading** (G-buffer, then lighting per pixel). It scales to many lights and makes screen-space effects natural. Rejected because:
  - MSAA becomes expensive, pushing the engine onto TAA early.
  - Transparency needs a separate forward path anyway.
  - Every material must fit one G-buffer layout.
  - Memory bandwidth is high.
  - It would also be a rewrite rather than an evolution of today's working forward path.
- **Stay plain forward, raise the cap.** Simple, but cost still grows with objects × lights. It only postpones the problem.
- **Visibility buffer / fully GPU-driven renderer** (Nanite-style). This is the current high end for huge geometric detail, but a large engineering investment, and premature before the basics (HDR, IBL, culling, LOD) exist. It's not excluded. Clustered lighting and GPU-driven culling combine well, and that's the likely long-term path for very large worlds (see [`docs/design/large-worlds.md`](../design/large-worlds.md)).

## Consequences

- An incremental path: the storage-buffer light list is step one, and each step stays shippable and golden-tested.
- MSAA, transparency, and arbitrary materials keep working through one shading path.
- Needs compute shaders and storage buffers. Both are available in wgpu and on lavapipe, so headless testing is preserved.
- Screen-space effects (SSAO, SSR) need an explicit depth (and possibly normal) pre-pass, which deferred would have provided for free.
- Every lit golden image changes when HDR/tone mapping lands. They will be regenerated and reviewed, not preserved.

## Revisit when

- Profiling shows the forward pass's per-pixel material cost dominates in scenes with heavy overdraw that a depth pre-pass doesn't fix. Consider deferred or a visibility buffer then.
- A game needs geometric density (millions of instances, film-quality meshes) that LOD + instancing + GPU culling can't serve. Consider a visibility-buffer / GPU-driven architecture then.
- wgpu or lavapipe turns out to lack something clustering requires.
