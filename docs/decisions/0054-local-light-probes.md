# ADR-0054: Local light probes: box probes captured on the GPU, prefiltered on the CPU, the sky relit every frame

- **Status**: accepted
- **Date**: 2026-12-03

## Context

The alley was lit like an open square (*alley P1*). Image-based lighting (ADR-0031) sees the whole sky from every point, so the bottom of a 6 m-wide street between 9 m and 12 m walls got the full dusk sky's light. The stopgap was `map_intensity = 0.15`, which also dimmed the visible sky, and kept the lamps' pools and shadows faint (P27, P29). The roadmap item: image-based lighting captured inside the scene, from its own geometry and sky, placed in the scene and blended by position.

What was there:

- One environment, or two crossfaded (ADR-0040): order-2 SH irradiance and a 128² × 6-mip GGX cube per map, prefiltered on the CPU (ADR-0031), rotation, intensity and `map_blend` as per-frame uniforms, a ground term below the horizon (ADR-0045), specular occlusion from AO maps (ADR-0043).
- `EnvironmentSettings` is runtime-mutable and re-read every frame. The campsite's day cycle writes `map_blend`, the sun and the exposure every tick. The alley's M1 list wants a dusk-to-night fade (a second HDRI and the crossfade).
- Every surface (`render`, a reused `RenderContext`, `play`) goes through one `draw()`. A rendered frame must be a pure function of the world and the environment, whatever a reused context rendered before.
- The goldens must not move, and the campsite (no probes) must render byte-identically.

## Decision

**A `LightProbe` component: an axis-aligned box probe, captured on the GPU from inside the scene into two layers plus a sky-visibility channel, prefiltered on the CPU, and blended by position in the shared fragment stage. The sky's part is relit every frame from the live environment, so a crossfade or an intensity change never recaptures.**

### Placement: explicit box probes

```toml
[[entity]]
name = "probe"
[entity.components.Transform]
position = [0.0, 2.0, 5.5]          # the capture point and the box's centre
[entity.components.LightProbe]
size = [8.0, 6.0, 13.0]             # meters along x, y, z
blend_distance = [1.0, 1.0, 2.0]    # per axis, default [0, 0, 0]
box_projection = true               # default
```

- The box is axis-aligned in the world and centred on the probe, which is the capture point. The `Transform` may only move it: a rotation or a scale that isn't the identity is an error, not ignored.
- **Weight:** 0 on or outside the box; inside, per axis, it rises linearly to 1 over that axis's blend distance from its faces, and the weight is the least of the three. Several probes' weights add up; past 1 they're normalized, and below 1 the rest is the environment's. Two boxes overlapping by their blend distance crossfade with weights summing to 1. Outside every box nothing changes.
- **A blend distance per axis, not one number.** A probe should light the surfaces at its faces fully (a wall, the street) and blend into its neighbours elsewhere. With one number, a room split into two probes, or a street of probes, darkens toward its walls. Per axis, a box reaches past the surfaces it lights by that axis's blend: the alley's boxes reach 1 m past the walls and under the street, with a 2 m blend along the street.
- **Box projection** (parallax correction) intersects each reflection ray with the probe's *inner* box (the box shrunk by its blend distances, where its weight is 1), clamping a point in the blend band onto it first. A box that reaches past a wall by its blend has its inner face on the wall, so the wall is reflected where it stands.
- At most `MAX_LIGHT_PROBES` (16) a scene: `RENDER_TOO_MANY_LIGHT_PROBES`, `context.probes` and `context.max`. Bad values are `RENDER_INVALID_LIGHT_PROBE` naming the entity and the field: a size that isn't finite and positive, a blend distance outside `[0, half the side]`, a rotation, a scale, a non-finite position. Unknown keys, a scalar `blend_distance` or a missing `size` are `SCENE_COMPONENT_ERROR`.

### What a probe stores

Each probe has two cubes (64² at the mirror level, the environment's six levels down to 2², so the shader's roughness-to-mip mapping is the same) in one `Rgba16Float` cube array, and two sets of SH in a storage buffer:

| Layer | What it is | Per frame |
|---|---|---|
| **local** (rgb) | The scene's surfaces as the probe sees them, lit by every `Light` (shadows included) and their emission, and by the previous capture pass's local light (the next bounce). The sky is black. | used as captured |
| **sky visibility** (local's alpha, SH in the w lanes) | 1 where the probe sees no geometry | multiplies the environment as it is *this frame*: crossfade, intensities, rotation, ground term (ADR-0045) |
| **bounce** (rgb) | The surfaces lit only by a uniform sky of radiance 1, through their own probes' visibility and bounce (outside every probe, the whole unit sky) | scaled by this frame's sky brightness, the environment's irradiance on an upward plane over π (`sky_up`, ADR-0045's measure, weighted by the crossfade) |

