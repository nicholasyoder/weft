# Rendering

The current plan for `engine-render`: where it is, where it's going, and the order of the steps in between. This is a living doc, so edit it as the plan changes. The *why* behind the architecture choice is [ADR-0022](../decisions/0022-clustered-forward-rendering.md).

## Where it is today

A single-pass **forward renderer** on `wgpu`, restricted to `Backends::VULKAN` ([ADR-0004](../decisions/0004-headless-rendering-backend.md)):

- **Passes:** shadow-map passes (one directional caster, 2048², fixed ±26-unit orthographic volume centered on the camera target; then one pass per local shadow view, [ADR-0051](../decisions/0051-shadows-from-spot-and-point-lights.md)), then a multisampled main pass that draws static meshes and skinned meshes (GPU skinning, [ADR-0015](../decisions/0015-animation-data-pipeline.md)) and finally the sky, if the scene sets an environment map ([ADR-0025](../decisions/0025-hdr-environment-maps-and-skybox.md)), with the sun drawn into it as a disc at the shadow-casting light ([ADR-0042](../decisions/0042-sun-disc-at-the-directional-light.md)), and resolves at its end, then the tone-map pass, then an alpha-blended screen-space text/UI pass ([ADR-0014](../decisions/0014-text-rendering-and-minimal-ui.md)).
- **Shading:** a metallic-roughness Cook-Torrance BRDF with base-color, metallic-roughness, and normal-map textures ([ADR-0019](../decisions/0019-pbr-lighting-and-shadows.md)), all sampled through one per-material UV scale, rotation and offset so they can tile ([ADR-0028](../decisions/0028-material-uv-transform.md), [ADR-0049](../decisions/0049-texture-transform-rotation-and-double-sided-materials.md)), plus emission: `Material.emissive` HDR radiance, optionally masked by an sRGB `emissive_texture`, added to the lit result before tone mapping ([ADR-0037](../decisions/0037-emissive-materials.md)), and an occlusion map (glTF's, R channel, often the metallic-roughness texture itself) that darkens image-based lighting only, diffuse by the map and specular by Lagarde's specular occlusion ([ADR-0043](../decisions/0043-occlusion-maps-and-specular-occlusion.md)). Up to 1024 directional, point and spot lights in a storage buffer, every one shaded per fragment ([ADR-0030](../decisions/0030-storage-buffer-light-list.md)); a spot is glTF's cone, its direction (like a directional light's) in its entity's frame so it turns with a prefab ([ADR-0050](../decisions/0050-spot-lights.md)), plus image-based lighting: split-sum specular from a CPU-prefiltered cubemap with a BRDF LUT, and SH irradiance, from the environment map or, without one, from the sky/ground gradient ([ADR-0031](../decisions/0031-cpu-prefiltered-image-based-lighting.md)). A map with no ground in it can have a lit ground stand in below its horizon ([ADR-0045](../decisions/0045-ground-occluded-lower-hemisphere.md)). The static and skinned shaders share one fragment stage (`pbr_fragment.wgsl`).
- **Output:** the 3D passes render into an `Rgba16Float` HDR target. A fullscreen tone-map pass (AgX by default, ACES or none selectable) applies the camera's exposure and writes the output format (`Rgba8UnormSrgb` offscreen, the surface format in a window). UI draws after that, untone-mapped ([ADR-0024](../decisions/0024-hdr-target-and-tone-mapping.md)). Textures carry full mip chains, sampled trilinear + 16× anisotropic ([ADR-0026](../decisions/0026-cpu-mip-chains-and-anisotropic-sampling.md)).
- **Anti-aliasing:** MSAA on the main pass, `Camera.msaa` samples (default 4, `1` = off). Color and depth are multisampled, and the color resolves into the single-sample HDR texture before tone mapping. A count the adapter can't do is `RENDER_MSAA_UNSUPPORTED`, never a fallback ([ADR-0032](../decisions/0032-msaa-on-the-hdr-target.md)). The main-pass pipelines and frame targets are cached per sample count.
- **Alpha:** `Material.alpha_mode` is glTF's ([ADR-0048](../decisions/0048-alpha-modes-cutout-and-a-blend-stand-in.md)). `"mask"` is a cutout in both passes, antialiased under MSAA by a shader-written sample mask, with coverage-preserving mips. `"blend"` has no sorted blending yet: it's drawn opaque, as the surface blended over black. Each mode is its own fragment entry point (`fs_main`, `fs_main_mask`, `fs_main_blend`) around one shared `shade()`.
- **Sides:** back faces are culled in both passes unless `Material.double_sided` (glTF's `doubleSided`, [ADR-0049](../decisions/0049-texture-transform-rotation-and-double-sided-materials.md)) is set. A double-sided material draws with no culling in both passes, and its back faces are lit with the shading and geometric normals reversed.
- **Shadows:** one directional caster's 2048² map, sampled with a fixed 3×3 grid of bilinear comparison taps (PCF, a ~4-texel penumbra) and biased by a fixed depth offset plus a 1.5-texel normal offset; fragments outside the shadow volume are unshadowed ([ADR-0033](../decisions/0033-fixed-kernel-pcf-soft-shadows.md)).
  Spot and point lights cast too ([ADR-0051](../decisions/0051-shadows-from-spot-and-point-lights.md)): perspective views in one 512² depth texture array, a spot up to 60° one view, a wider spot the cube faces its cone reaches, a point light six, at most 32 views a scene (`RENDER_SHADOW_BUDGET_EXCEEDED`). Same PCF kernel, biases in texels at the receiver's depth. A mesh with `MeshRef.casts_shadow = false` is in no shadow view.
  A cutout draws into every shadow view through `shadow_cutout_shader.wgsl`, which discards texels under the cutoff; everything else stays depth-only. Each shadow view draws only the casters whose bounding spheres reach its frustum (and a spot's cone).
- **Draw submission:** one draw call per drawable, with no culling or instancing. Per-frame uniform buffers and bind groups are pooled per entity.
- **Bind groups (at wgpu's default limit of 4):**
  - Static pipeline: `0` per-object uniforms (view-proj, model, material factors incl. occlusion strength, camera, UV transform, emissive), `1` material textures + sampler (base color, sampler, metallic-roughness, normal, emissive, occlusion), `2` lighting.
  - Skinned pipeline: the same groups, plus `2` joint palette, with lighting moved to `3`. The skinned path has no free group left, so new per-frame resources have to go *inside* an existing group.
  - The lighting group: `0` lighting uniforms (shadow matrix, light count, shadow-caster index, shadow texel size, IBL intensity/rotation, irradiance SH, the ground's radiance and lobe table), `1` shadow map, `2` comparison sampler, `3` light list (read-only storage, [ADR-0030](../decisions/0030-storage-buffer-light-list.md)), `4` prefiltered specular cube, `5` BRDF LUT, `6` IBL sampler ([ADR-0031](../decisions/0031-cpu-prefiltered-image-based-lighting.md)), `7` `map_b`'s specular cube ([ADR-0040](../decisions/0040-environment-map-crossfade.md)), `8` local shadow maps (depth array), `9` their views' matrices (read-only storage, [ADR-0051](../decisions/0051-shadows-from-spot-and-point-lights.md)). The group is rebuilt only when the local shadow array grows.

The same `RenderContext::draw()` path serves offscreen PNG export (`engine render`) and the live window (`engine play`). Golden-image tests compare within a tolerance. Bit-identical pixels are a same-machine, same-driver property only.

## Where it's going

**Clustered forward + HDR + image-based lighting.** This is roughly the feature level of a modern high-quality forward renderer. It's still forward shading, so MSAA, transparency, and arbitrary materials keep working through the same path. Clustering is what lets it scale to hundreds of lights.

The target frame, in order:

1. **Compute: cluster light culling.** Bin the frame's lights into a view-space froxel grid.
2. **Shadow passes.** Cascaded shadow maps for the sun, plus atlas/cubemap shadows for selected local lights.
3. **Depth pre-pass** (optional, once overdraw shows up). Also feeds SSAO later.
4. **Main forward pass** into an **HDR, multisampled** target (`Rgba16Float`). Each pixel loops over its cluster's lights, then adds IBL (irradiance + prefiltered specular + BRDF LUT). The sky is drawn from the environment map.
5. **Transparent pass.** Back-to-front alpha blending, same lighting path. Until it exists, `"blend"` materials draw in the main pass as the surface over black ([ADR-0048](../decisions/0048-alpha-modes-cutout-and-a-blend-stand-in.md)), the result this pass will give with nothing lit behind them.
6. **Resolve + post-processing.** MSAA resolve, then bloom, tone mapping (with exposure), and color grading, into the output format.
7. **UI/text overlay** in the output's color space, after tone mapping, so UI colors stay exact.

**Bind-group restructuring.** Deferred from the light-list step to instancing, since IBL fits in the lighting group's free bindings ([ADR-0030](../decisions/0030-storage-buffer-light-list.md)). The target layout:
- **Group 0, per frame:** camera, light storage buffer, cluster data, shadow maps, environment maps, BRDF LUT, samplers.
- **Group 1, per material:** textures + factors.
- **Group 2, per draw:** object/instance data, eventually a storage buffer indexed by instance ID, which is also what instancing needs.
- **Group 3, skinned only:** joint palette.

## Steps, in order

The step numbers match the anchors [`ROADMAP.md`](../../ROADMAP.md) links to.

### 1. HDR pipeline — done

Done in [Phase 20](../history.md#phase-20--hdr-render-target--tone-mapping--done-2026-12-01) ([ADR-0024](../decisions/0024-hdr-target-and-tone-mapping.md)). Exposure ended up on `Camera` rather than `[environment]`, since it belongs to the view, not the lighting. Later passes (bloom, color grading) go between the main pass's MSAA resolve and the tone-map pass.

### 2. Texture quality

- **Mipmaps:** done ([ADR-0026](../decisions/0026-cpu-mip-chains-and-anisotropic-sampling.md)). Chains are built on the CPU at upload with a box filter that knows what the texels mean (sRGB in linear light, normals renormalized, RGB9E5 for environment maps). Move generation to import time when KTX2/BC7 arrives. Possible follow-ups: a sharper filter than a box, and Toksvig-style roughness from normal-map variance.
- **UV transform:** done ([ADR-0028](../decisions/0028-material-uv-transform.md), [ADR-0049](../decisions/0049-texture-transform-rotation-and-double-sided-materials.md)). `Material.uv_scale`/`uv_rotation`/`uv_offset`, one transform for all of a material's maps, `rotate(uv * scale, rotation) + offset` in the vertex shader. That is `KHR_texture_transform`, which import maps onto it when a material's textures share one transform (a structured error otherwise). A rotation turns the normal map's tangent frame too, in `shade()`. Unrotated materials (cos/sin exactly `[1, 0]` in the uniforms) skip both rotation steps. Per-texture transforms and triplanar/world-space UVs are deliberately left for when something needs them.
- **MSAA:** done ([ADR-0032](../decisions/0032-msaa-on-the-hdr-target.md)). `Camera.msaa`, default 4, the one multisampled count every adapter supports for `Rgba16Float` + `Depth32Float`. The hardware resolve runs before tone mapping. The UI pass and the glyph atlas stay single-sample. Next, if content shows it: a tone-map-weighted (Karis) resolve for very bright edges, read per sample in the tone-map pass, and a fixed-function alpha-to-coverage was passed over for a shader-computed sample mask (see Alpha below).

### 3. Image-based lighting

- **Done first:** HDR environment import and the skybox ([ADR-0025](../decisions/0025-hdr-environment-maps-and-skybox.md)). `.hdr`/`.exr` import as `RGB9E5`, `[environment]` has `map`/`map_intensity`/`map_rotation`, and the sky samples the equirect directly at the far plane.
- **Done:** image-based lighting ([ADR-0031](../decisions/0031-cpu-prefiltered-image-based-lighting.md)). Prefiltered on the CPU whenever the environment changes, for driver-independent bytes: order-2 SH irradiance in the lighting uniform, a 128² × 6-mip `RGB9E5` GGX-prefiltered cube (64 filtered-importance samples per texel), and a 64² `Rg16Float` BRDF LUT. The shader uses roughness-aware Fresnel with multiple-scattering compensation, plus horizon fading for normal maps. `map_intensity` scales the lighting with the sky, and `map_lighting_clamp` (default 16) cuts the sun out of the lighting, leaving it to the shadow-casting `Light`. Scenes without a map light from the sky/ground gradient, whose SH and prefiltered mips are exact closed forms.
- **Done:** crossfading between two environment maps ([ADR-0040](../decisions/0040-environment-map-crossfade.md)), for a time of day. See [Environment-map crossfade](#environment-map-crossfade) below.
- **Done:** the sun disc ([ADR-0042](../decisions/0042-sun-disc-at-the-directional-light.md)). See [Sun disc](#sun-disc) below.
- **Done:** occlusion maps and specular occlusion ([ADR-0043](../decisions/0043-occlusion-maps-and-specular-occlusion.md)). See [Occlusion](#occlusion) below.
- **Done:** a ground for maps with none in them ([ADR-0045](../decisions/0045-ground-occluded-lower-hemisphere.md)). See [Ground](#ground) below.
- Consider switching the sky to sample the cubemap, which would also allow a blurred background via a roughness mip.
- Later: local reflection probes, and screen-space reflections for content the environment map can't capture.

### 4. Clustered lighting

- **Done first:** the storage-buffer light list ([ADR-0030](../decisions/0030-storage-buffer-light-list.md)). `GpuLight` moved from a fixed `array<GpuLight, 4>` uniform into a read-only storage buffer at binding 3 of the lighting group, allocated once at `MAX_LIGHTS` = 1024 (64 KiB since spot lights made `GpuLight` four `vec4`s). Past that, `RENDER_TOO_MANY_LIGHTS` still fails loudly; revisit the cap when clustering changes the cost model.
- **Done: spot lights** ([ADR-0050](../decisions/0050-spot-lights.md)), ahead of clustering because the alley needed them (*alley P6*). `type = "spot"` with `direction`, `range`, `inner_cone_degrees` and `outer_cone_degrees` (half-angles, glTF's defaults 0 and 45). The shader multiplies the point falloff by glTF's `clamp(cos θ · scale + offset, 0, 1)²`, with scale and offset precomputed on the CPU; intensity is on-axis, in a point light's units. `GpuLight` is `[pos, kind] [color, intensity] [range, cone scale, cone offset, shadow slot] [spot dir, cube-face mask]` (the last two floats since [ADR-0051](../decisions/0051-shadows-from-spot-and-point-lights.md)). Every light's values are checked (`RENDER_INVALID_LIGHT`), and `Light` tables reject unknown or misplaced keys.
- **Then clustering:** a compute pass builds a froxel grid (for example 16×9×24, with exponential depth slices), plus a per-cluster light-index list. The fragment shader finds its cluster from screen position and view depth. Spots bin by their cone, not their range sphere.
- Lavapipe supports compute, so this stays headless-testable. Add a CLI-visible debug view (a light-count heatmap via `engine render`) so the binning can be checked without eyeballing lighting.

### 5. Shadows

- **Done:** PCF filtering ([ADR-0033](../decisions/0033-fixed-kernel-pcf-soft-shadows.md)). A 3×3 grid of hardware-bilinear comparison taps, one texel apart: fixed offsets, so no noise and nothing driver-dependent beyond bilinear precision. A normal offset of 1.5 texels × sin θ keeps the wider kernel acne-free down to a 5° sun. The radius isn't configurable. A physically sized, per-light softness is PCSS, after cascades.
- Then cascaded shadow maps for the directional light, fitted to the view frustum. This replaces the fixed `SHADOW_ORTHO_HALF_EXTENT` volume.
- **Done:** shadows from spot and point lights, and a per-mesh opt-out ([ADR-0051](../decisions/0051-shadows-from-spot-and-point-lights.md), *alley P7*). See [Local light shadows](#local-light-shadows) below.

#### Local light shadows

- **Done** ([ADR-0051](../decisions/0051-shadows-from-spot-and-point-lights.md)). Every shadow view of a spot or point light is a 512² layer of one `Depth32Float` 2D array (lighting binding 8), its matrix and biases in a storage buffer (binding 9). A spot whose `outer_cone_degrees` is at most 60 has one square perspective view down its axis; a wider spot has a 90° view for each cube face its cone reaches (its axis within outer + 54.7° of the face's), and a point light all six. Each view is 5 texels wider than it's used, so the PCF kernel stays inside a face at its seam.
- `GpuLight.range.w` is the light's first view plus 1 (0: no shadow), `spot_dir.w` its face mask (0: one view). The shader picks a cube face by the receiver direction's major axis, the layer by counting the mask's bits below it, then runs the sun's 3×3 PCF.
- **Biases** scale with the texel at the receiver's depth (`depth × 2·tan(half-angle) / 512`): a normal offset of 2.5 texels × sin θ and a depth bias of 1.5 texels along the receiver's ray toward the light. Acne-free on floors and walls down to a 5° graze; an inside corner gets a one-pixel contact line, as with the sun.
- **Budget:** at most one directional caster, and 32 local views a scene (`RENDER_SHADOW_BUDGET_EXCEEDED`, listing every local caster's views). The array grows to the most views seen, a power of two; 32 MiB at the budget.
- **Culling:** every shadow view, the sun's included, draws only the casters whose bounding sphere (the mesh's AABB through its model matrix) reaches its frustum, and for a spot its cone. Skinned meshes are always drawn. In the alley (26 views) that's 1 340 draws a frame instead of 12 474.
- **`MeshRef.casts_shadow = false`** takes a mesh out of every shadow view: a lamp's glass and bulb, which surround its light.
- **Later:** per-light resolution in an atlas, contact-hardening for sized sources (lantern frames, *alley P28*), caching a static light's views across frames, a distance-based switch-off past the budget, and the cascades sharing the array.

### 6. Post-processing and the rest

Bloom, color grading, SSAO/GTAO (wants the depth pre-pass), TAA (wants motion vectors), particles, decals, volumetric fog, and GI beyond IBL. Order these by what the vertical slice exposes first. The [roadmap's rendering backlog](../../ROADMAP.md#rendering-backlog) has the list.

Campsite M3 (a fire at dusk) pulls three of these forward, in this order, and then a crossfade of the sky to dusk:

#### Emissive and bloom

- **Emissive first:** done ([ADR-0037](../decisions/0037-emissive-materials.md)). `Material.emissive` is linear radiance added after lighting, unaffected by lights, shadows or IBL, and allowed to exceed 1 so it carries real HDR energy into bloom and tone mapping. An optional `emissive_texture` (sRGB) multiplies it, and glTF import maps `emissiveFactor`, `emissiveTexture` and `KHR_materials_emissive_strength` onto the two. The factor rides in the per-object uniforms with the other material factors, so a system can animate it per tick. The texture takes a slot in the material group (group `1`), not a new group, since the skinned pipeline has none left.
- **Then bloom:** done ([ADR-0038](../decisions/0038-energy-conserving-bloom.md)). Between the MSAA resolve and the tone map, a mip chain of the resolved HDR image (level 0 at half size): Jimenez's 13-tap downsample, Karis-averaged on the first step so fireflies don't flicker, then 3×3 tent upsamples added back level by level, and a last tent to full size in the tone-map pass. `Camera.bloom` (`[0, 1]`, default 0) mixes the averaged blur into the frame, energy-conserving and with no threshold: the blur replaces that fraction of each pixel, so only what's far brighter than its surroundings visibly spreads. At 0 the passes are skipped and the output is byte-identical to before. The chain's depth scales with the frame (its last level is 4–7 texels on the short side, up to 8 levels), so the glow covers the same fraction of a 256² golden and a 1280×720 window, and a 1×1 frame still gets a valid one-level chain. It works on whatever is bright, not on a separate emissive buffer. Fixed taps and no randomness; radv and lavapipe agree within 2 levels.

#### Particles

- **Additive billboards first:** done ([ADR-0039](../decisions/0039-additive-particles-as-a-function-of-age.md)). A `ParticleEmitter` component on an entity with a `Transform`: `rate`, `lifetime` (with per-particle jitter), a spawn `shape` (point, horizontal disc or ball, with `radius`), `velocity` plus a per-axis random spread, constant `acceleration`, HDR `color_start`→`color_end` and `size_start`→`size_end` over life, an optional sRGB sprite (a soft round falloff without one), and a `seed`. Particles aren't entities and aren't simulated: particle `i` is born at `i / rate` with its randomness hashed from `(seed, i)`, and its state is a closed-form function of its age, so the renderer evaluates every live one on the CPU each frame from the component alone. A frame is reproducible from `(seed, ticks)`, and `inspect` shows the emitter, not its particles.
- **The run clock is a field a game drives.** `age` is seconds since the run began, advanced by the `particles` system; `emitting` is the switch. Switching off pins `stopped_at` and lets the live particles finish; switching on starts a fresh run at age 0, so a fire lit at runtime begins from nothing. An authored `age` pre-warms on purpose.
- They're drawn last in the main pass, after the opaque meshes and the sky, into the same multisampled HDR target: depth-tested per sample against the scene, no depth write, `One + One` additive, so no sorting is needed and their radiance feeds bloom and tone mapping. That fits fire and sparks. A scene's emitters may have at most 65 536 particles alive at once (`floor(rate × lifetime) + 1` each), or rendering fails with `RENDER_TOO_MANY_PARTICLES`.
- **Later:** sorted alpha-blended particles (smoke), lit particles, soft-particle depth fade (billboards crossing a surface show a hard edge today), particles that interact with the world (which a closed-form function of age can't express), and GPU evaluation once counts call for it. Sorted blending shares its ordering with the transparency item.

#### Environment-map crossfade

- **Done** ([ADR-0040](../decisions/0040-environment-map-crossfade.md)): `[environment]` takes a second map, `map_b`, with its own `map_b_intensity`, `map_b_rotation` and `map_b_lighting_clamp`, and `map_blend` (0 = only `map`, 1 = only `map_b`). The sky, the SH irradiance and the prefiltered specular all fade together. Settings are per map because two photographs' suns sit at different azimuths and exposures. A game system ramps the blend by writing the `EnvironmentSettings` resource, which every render path re-reads each frame.
- Both maps stay resident: a second specular cube (lighting binding 7, always allocated, about 0.5 MB) and SH set in the lighting uniform, and a second sky equirect (sky binding 3, about 11 MB for a 2K map while `map_b` is set). The shaders mix the two lookups by `intensity × weight`, so the blend is a uniform. Each slot is prefiltered only when its own map or clamp changes, and `map_b` is prefiltered as soon as it's set, so ramping never stalls a frame. At blend 0 the second map sits behind a uniform branch, and the output is byte-identical to one map.
- **Later:** more than two maps at once (a cube array, with the bind-group restructure), a cache of prefiltered results so a long cycle can swap pairs without re-prefiltering, and a Lua-side environment API.

#### Sun disc

Campsite M4's first blocker (P36): mid-crossfade, both maps' clipped suns showed, and neither was where the light was.

- **Done** ([ADR-0042](../decisions/0042-sun-disc-at-the-directional-light.md)). The sun on screen is a disc drawn by the sky shader at the shadow-casting directional `Light`'s direction, re-read every frame. `[environment] sun_disc_size` (angular diameter, default 0.53°, 0 = none) and `sun_disc_intensity` (default 1). Its radiance is the light's `color × intensity` over the disc's solid angle, so it delivers the light's own irradiance in the light's color. It has solar limb darkening, an edge antialiased over one pixel, and a sub-pixel disc is drawn a pixel wide with its energy kept. It's capped hue-preserving at 60 000 for `Rgba16Float`, and drawn only with a `map`, since that's what draws the sky.
- **Each map's own sun leaves the visible sky** (`sun.rs`, on the CPU at upload, cached by hash and clamp). Texels above the map's lighting clamp are clamped, as for lighting. Around a sun higher than the aureole radius, the symmetric glow is then scaled down to the surrounding sky by a measured radial profile (per-ring median above the horizon, non-increasing), eased out to nothing at `min(20°, the sun's elevation)`. A sun on the horizon is only clamped, so a sunset's glow stays. A clamp above the sun keeps it. Lighting keeps the plain clamp, so IBL is unchanged.
- **Later:** the disc in reflections (with probes or SSR), a disc without a map (procedural sky), the photograph's measured aureole redrawn around the light, and a per-map removal radius if a map needs one.

#### Occlusion

Campsite M4's second blocker (P15): the glossy scanned props reflected the sky everywhere, their crevices included.

- **Done** ([ADR-0043](../decisions/0043-occlusion-maps-and-specular-occlusion.md)). `Material.occlusion_texture` (glTF's `occlusionTexture`, linear, R channel) and `occlusion_strength` (`[0, 1]`, default 1). Occlusion applies to image-based lighting only, never to direct light (glTF): `ao = 1 + strength × (R − 1)` multiplies the diffuse and multiple-scattering terms, and the single-scattering reflection is multiplied by Lagarde's specular occlusion, `saturate((n·v + ao)^exp2(−16α − 1) − 1 + ao)`, which follows `ao` for rough surfaces and lets glossy reflections at grazing angles escape a shallow cavity.
- The texture is binding 5 of the material group. A texture that is also the material's metallic-roughness texture (an ORM/ARM map, Poly Haven's packing) is bound to both slots from one upload. The effective strength rides in `material.w` of the per-object uniforms, 0 without a texture, and the shader skips occlusion behind a uniform branch at 0, so a material without a map renders byte-identically to before.
- glTF import reads `occlusionTexture` and its `strength`. It doesn't infer occlusion from a metallic-roughness texture's R channel, which glTF leaves unused: Poly Haven's glTFs don't reference their ARM map as occlusion, so the campsite names it by hand.
- **Not done here:** nothing darkens a shadowed face's sky reflection beyond its own map. Fading IBL by the sun's shadow was rejected as non-physical (see the ADR). Sky visibility from the scene's geometry is SSAO/GTAO's job (backlog); the sky-blue light from below that ground-free maps give is P37's.

#### Ground

Campsite M4's third blocker (P37): the campsite's "puresky" HDRIs have no ground, so their bright blue lower half lit the props' shadowed sides from below, about 40% of a vertical face's light.

- **Done** ([ADR-0045](../decisions/0045-ground-occluded-lower-hemisphere.md)). `[environment] ground_albedo` (linear RGB in `[0, 1]`, unset by default, map-only) stands a uniform, lit ground in for every map below the horizon, in the lighting only. Its radiance is `albedo × (E_sun + E_sky) / π`: every directional `Light`'s irradiance on an open horizontal plane, unshadowed, plus the maps' upper-half irradiance (`ibl::Ibl::sky_up`, exact, on the clamped map), weighted by each map's intensity and `map_blend` as the shader weights them. `draw()` re-derives it every frame, so it follows a day cycle's sun and crossfade with no game code.
- **Prefilter:** with a ground, each slot is prefiltered with the texels below the horizon zeroed. The slot's source key carries a `ground` flag, so only switching the ground on or off re-prefilters, and albedo, sun and blend changes are uniforms.
- **Shader:** after the crossfade, behind a uniform `ground.w > 0` branch, the ground adds `(1 − n.y) / 2` of its radiance to the diffuse (the exact plane-horizon share) and `lobe(y, lod)` of it to the specular. The lobe is `ibl::ground_lobe()`: the share of each prefiltered level's lobe below the horizon, measured once per process through the same equirect → cube → GGX path (6 levels × 64 entries at `y = sign(s)·s²`, in the lighting uniform), interpolated like the cube's trilinear lookup. Sky plus ground is seamless to within 4% at every level. Occlusion, specular occlusion and horizon fading apply to it as to the sky.
- **The visible sky is unchanged**: the sky pass still draws the map's lower half, which a scene's ground geometry normally hides.
- **Later:** drawing the ground in the sky too, for scenes that show below the horizon; occluded ground (canopy, canyon) and terrain-varying ground, via probes or GI; blending a map's own photographed ground with the albedo term.

#### Alpha

Alley M1's first blocker (P5): the window glass was a pale, milky sheet, the aircon grille solid.

- **Done** ([ADR-0048](../decisions/0048-alpha-modes-cutout-and-a-blend-stand-in.md)). `Material.alpha_mode` (`"opaque"`, `"mask"`, `"blend"`), `alpha` (the base color factor's alpha) and `alpha_cutoff` (default 0.5), glTF's, both `[0, 1]`. Alpha is the base color texture's alpha times `alpha`; opaque ignores it. The factor and cutoff ride in `color.w` and `emissive.w` of the per-object uniforms, the main pass's sample count in `camera_pos.w`.
- **Mask:** `fs_main_mask` writes `@builtin(sample_mask)` from Castaño's sharpened coverage, `(alpha − cutoff) / fwidth(alpha) + 0.5` rounded to whole samples, and is glTF's `alpha >= cutoff` with one sample or a constant alpha. Not the hardware's alpha-to-coverage, whose dither differs between drivers. The shadow pass's cutout pipeline discards under the cutoff. The base color's mips are rescaled per level to keep level 0's coverage at the cutoff (`mipmap::preserve_alpha_coverage`), and the cutoff is part of the texture cache key.
- **Blend (stand-in):** `fs_main_blend` multiplies the whole shaded color (diffuse, reflections, emission) by alpha and writes depth: straight blending over black. It casts shadows as an opaque surface does. Glass reads as dark glass; what's behind it doesn't show.
- **Import:** `alphaMode`, `alphaCutoff` and the factor's alpha land in the fragment for non-opaque materials only. Poly Haven's glTFs lose their alpha maps on export; `tools/asset-fetch/polyhaven.py` restores them into `<id>.alpha.gltf`.
- **Two-sided:** done ([ADR-0049](../decisions/0049-texture-transform-rotation-and-double-sided-materials.md)). A `double_sided` cutout is seen, and casts its shadow, from either side. Its main-pass pipelines (`cull_mode: None`, per alpha mode and skinning) are built on first use; the shadow pass's eight pipelines (sidedness × cutout × skinning) are built up front.
- **Later:** sorted blending (the transparent pass above), `KHR_materials_transmission`, stochastic transparency once TAA exists.

## Constraints to keep in mind

- **Headless first.** Every feature must render through `engine render` on lavapipe, with a golden image. A feature that only works in a window isn't done.
- **Determinism.** The simulation stays deterministic. Rendering is pure output, but anything that feeds back into the simulation (none planned) would need care. Temporal effects (TAA) must still produce stable output for a fixed seed and tick count in `engine render`.
- **The scene format stays text.** New rendering settings are scene-authorable TOML tables or components, like `[environment]` and `Light` today.
