# ADR-0037: Emissive materials as one HDR factor, with an optional sRGB mask

- **Status**: accepted
- **Date**: 2026-12-02

## Context

Campsite M3 lights a fire at dusk: ember logs that glow and pulse with the flames, and later bloom around them. Nothing in the engine could make a surface give off light. `Material` had no emissive field, the forward shader's output was only reflected light (direct lights plus image-based lighting), and glTF import dropped `emissiveFactor`, `emissiveTexture` and `KHR_materials_emissive_strength`. The [rendering design](../design/rendering.md#emissive-and-bloom) had already sketched the shape: linear radiance added after lighting, allowed above 1, an optional texture, and the factor in the per-object uniforms so a system can animate it.

Constraints: authorable in the scene text format and visible in `inspect`; bad values fail loudly with a stable code; the default is an exact no-op, so every existing scene and golden renders unchanged; no new bind group, since the skinned pipeline is already at wgpu's default of 4; and it must render through `engine render` on lavapipe with a golden image.

## Decision

- **`Material.emissive: [f32; 3]`**, default `[0, 0, 0]`. Linear RGB radiance, the same quantity the forward pass writes per pixel. It isn't a reflectance, so it may exceed 1: an ember at `[4, 0.9, 0.12]` is brighter than any lit diffuse surface, and that energy reaches exposure and tone mapping (and, later, bloom) instead of being clamped away. It's unaffected by lights, shadows and IBL.
- **`Material.emissive_texture: Option<String>`**, an sRGB texture hash that multiplies `emissive` per-pixel, sampled at the material's transformed UV (ADR-0028) like every other map. Without one, the shared 1×1 white texture is bound, so the shader never branches.
- **Where it goes.** The factor rides in the per-draw `Uniforms` as a new `emissive` vec4, next to the other material factors, so changing it costs a buffer write, not a bind group. The texture is binding `4` of the material group (group `1`), sharing the material sampler. The fragment shader seeds its light sum with `emissive` and adds each light and the IBL term to it, before exposure and tone mapping. Seeding rather than appending a final `+ emissive` is deliberate, see Consequences.
- **Runtime-mutable.** Materials are already re-read from the world every frame and the per-entity uniform buffers are rewritten in place, so a system or Lua script that changes `emissive` changes the next frame. Tests pin it both for a reused `RenderContext` (`engine play`'s path) and through `engine render` at different tick counts.
- **Validation.** Each component must be finite and non-negative, or rendering fails with the existing `RENDER_INVALID_MATERIAL`, naming the entity and the field. Negative emission would subtract light; NaN or infinity would poison tone mapping and bloom. A wrong-length array, a misspelled key, or TOML `nan` are `SCENE_COMPONENT_ERROR` at load, as for the UV fields. An emissive texture hash that isn't in the store is `RENDER_ASSET_ERROR`, like any other texture.
- **glTF import** reads `emissiveFactor`, multiplies it by `KHR_materials_emissive_strength`'s `emissiveStrength` (1 when absent), and stores `emissiveTexture` as an ordinary texture. The fragment gains `emissive = [...]` and `emissive_texture = "..."` lines only for a material that emits, so every non-emissive import's fragment is unchanged. The `gltf` crate's `KHR_materials_emissive_strength` feature is now enabled workspace-wide.

## Alternatives considered

- **A separate `emissive_strength` field, mirroring glTF.** Two numbers that only ever appear as a product, and two places to animate a pulse. One HDR factor is what the shader needs and what an author or a system thinks in. Import folds the strength in, so nothing is lost.
- **Emissive color plus a scalar intensity in physical units (nits, or EV like `Camera.exposure`).** Clearer for lighting artists, but the rest of the engine has no physical light units yet: a `Light`'s `intensity` is a plain multiplier, and the environment's `intensity` too. Radiance in the frame's own units matches those, and a unit system can come later for all of them at once.
- **Adding emission after tone mapping, or clamping it to 1.** Simpler to reason about for "a glowing sign", but it throws away the HDR energy bloom exists to show, and an ember would look the same as a white wall. The design doc already ruled it out.
- **A separate emissive render target for bloom.** Bloom will run on whatever is bright in the resolved HDR image, so a separate buffer would cost a target and a bind slot for nothing. Bright specular highlights should bloom too.
- **Validating at scene load.** The same reasoning as ADR-0028: load only sees serde errors, and the render-time check also catches values written from Rust or Lua.

## Consequences

- Surfaces can glow: embers, lamps, screens, signs. Nothing in the engine casts light *from* an emissive surface; a fire still needs a point `Light` next to its emissive logs (that's the plan for M3).
- Every draw's uniform buffer grows by 16 bytes (192 → 208), and the material bind group has a fifth entry. The glyph atlas bind group, which shares the material layout, fills the new slot with its own atlas view, which the UI shader never reads.
- The `texture_cache` key is now a `MaterialTextures` struct naming every texture slot, instead of a growing tuple. Two materials share a bind group only if all their textures match.
- **Existing goldens are byte-identical, on radv and lavapipe.** The first version appended `+ emissive` after `ambient + direct`. With emission at exactly zero that is the same value in IEEE arithmetic, but it changed how radv fused the final sums into FMAs, moving two pixels of `render_uv_tiling` by one level. Seeding the light accumulator with `emissive` compiles, for zero emission, to the same arithmetic as before; all 13 golden scenes were rendered with the old and new binaries on both drivers and compared byte for byte. The shader comment records why the add sits where it does.
- Under AgX, very bright emission desaturates toward white (the new `render_emissive` golden's ember reads pale orange). That's the tone mapper's intended highlight behavior; bloom is what will make it read as hot.
- Writing this exposed a bug: `engine render`/`weft_render` stepped the native systems but never dispatched Lua scripts, so a script's writes never reached the image. It now dispatches them every tick, like `run`/`inspect`/`mix`/`play`. No golden scene uses scripts.

## Revisit when

- Bloom lands and the ember needs different values to read well; the factor's meaning doesn't change.
- The engine adopts physical light units for `Light` and the environment. Emissive should move to the same units at the same time.
- Something needs emissive surfaces to light their surroundings (area lights or baked GI from emitters).
- A glTF asset uses `KHR_texture_transform` on its emissive texture, or needs a different UV set for it.