So inside a probe, a fragment's image-based light is `environment × visibility + local + sky × bounce`, for the diffuse term (SH around the normal, the environment's SH times the visibility's) and the specular term (cube lookups along the box-projected lobe direction, the environment's lookup times the visibility's). The environment's part is a separable approximation, exact under a uniform sky and close for a strip of sky overhead; the bounce's colour follows the sky's brightness but not its shape.

**Why split it this way.** A capture never reads the environment map, so it depends only on the probes, the meshes they see and the lights. A crossfade, a map's intensity or rotation, the ground's colour or the exposure changes nothing that was captured. That is what makes the dusk-to-night fade free (below), and it keeps the capture cache's key small and exact.

### Capture

On the first frame a scene has probes, and on any frame where what they see has changed, `draw()` captures them before drawing:

1. The probes are zeroed, so the first pass's surfaces inside a box get no indirect light (outside every box, the unit sky for the bounce layer).
2. The shadow maps are rendered: each local light's views as in the frame, and the sun's as one orthographic view fitted to the sphere around every box plus 20 m (`capture_shadow_view`); with `shadow_forward` zero every receiver uses it, so the shader needed no capture mode.
3. **Two passes** (`PROBE_CAPTURE_PASSES`). Each renders six 90° faces of every probe at 128² into two targets at once (the mesh shaders' `fs_capture*` entry points, one per alpha mode, MRT), no MSAA, no sky, particles or text. Each face is a right-handed view, mirrored against the cube's own layout, which the readback undoes (unit-tested against `ibl::face_direction`).
4. Read back, then per probe on its own thread: radiance clamped hue-kept at 16 (the environment's default lighting clamp: a lamp's bulb stands for light its `Light` already gives), box-filtered to 64², GGX-prefiltered by ADR-0031's filtered importance sampling from the 128² chain, and projected onto SH with each cube texel's exact solid angle. Uploaded, then the next pass is lit by them.

The second pass adds one bounce of the sky and of the lights' light: it's what lights a street's walls' shadowed sides and the ground under them. Meshes with `MeshRef.in_light_probes = false` (default `true`) are neither drawn nor cast shadows in a capture, so something that moves every frame doesn't recapture every frame.

**The cache is keyed exactly.** `probe_capture_key` serializes every input of a capture: each probe's box, every seen mesh's every rendering field (transform, mesh, every texture hash, material factors, alpha, skin and joints), and the light list and local shadow views (none depend on the camera). It's compared whole, not hashed. A frame whose key differs recaptures; one whose key matches reuses, and renders byte-identically to a fresh context (tested over a light, a probe, an unseen mesh and the environment changing, and the probes disappearing and coming back). The environment and the camera aren't in the key.

### Shading

`pbr_fragment.wgsl` gains a uniform branch on `lighting.probe_count.x > 0`. Inside it, a loop over the probes (box test, then for each one in reach two cube samples and two SH evaluations) gathers the weighted sums; only a weight above 0 changes anything. The rest of image-based lighting moved into `ibl_apply` (the BRDF, horizon fading and specular occlusion) and the surface setup into `surface_at`/`direct_light`, shared by the main and capture entry points. Without probes every existing golden (27 scenes at 64² and 256²) renders byte-identically to the previous binary on radv and lavapipe, and so do the campsite and the alley with its previous files.

Lighting bind group: binding 10 is the probes' storage buffer (allocated at 16), 11 the cube array (a 1×1 placeholder until a scene has probes, then grown to a power of two of probes, which rebuilds the bind group). The lighting uniform gains two vec4s.

### How it works with the rest

- **Crossfade and the day cycle (ADR-0040).** The visible-sky term is the live environment times the visibility, and the bounce is scaled by the live sky; ramping `map_blend` or intensities costs nothing. A *moving* sun or a light whose intensity changes is a capture input, so it recaptures every frame it changes, ~0.2 s on the alley (below).
- **The dusk-to-night fade.** Crossfade to the night HDRI with `map_blend` and lower the exposure if wanted; the probes follow every frame. The moon, being a `Light`, is captured: keep it fixed through the fade, or step it a few times (each step a recapture), not every tick.
- **Ground (ADR-0045).** Part of the environment, so it reaches a probe's surfaces only through their visibility: under a street that's none.
- **Occlusion (ADR-0043)** and horizon fading apply to the probes' light as to the environment's, since they're in `ibl_apply`.
- **The sun disc (ADR-0042)** is the sky pass's, unchanged; probes don't draw the sky, and the visible sky is the map.

## Alternatives considered

- **An automatic grid, or an SH irradiance volume.** A grid follows no walls and leaks light through them unless it's dense; an irradiance volume gives no reflections. A street or a room is a few boxes, authored once. An irradiance volume for open or cluttered spaces stays in the backlog.
- **Only reflection probes**, with diffuse from the environment. The diffuse is P1.
- **Capturing the sky into the probe and recapturing on demand, or with a recapture setting.** Simplest, but a crossfade would recapture every tick, or the probes would hold yesterday's sky, and the cache key would need the environment.
- **A layer per environment source** (map A, map B, ground, each directional light), relit exactly. Up to five cubes a probe, five times the shading and capture cost, for precision that the bounce doesn't need: one visibility channel plus one bounce layer gets the sky through the gaps exactly under a uniform sky and its bounce's brightness exactly.
- **Prefiltering on the GPU.** Faster, but more code (compute passes per level) and driver-dependent bytes. The CPU path costs ~20 ms a probe a pass in release, run on a thread per probe; the capture itself already comes from the GPU, so its bytes are driver-dependent anyway, but the prefilter adds nothing to that.
- **One blend distance** (Unity's). It darkens a probe toward every wall it ends at (seen in the first room render). Six (HDRP's per-face) would also do; three covers the cases seen with half the keys.
- **Projecting onto the outer box.** With boxes reaching past walls by their blend, walls would be reflected a blend distance too far.
- **One capture pass** (no bounce): the walls' shadowed sides and the street under them get no sky at all, the alley's floor goes black between lamps. **Three passes** add a second bounce, ~0.1 s more on the alley, for little.
- **Hashing the key.** A 64-bit hash collision would be a stale capture no test could find. The alley's key is ~275 KB and compares in microseconds.

## Consequences

- **The alley**: eight probes, four along it, each low (capture at 2 m) and high (9 m). The street's sky visibility is about 0.3 straight up, a wall's about 0.05 facing across. The sky is back at `map_intensity = 1` and the moon at 1.0 (with it), exposure −1.75 (shows the sky 1.4× as bright as before), and the lamps (150), the floodlight (260), their glass and bulbs, and the lit windows raised about 4.8× so they look as bright as before; around them the street and the lower walls are darker. The lanterns' glowing glass is seen by the probes too (clamped at 16), a faint glow of its own on the walls nearby. Before/after: `games/alley/screenshots/2026-12-03-m1-probes-{start,gate,lamp,flood,long}-{before,after}.jpg`.
- **Cost.** On the alley at 1280×720 (radv, RX 9060 XT, a reused context, medians of 30 frames over three runs): capture ≈ 0.19 s for eight probes and two passes (the prefilter about 45 ms a pass); a frame 14.57 → 14.73 ms. On lavapipe: capture 2.7 s, a frame 2.28 → 2.37 s. GPU memory: 0.5 MiB a probe (two 64² cubes with mips), the cube array grown to a power of two. A small room's one probe captures in ~55 ms.
- New goldens: `render_light_probes` (a room with a window lit by its probe, the ground outside by the sky), `render_light_probe_blend` (two probes crossfading), `render_light_probe_parallax` (a polished floor reflecting a panel straight below it). radv and lavapipe agree within the suite's budget (at most 10 pixels over 2 levels; the largest, 43, is one MSAA corner pixel).
- `in_light_probes` is a new `MeshRef` key (default `true`); nothing sets it yet.
- A probe captures from one point: the upper half of a tall wall inside a low box gets the low point's sky. The alley's high probes are for that.

## Revisit when

- A scene's lights move or change every frame (a day cycle's sun with probes, flickering lamps): time-slice the capture (a probe or a face a frame), GPU prefiltering, or a per-directional-light layer relit like the sky.
- A scene needs more than 16 probes, or many overlap: cluster them per tile, like the lights (ADR-0022).
- Open or cluttered spaces need diffuse without boxes: an SH irradiance volume.
- Glossy reflections need more than 64²: a per-probe resolution.
- Dynamic objects should be lit by the probes' bounce while moving through them, or block their light: that's already so for lighting; blocking is SSAO's or GI's.
- A box needs different blends on opposite faces: per-face blend distances.
