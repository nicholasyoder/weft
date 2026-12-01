# ADR-0030: Lights in a fixed-capacity storage buffer, inside the existing lighting bind group

- **Status**: accepted
- **Date**: 2026-12-01

## Context

Since [ADR-0019](0019-pbr-lighting-and-shadows.md), every light in a scene lived in one uniform struct: `array<GpuLight, 4>` followed by the shadow matrix, the light count, the shadow-caster index, and the hemisphere ambient colors. A fifth `Light` was `RENDER_TOO_MANY_LIGHTS`. The cap was a stopgap. Realistic scenes need many more lights ([ADR-0022](0022-clustered-forward-rendering.md)), and the [rendering plan](../design/rendering.md#4-clustered-lighting) makes a storage-buffer light list the first step of clustered lighting and a prerequisite of image-based lighting.

The real constraint is bind groups. wgpu's default `max_bind_groups` is 4, and the skinned pipeline already uses all of them: `0` per-draw uniforms, `1` material textures, `2` joint palette, `3` lighting (lights uniform, shadow map, shadow comparison sampler). IBL needs three more textures (irradiance, prefiltered specular, BRDF LUT) and a filtering sampler, and they have to go somewhere both the static and skinned pipelines can reach. Growing the uniform array instead isn't an option either: downlevel adapters only guarantee a 16 KiB uniform binding.

Shadows are chosen per light: at most one `Light` sets `casts_shadow`, it must be directional, and the shader matches it by its index in the light list.

## Decision

- **The light list moves to a read-only storage buffer at binding 3 of the lighting group** (`@group(2)` static, `@group(3)` skinned), declared as a runtime-sized `array<GpuLight>`. `GpuLight` keeps its 48-byte, three-`vec4` layout, so the shading math and light order are unchanged.
- **Binding 0 shrinks to `LightingUniforms`**: shadow matrix, light count, shadow-caster index, ambient colors (112 bytes). The shader loops to `lighting.count` and ignores the rest of the buffer.
- **No new bind group, and no restructuring yet.** The lighting group is now:

  | Binding | Resource |
  |---|---|
  | 0 | `LightingUniforms` (uniform) |
  | 1 | shadow map (`texture_depth_2d`) |
  | 2 | shadow comparison sampler |
  | 3 | light list (`array<GpuLight>`, storage, read-only) |
  | 4+ | **free, for IBL**: irradiance cube, prefiltered specular cube, BRDF LUT, filtering sampler |

  IBL fits inside this group with room to spare. Per fragment stage, at wgpu's default limits (and `Limits::downlevel_defaults()`, which only lowers storage buffers to 4 per stage): sampled textures go from 4 to 7 of 16, samplers from 2 to 3 of 16, storage buffers stay at 1 of 4 (the skinned joint palette is vertex-only), and uniform buffers stay at 2 of 12.
- **The buffer is allocated once, at `MAX_LIGHTS` capacity, and the bind group is still built once.** `MAX_LIGHTS` goes from 4 to 1024: 48 KiB, far inside the 128 MiB storage-binding limit that even downlevel adapters guarantee (checked by a unit test). Each frame writes only the live prefix.
- **The cap stays, with the same stable code.** More than 1024 lights is still `RENDER_TOO_MANY_LIGHTS`, never truncation. The cap is about shading cost, not GPU limits: until clustered culling lands, every fragment loops over every light.
- **Shadows are unchanged.** Still at most one caster (`RENDER_MULTIPLE_SHADOW_CASTERS`), still directional only (`RENDER_UNSUPPORTED_SHADOW_CASTER`), still matched by list index, which can now be anywhere in the list. A scene with no `Light` entities still gets the built-in fallback sun, so the list is never empty.

## Alternatives considered

- **The full per-frame bind-group restructure from the rendering plan** (group 0 per frame with camera, lights, shadows, and environment; group 1 per material; group 2 per draw; group 3 joints). It's the right end state, and instancing will force it, since per-draw data becomes a storage buffer indexed by instance. But it moves every binding in both pipelines and the shadow pass, for no capability IBL needs: the lighting group already reaches both pipelines and has the room. It's deferred to the instancing item.
- **Grow the buffer on demand** (start small, double and rebuild the bind group when a scene outgrows it). That scales past any fixed cap, but it's extra state and a rebuild path for 48 KiB of savings. It's worth it when clustering wants a much larger or uncapped list.
- **No cap at all**, bounded only by `max_storage_buffer_binding_size`. A scene with 100,000 lights would then "work" at a frame per minute. A documented cap that fails loudly is more useful until clustering changes the cost model.
- **A bigger uniform array.** Downlevel adapters guarantee only a 16 KiB uniform binding (about 300 lights), the cap would still be a compile-time WGSL constant, and it doesn't lead toward clustering's per-cluster index lists, which need storage buffers anyway.
- **Put IBL in a fifth bind group by requesting a higher `max_bind_groups`.** Many desktop adapters allow 8, but it raises the minimum hardware for no reason when the lighting group has room.

## Consequences

- Scenes can have up to 1024 lights, and every one contributes. Existing goldens and the campsite render are byte-identical on the same driver.
- IBL adds bindings 4+ to the lighting group in both pipelines. The skinned pipeline still has no free bind group, so anything per frame keeps going into this group until the restructure.
- Fragment shading cost is still linear in the light count. A scene with hundreds of lights is allowed but slow until clustered culling lands.
- The checked-in `render_too_many_lights.toml` fixture is gone. The CLI test generates its 1025-light scene at runtime.

## Revisit when

- Clustered light culling lands. The light list stays a storage buffer, but the cap and the fixed capacity should be revisited against the new cost model (grow on demand, or a much larger cap).
- Frustum culling and instancing land. That's the time to do the full per-frame / per-material / per-draw bind-group restructure.
- The lighting group outgrows the per-stage limits (for example, shadow atlases plus IBL plus reflection probes).
- Shadows from more than one light. `shadow_caster_index` becomes a per-light shadow slot, which belongs in `GpuLight` or a parallel storage buffer.
