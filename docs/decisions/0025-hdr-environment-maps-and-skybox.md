# ADR-0025: HDR environment maps stored as RGB9E5, drawn as an equirect skybox

- **Status**: accepted
- **Date**: 2026-12-01

## Context

Every imported image was decoded and re-encoded as 8-bit PNG ([ADR-0005](0005-asset-pipeline.md) decision 3). That can't hold an environment map: an HDRI's sky sits around 1–5 and its sun at 10⁴ or more, and IBL needs that range. The renderer also had nothing behind geometry but a flat clear color. This step gets HDR skies in and drawn. Image-based lighting from them is a later roadmap item ([rendering design](../design/rendering.md#3-image-based-lighting)).

## Decision

- **`engine import` routes `.hdr` and `.exr` to a new environment-map importer.** The `image` crate gains its `hdr` and `exr` features (`exr` is pure Rust; its `rayon` feature stays off). LDR formats still go through the PNG texture path.
- **Stored format: a small `WEFTENV1` blob**, a magic header plus width and height plus one little-endian `u32` per texel, packed as **`RGB9E5`** (shared exponent). It's the exact layout of `wgpu::TextureFormat::Rgb9e5Ufloat`, which is sampleable and filterable in WebGPU core, so the renderer uploads the payload with no conversion. The encoder takes the exponent from the float's bits instead of `log2`, so the same input gives the same bytes (and hash) on every platform.
- **Maps over 8192 in either dimension are rejected at import** (`ASSET_ENVIRONMENT_MAP_ERROR`), matching wgpu's default `max_texture_dimension_2d`, instead of failing later on upload.
- **Scene surface: `[environment]` gains `map` (hash), `map_intensity` (linear multiplier, default 1), and `map_rotation` (degrees around +Y, counter-clockwise seen from above).** The hemisphere `sky_color`/`ground_color` ambient is unchanged and still lights surfaces. `[environment]` now denies unknown keys, so a misspelled `mapp` fails as `SCENE_PARSE_ERROR` instead of silently doing nothing.
- **The sky samples the equirect directly.** A fullscreen triangle at the far plane is drawn last in the main pass, with depth test `LessEqual` and no depth write, so it only fills pixels geometry left uncovered. Its ray comes from the inverse of `projection * view` with the view's translation removed. Sampling uses explicit LOD 0, since implicit derivatives jump at the u = 0/1 seam (and there are no mips yet).
- **Equirect convention: Blender / three.js.** The image's horizontal center faces +X, +Z is three quarters across, and the top row is +Y. This is the mapping Blender's world texture uses (after the Z-up to Y-up conversion glTF export applies), so an HDRI should face the same way it does in Blender with `map_rotation = 0`.
- A texture's hash used as `map` fails loudly (`RENDER_ASSET_ERROR`, "not an environment map"), and so does a negative or non-finite intensity or rotation (`RENDER_INVALID_ENVIRONMENT`).

## Alternatives considered

- **`Rgba16Float` storage.** Simpler to reason about, with 10 mantissa bits per channel, but twice the size (a 4K HDRI is 64 MB instead of 32 MB). RGB9E5 loses some precision in a channel much darker than the brightest one, which doesn't matter for sky radiance, and it's what many engines use for environment data.
- **KTX2 / BC6H.** The right long-term answer for size, but it needs an encoder and a container format. That belongs with the GPU-compressed textures item in the assets backlog.
- **Store the original `.hdr`/`.exr` bytes and decode at render time.** It would keep the source format, but every render would pay for the decode, and the renderer would need the decoders. Normalizing at import is what the rest of the pipeline already does.
- **Convert to a cubemap now.** IBL needs a cubemap (and prefiltered mips), but the sky alone doesn't, and building it with the IBL step keeps this change small. Direct equirect sampling has slight pole pinching, which can't be seen at sky resolutions.
- **Draw the sky first, then geometry over it.** Simpler depth state, but it shades every pixel twice. Drawing it last costs one depth compare per covered pixel.

## Consequences

- Scenes can have a real sky, and the CC0 HDRI path (Poly Haven) is unblocked for the vertical slice.
- The sky doesn't light anything yet. Surfaces still use the hemisphere ambient, so a scene's `sky_color`/`ground_color` should be hand-matched to its map until IBL lands.
- The IBL step will build its cubemap from this same uploaded texture, so the format and the scene keys carry forward. `map_intensity` should then scale the IBL contribution too.
- There's a new asset kind and blob format, decoded by `engine_assets::environment_map::decode`.

## Revisit when

- IBL lands. Revisit whether the sky should sample the converted cubemap instead (needed if the sky ever wants blur, via a roughness-mip LOD).
- Environment maps need mips (for a blurred background, or once sky texels are minified), or file sizes become a problem. That's the point to move to KTX2/BC6H.
- Content needs an HDRI larger than 8192 wide. Request a higher device limit where the adapter allows it.
