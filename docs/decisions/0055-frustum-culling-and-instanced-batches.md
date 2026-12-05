# ADR-0055: Frustum culling and instanced batches, with material factors kept uniform

- **Status**: accepted
- **Date**: 2026-12-04

## Context

Every drawable got its own draw call in the main pass, with no culling. Each entity had a pooled uniform buffer and bind group holding the camera, its model matrix and its material factors (Phase 6). The shadow views already culled their casters by bounding sphere (ADR-0051, ADR-0052). They wrote one uniform entry per caster per view into a dynamic-offset buffer, and drew each caster on its own. The light probes' captures (ADR-0054) did the same per face.

The alley (*alley P12*) has 479 drawables, most of them repeated modules of two facade kits sharing a mesh and a material. It also has 34 shadow views (four cascades and 30 local views) and eight probes. A frame made 479 main draws, 2,395 shadow draws and, in each of a capture's two passes, 4,479 face draws. At 1280×720 on radv (offscreen, with readback, median of 30 frames on a reused `RenderContext`) a frame took 15.3 ms, and 8.8 ms of that was still there at 64×64, so it didn't scale with pixels. On lavapipe it took 2.43 s. M2 adds the collection's other kits: hundreds more of the same few modules.

There were two constraints. The output had to stay as it was, with 30 goldens, and determinism is a hard rule. And the fragment stage branches and samples on material factors: occlusion strength, UV rotation, the ground and probe branches use uniform values, and a cutout takes `fwidth`. WGSL's uniformity analysis accepts those only while the values are uniform.

## Decision

**One group 0 for every mesh pipeline** (`draw_bindings.wgsl`, put in front of the main, skinned, shadow and cutout-shadow shaders). It replaces the per-entity uniforms and the shadow uniform buffer:

- `0`: the **view** (`view_proj`, and `camera_pos` whose `w` is the MSAA sample count), a uniform at a dynamic offset, one per pass: the camera, each shadow view, each capture face.
- `1`: the **material** (base color and alpha, roughness/metallic/normal scale/occlusion strength, UV transform, emissive and cutoff, UV rotation and sidedness), a uniform at a dynamic offset. The frame keeps a table of these, deduplicated by bit pattern.
- `2`: the **model matrices**, a read-only storage buffer with one matrix per drawable per frame, written once whatever the number of views.
- `3`: the **visible list**, a read-only storage buffer of drawable indices, each view's batches one after another. The vertex stage reads `models[visible[instance_index]]`, and `instance_index` starts at the batch's `first_instance`.

**Material factors stay uniform, not per instance.** Drawables batch only when their factors are bit-identical. Kit modules are. Per-instance factors in storage would make every branch and implicit-derivative sample on them non-uniform, and getting past that means explicit-LOD sampling, which changes the output.

**A batch is a class of drawables seen by one view.** A class is everything a draw binds: the pipeline (alpha mode, sidedness, skinning), the vertex and index buffers, the texture bind group, the joint bind group and the material offset. In the shadow views a depth-only caster's class leaves out its textures and material, so every caster of a mesh is one class. A cutout keeps them. A skinned drawable's joints are its own entity's, so it is always a class of one.

**Order is deterministic.** Classes are numbered per frame in the order drawables first use them. A view's batches come in the order of their first drawable, and a batch's instances in drawable order. Hash maps only look a class's number up and never order anything.

**Culling, per view, against that view's own frustum.**
- Bounds are a mesh's axis-aligned box, found when it's uploaded. In the world they become both the sphere around the box (the old test) and a world-axis-aligned box: the local box through the absolute model matrix, after Arvo. A drawable is culled only when one of them is wholly outside one plane, so the test is conservative and never drops anything that could be seen or cast.
- The **main view** now culls to the camera's frustum.
- **Shadow views** cull to their own frusta, as before, and a spot's view also to its cone. A caster out of the camera's view still casts into it.
- **Capture faces** cull to their own frusta.
- **Skinned meshes are never culled.** Their bind-pose bounds don't hold their animation. *(Superseded by [ADR-0065](0065-skinned-meshes-cull-by-their-posed-joint-boxes.md) as of 2026-12-05: a skinned mesh culls by its joints' bind-pose boxes posed each frame.)* Particles, the sky and text aren't drawables and are drawn as before.

