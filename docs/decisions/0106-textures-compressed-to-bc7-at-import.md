# ADR-0106: Textures compressed to BC7 at import

- **Status**: accepted
- **Date**: 2026-12-31

## Context

Every texture was on the GPU as RGBA8 with mips, 4 bytes a texel and a third more. The size cap ([ADR-0103](0103-a-texture-size-cap-at-import.md)) took the hiker's seven maps from 157 to 39 MB; the trail's terrain holds ~105 MB (*trail P23*). A GPU samples BC7 blocks as they are, at a quarter of the memory. Making them well is slow, so it belongs at import, and the store must stay reproducible: a texture's hash is its bytes.

## Decision

**`engine import --compress-textures` (`compress_textures` in `weft_import` and in the fetch manifests) stores every texture of a glTF or an image as BC7 with its whole mip chain. Off by default, and without it nothing changes: the same stored bytes, the same pixels.**

### Stored format

`wefttex1`, then a zstd payload like a mesh's ([ADR-0084](0084-meshes-stored-quantized-and-compressed.md)): what the texture holds (a byte: color, data or normal), width and height (`u32`), and every level's 16-byte blocks, largest level first. The levels' sizes follow from the texture's.

- **Mips are made before compression**, by the code the renderer uses on an uncompressed texture (moved into `engine_assets::texture_filter`): color averaged in linear light, normals renormalized, a cutout's coverage kept.
- **What it holds is stored**, because it decides the mips and the format. Color uploads as `Bc7RgbaUnormSrgb`, the others as `Bc7RgbaUnorm`. In a glTF the material's slot says which. A loose image is color unless `--texture-use data|normal` says otherwise. A texture used as something else than it was compressed as fails with `RENDER_TEXTURE_USE_MISMATCH` rather than drawing wrongly.
- **Sides are multiples of 4**, as WebGPU asks of a block-compressed texture. Another size is averaged down to the multiple below, and reported in `resized_textures`. A mip smaller than a block, or not whole blocks, is padded with copies of its edge. A texture under 4 texels on a side is stored as without the option.
- `compressed_textures` in the response lists `{hash, size, use}`.

### Encoder: `rustbcx`

A Rust port of bc7e, at its `veryslow` setting. It has no dependencies, forbids `unsafe`, and does plain IEEE arithmetic without picking code by CPU, so one image gives one set of blocks on any machine and any number of threads. It takes about 1.2 s for a 1,024² texture on 16 threads. The version is pinned exactly (`=0.9.0`): another could change every hash, and tests pin a few. It's a young crate with few users, which the pin, the pinned hashes and its small size make acceptable; the stored format doesn't depend on it.

A normal map's blocks are fitted with the blue channel weighted 1 against red's and green's 4, since a normal near the surface's has little to say in z. That lowers the mean error by about 3%.

| Texture (1,024²) | Error |
|---|---|
| The hiker's color maps | 51.4 dB |
| Hair, with its cutout alpha | 49.2 dB |
| Roughness | 73.3 dB |
| Normals, the body's / the head's | mean 0.84° / 0.62°, 99% within 3.5° / 2.8° |
| Normals, the trail's rockiest layer (not used compressed) | mean 2.7° |

### Upload

The renderer asks for `TEXTURE_COMPRESSION_BC` where the adapter offers it (an RTX 5000 and lavapipe both do) and uploads the blocks as they are. Without it, or with `RenderContext::set_texture_compression(false)`, every stored level's blocks are decoded on the CPU to RGBA8: the same texels in four times the memory, not an error, so a store works on every GPU.

**Terrain layers** are arrays, which have one format and size. An array of color, ARM or mask layers goes up as blocks when all its layers are BC7 at the array's size, and is decoded and brought to one size otherwise. Normal arrays are always decoded: their alpha carries the layer's height, put there at load. Impostor atlases aren't compressed: they pack four unrelated channels, which BC7 shares one set of weights among.

### The hiker

`compress_textures = true` in `assets-src/rocketbox.toml`, over the 1,024 cap. Meshes, levels, skeleton and clips kept their hashes; only the seven textures' changed.

| | 2,048 (M3) | 1,024 | 1,024, BC7 |
|---|---|---|---|
| The seven textures on the GPU, by the allocator | 156.6 MB | 39.2 MB | 9.8 MB |
| All of the scene's textures | 766 MB | 649 MB | 619 MB |
| In the store | 37.8 MB | 9.2 MB | 5.6 MB |

Against the uncompressed 1,024 on an RTX 5000, 1,000² close-ups of a million pixels each:

| View | Pixels off by more than 4 of 255 | by more than 16 |
|---|---|---|
| Face | 2,604 | 29 |
| Hair from behind | 251 | 17 |
| Vest, the closest view | 6,599 | 22 |
| Back | 870 | 0 |
| Shoes | 2,107 | 9 |
| The follow camera, at 1920×1080 | 23 | 2 |

Side by side, and enlarged four times, no blocks or shifted colors show. GPU time is unchanged: 10.1 ms standing and 15.4 with `--moving` at 1280×720, and 0.6 and 0.8 for the 96 of `group.toml`.

## Alternatives considered

- **BC5 for normals**: two channels with their own weights, more exact at the same size. The shader would rebuild z, so every normal lookup would need to know the format. Worth it if a normal map ever shows blocks.
- **`intel_tex_2`** (ISPC): fast and proven, but prebuilt binaries behind `unsafe`, whose code path and so perhaps whose result depends on the CPU.
- **`pnblock`**: as good and faster, but days old, with a SIMD dependency and minutes of compile time.
- **Encoding on the GPU**: import would need one, and the bytes would depend on its driver.
- **KTX2** as the container: a general reader and writer for a format only this store reads.
- **BC7 at 2,048** instead of 1,024: 39 MB, what 1,024 cost before. ADR-0103 found the difference only closer than the game's camera goes.

## Consequences

- A texture costs a quarter as much on the GPU, and loads without decoding or making mips.
- Importing is slower: seconds a texture. The hiker's import takes ~34 s, Blender included.
- A BC7 texture can be larger in the store and in a package than the JPEG it came from, so a scene of JPEGs trades disk for memory.
- Compression loses a little. Import again from the source to change it, not from the store.
- The trail can opt in per manifest entry. For its terrain's color and ARM layers and masks, ~105 → ~47 MB is the estimate.

## Revisit when

- A compressed normal map shows blocks: BC5.
- A target has no BC (most phones): ASTC, or a format transcoded at load.
- `rustbcx` is abandoned or has a bug: the format stays, new imports get new hashes.
- HDR material textures or environment maps need it: BC6H.
