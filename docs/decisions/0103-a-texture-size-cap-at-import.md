# ADR-0103: A texture size cap at import

- **Status**: accepted
- **Date**: 2026-12-31

## Context

Import stores a texture at its source's size ([ADR-0066](0066-jpeg-textures-stored-as-jpeg.md)). The hiker's seven 2,048² maps are 37.8 MB in the store and 157 MB on the GPU as RGBA8 with mips, for a character usually 3.6 m from the camera (*hiker P7*). The only way to use less was to resize the sources by hand, outside the manifest that pins them.

## Decision

**`engine import --max-texture-size <texels>` (`max_texture_size` in `weft_import` and in a `direct.py` manifest entry) caps the longest side of every texture the import stores. Off by default.**

- A texture over the cap gets its longest side exactly the cap and the other in proportion, to the nearest texel and at least 1. One that fits is stored as it would be without the option, a JPEG as its own bytes. Nothing is ever enlarged.
- **It's averaged as the renderer averages a mip**: color in linear light, metallic-roughness and occlusion as stored, normals as vectors and renormalized. In a glTF the material's slot says which. A cutout's alpha keeps its coverage at the material's cutoff ([ADR-0048](0048-alpha-modes-cutout-and-a-blend-stand-in.md)). Both use the same code (`engine_assets::texture_filter`), so a texture capped at half its size is, byte for byte, the mip 1 the renderer would have made: beyond the distance where mip 0 was in use, the picture is the same, but for rounding in the mips below.
- Any ratio works: a source texel partly under a stored one counts by its share. Sums are integers but for normals', which are plain IEEE `f32`, so hashes don't depend on `libm`.
- A capped texture is stored as a PNG even from a JPEG: encoding again would lose more.
- A **loose image** doesn't say what it holds, and is averaged as color. A loose normal or ARM map (a terrain layer's) is better fetched at the size it's wanted.
- `resized_textures` in the response lists `{hash, from, to}` for each one made smaller, and is empty otherwise.
- An impostor's atlases keep their size; they're baked from the capped textures.
- `IMPORT_INVALID_OPTIONS`: a cap of 0, or one given for a file that has no textures (audio, a font, an environment map) or with `heightmap`, whose samples are geometry.

### The hiker's cap: 1,024

Rendered at 1920×1080 on an RTX 5000 from the same cameras with 2,048, 1,024 and 512:

| View | Pixels off by more than 16 of 255, at 1,024 | at 512 |
|---|---|---|
| Face, 0.75 m | 6,001 | 13,649 |
| Chest, 1.0 m | 12,408 | 24,874 |
| Hair from behind, 0.7 m | 1,267 | 2,706 |
| Back, 1.5 m, the closest the wheel zooms | 372 | 1,498 |
| The follow camera, 3.6 m | 0 | 29 |

(of 2,073,600.) At the follow distance 537 pixels differ at all, by at most 5. Side by side at 1,024 the face, skin and stubble hold; the vest's stitching and the grain of its cloth are a little softer at a metre, closer than the game's camera goes. 512 begins to lose the vest at the wheel's closest.

| | 2,048 | 1,024 |
|---|---|---|
| The seven textures on the GPU, by the allocator | 156.6 MB | 39.2 MB |
| All of the scene's textures | 766 MB | 649 MB |
| Everything the scene allocates | 1,964 MB | 1,846 MB |
| In the store | 37.8 MB | 9.2 MB |

The allocator reserves device memory in large blocks, so `nvidia-smi` shows the same 2,008 MiB for both: the 117 MB is free within a block, for something else to use. Frame time doesn't change.

## Alternatives considered

- **A cap in the renderer** (skip the top mips on upload). It keeps the store and the package large, decodes everything anyway, and is a setting per machine rather than a choice about an asset. It would suit a texture-quality option later.
- **A cap per slot or per material.** The hiker's maps all want the same; the manifest splits by asset already.
- **Resizing with the `image` crate's filters.** They average sRGB bytes and packed normals as they are, which darkens color and flattens normals.
- **A Lanczos filter**, sharper than an area mean. It rings at edges, and the capped texture would no longer be the renderer's mip.
- **GPU compression (BC7)**: a quarter of the memory at the same size. A larger change (an encoder, a format per slot, a device feature), and it combines with this one. It stays in the assets backlog.

## Consequences

- A texture's size is one line in a manifest, next to the pinned source. Changing it changes the textures' hashes in the scene.
- A JPEG capped only slightly can take more room in the store than its source did.

## Revisit when

- BC7 lands: the cap may then be too low for the same memory. (It did, [ADR-0106](0106-textures-compressed-to-bc7-at-import.md); the cap was kept.)
- A loose normal map needs capping: an option to say what the image holds. (`--texture-use`, ADR-0106.)
- A game shows the hiker closer than 1.5 m (a cutscene, a menu).