**The capture goes through the same path**, with its own draw buffers, since it submits before the frame's. It covers its shadow views and its six faces per probe.

**Stats are checkable.** `RenderStats { drawables, main, shadow, probes }`, each `{views, draws, instances, culled}`, counts mesh draws only. `probes` is one capture pass's faces, and only on a frame that captured. `engine render --format json` and `weft_render` return them as `stats`, the human output names the main draws and culls, and `RenderContext::last_stats()` reads them in Rust.

## Alternatives considered

- **Per-instance material factors in the storage buffer**, which would batch every drawable sharing a mesh and textures. It lost on uniformity: the fragment stage's branches and derivatives on them would need rewriting with explicit LODs and gradients, which changes pixels. The alley's kits share factors anyway.
- **An instance-rate vertex buffer for the model matrix.** It would avoid storage buffers in the vertex stage, but each view would need its own copy of the matrices in batch order, and the skinned layout would grow by four more attributes. One matrix upload and a 4-byte index per visible instance serve all 34 views.
- **Merging only consecutive drawables of a class.** This keeps the draw order exactly, so the output would be byte-identical everywhere. It batches much less, because the generator interleaves modules along each wall.
- **Sorting batches by pipeline, material and mesh** for fewer state changes. It reorders more than first use does, for no measured gain.
- **Sphere-only culling.** Wall modules are long slabs whose spheres reach far past them. The box test costs a few multiplies.
- **GPU culling with indirect draws** ([large worlds](../design/large-worlds.md) step 9). It's the long-term end, but CPU culling is cheap at this count, and indirect draws would need everything here anyway.
- **The full bind-group restructuring** from [rendering](../design/rendering.md#where-its-going) (per-frame lighting in group 0, materials in group 1, instances in group 2). Only group 0's contents had to change for instancing, and the rest gains nothing yet.

## Consequences

- **Measured on the alley**, 1280×720, medians of 30 frames (15 on lavapipe):
  - Main draws: 479 → 89 (360 instances, 119 culled).
  - Shadow draws: 2,395 → 859 over 34 views.
  - A capture pass's face draws: 4,479 → 1,451 over 48 faces.
  - Frame time on radv: 15.3 → 10.4 ms. At 64×64, which isolates the cost that doesn't scale with pixels: 8.8 → 3.7 ms.
  - Frame time on lavapipe: 2.43 → 2.26 s. It's bound by fill, not draws.
  - The campsite: 15 drawables in 10 draws.
- **Output.**
  - All 32 renderable fixture scenes, the campsite, and 4 of 10 alley renders (five views, at dusk and at night) are byte-identical to the previous binary on radv. The 32 fixtures checked on lavapipe are too.
  - The other six alley renders differ in 13 to 138 pixels of 921,600, by at most 23 levels. The mesh pipelines are opaque with a `Less` depth test, so draw order decides only exact depth ties, and batching changes which of two overlapping kit pieces draws first. Forcing one batch per drawable, with everything else new, makes the two worst views (the start and the back view) byte-identical again, which shows that order is the only cause. The old order (entity order) was just as arbitrary, so this is accepted.
- **More of the same module costs instances, not draws**, as long as the factors match. A drawable whose factors differ (a script animating one lamp's emissive) splits only itself off.
- **Per-frame CPU work stays linear.** Each drawable is prepared once (mesh and texture cache lookups) and tested once per view (34 × 479 ≈ 16k box and sphere tests on the alley). The material table costs one 256-byte entry per distinct material.
- **Storage buffers in the vertex stage are now required.** Vulkan, Metal and DX12 have them; WebGL2 doesn't and isn't a target. The fragment stage's storage-buffer count is unchanged.
- **The old per-entity uniform pool and the shadow uniform buffer are gone.** Only the joint-matrix pool stays per entity.

## Revisit when

- Preparing and culling on the CPU shows up in a profile, at a few thousand drawables or more. Then keep instance data resident across frames instead of rebuilding it, or move culling and draw lists to compute with indirect draws.
- A scene has many copies that differ only in a factor (tinted or randomized props). Then use material indices into a storage table, with explicit derivatives where the fragment stage branches.
- Crowds of skinned meshes. Then they need animation-aware bounds and per-instance joint offsets.
- Something depends on the order of coplanar surfaces (decals). Then give them an explicit sort key or depth bias rather than relying on draw order.
