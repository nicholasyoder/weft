# ADR-0028: One per-material UV scale + offset, applied in the vertex shader

- **Status**: accepted
- **Date**: 2026-12-01

## Context

`Material` had no way to repeat a texture. The built-in plane carries one 0..1 UV tile, so the campsite's 40 m ground stretched a 1K scan of about 2 m of forest floor twenty times too far, and it looked blurry and smeared (campsite pain point P2). Walls and any other large surface built from a tiling scan have the same problem. The material sampler already used `AddressMode::Repeat`, so what was missing was a way to get UVs outside 0..1.

Constraints: the field has to be authorable in the scene text format and survive `inspect` round-trips. Bad values must fail loudly with a stable code. The default must be an exact no-op, so every existing scene and golden renders unchanged. And it shouldn't take a bind-group slot: the skinned pipeline has none left (see the [rendering design](../design/rendering.md)).

## Decision

- **`Material` gains `uv_scale: [f32; 2]` (default `[1, 1]`) and `uv_offset: [f32; 2]` (default `[0, 0]`).** The shader samples at `uv * uv_scale + uv_offset`. Offset is applied after scale, so it's measured in tiles of the scaled texture: `0.5` shifts by half a tile at any scale.
- **One transform per material, shared by all of its textures.** Base color, metallic-roughness, and normal maps always stay aligned. The transform is applied once, in the vertex shader, to the interpolated UV (static and skinned pipelines). It rides in the per-draw `Uniforms` as a new `uv_transform` vec4, so no bind group changes.
- **The tangent frame is left alone.** A positive scale doesn't change the direction of increasing u or v, and the shader renormalizes the TBN, so normal maps stay correct under any positive, even non-uniform, scale.
- **Validation:**
  - `uv_scale` must be finite and positive, and `uv_offset` finite. Otherwise rendering fails with the new `RENDER_INVALID_MATERIAL`, naming the entity by its ECS id (scene names aren't visible to the renderer, campsite P8). Zero collapses the texture to one texel, and a negative (mirrored) scale would need the tangent's sign flipped to keep normal maps right. Nothing needs mirroring yet, so it's rejected rather than half-supported.
  - TOML `nan` reaches serde as JSON `null`, so a scene file that spells it fails at load with `SCENE_COMPONENT_ERROR`, like `Camera.exposure`. The render-time check covers worlds built in Rust or written back by scripts.
  - `Material` now has `#[serde(deny_unknown_fields)]`. A misspelled `uv_scael` is a `SCENE_COMPONENT_ERROR` instead of a silently untiled floor. Every scene file in the repo already used only known keys.
- **`Material` implements `Default`** (white, fully rough, untextured, untiled), so Rust code can write `Material { color, ..Default::default() }` and won't break the next time a field is added.

## Alternatives considered

- **Per-texture transforms (glTF's `KHR_texture_transform`).** More flexible: a detail normal map could tile faster than the base color. But nothing needs it, it triples the fields, and a misaligned map is a worse default than an aligned one. glTF import doesn't read the extension today either. It can be added later as optional per-texture overrides on top of this one.
- **A full 2×3 UV matrix (rotation, shear).** Rotation is occasionally handy for breaking up repetition on floors, but it complicates the tangent frame (the tangent has to rotate too) and the authoring format. Scale + offset covers tiling, which is the actual need.
- **World-space or triplanar UVs.** The right answer for terrain and arbitrary-scale props, where the texel density should follow world size rather than mesh UVs. But it's a different shading mode with its own costs (three samples per map, blending), and it belongs with the heightmap terrain item. The built-in plane plus a UV scale is enough for M1's flat ground.
- **Validating at scene load.** The scene loader only sees serde errors, and environment/exposure already validate at render time with `RENDER_INVALID_*` codes. Moving value checks into custom deserializers would be a cross-cutting change, and it still wouldn't catch values set from Rust or Lua. A `RENDER_*` check in `extract_scene` sees every path.
- **Accept negative scale and flip the tangent in the shader.** Two lines of WGSL, but another case to test and a feature nobody has asked for. The check can be relaxed later without breaking any valid scene.

## Consequences

- Large surfaces can tile a scan at its real-world size. The campsite ground now repeats every 2 m (`uv_scale = [20, 20]`), which also shrinks P1's normal-map sheen into fine grain instead of big white blotches.
- Every draw's uniform buffer grows by 16 bytes (176 → 192).
- Visible repetition is now possible. Breaking it up (detail maps, stochastic or triplanar sampling, decals) is future work if a scene shows it.
- Tiling multiplies texture minification, and hard texel edges at mip transitions are where radv and lavapipe disagree most. The tiling golden uses a deliberately smooth procedural texture (`tools/asset-gen/generate_uv_tile.py`) so it stays inside ADR-0026's outlier budget on both drivers. The exact tiling math is pinned by a separate sample-point test instead.
- Adding a key to `Material` in a scene file now requires the field to exist, which is the point. A scene from a newer engine that sets a field this one doesn't know fails loudly instead of rendering wrong.

## Revisit when

- A material needs different tiling per texture (a detail normal map, a tiled base color under an untiled mask). Add optional per-texture overrides.
- Floors show obvious repetition. Consider rotation in the transform, or stochastic/detail-map sampling.
- Heightmap terrain lands. It will want world-space or triplanar UVs, not mesh UVs times a constant.
- Someone needs mirrored tiling. Accept negative scale and flip the tangent's sign in the vertex shader.
- glTF assets that use `KHR_texture_transform` show up in a game.
