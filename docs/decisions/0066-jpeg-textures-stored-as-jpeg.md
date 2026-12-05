# ADR-0066: JPEG textures stored as JPEG

- **Status**: accepted
- **Date**: 2026-12-05

## Context

Import decoded every texture and stored it re-encoded as an 8-bit RGBA PNG (ADR-0005 decision 3), so the renderer had one decode path. Almost every texture either game uses is a Poly Haven JPEG, and a lossy JPEG re-encoded losslessly is about 2.5× its source (*campsite P5*). The re-encoding adds no information: the PNG holds exactly the pixels the JPEG decodes to.

At alley M4 the store was 346 MB and the packaged alley 291 MB, 181 MB of it 101 1K textures as PNG (*alley P15*). The user accepted that for the alley but wanted it fixed before the next game. The trail (a foliage-heavy hillside) multiplies texture sets.

## Decision

**A JPEG source is stored as its own bytes. Anything else is stored as before, decoded and re-encoded as an RGBA PNG. A texture blob is a PNG or a JPEG, told apart by its signature, and one function decodes both.**

### Import

`store_texture_bytes` (`engine-assets`, `texture_import.rs`) is the one path for a loose image (`engine import foo.jpg`) and for every image a glTF material uses:

- **JPEG** (the bytes start `FF D8 FF`): decoded once to check it decodes, so a broken file fails at import with `ASSET_IMAGE_ERROR` rather than at the first render, then stored byte for byte. Its hash is the source file's own sha256.
- **Anything else** (PNG, or another format the `image` crate decodes): decoded, converted to RGBA8 and stored as a PNG, as before. Palette, grey, 16-bit and alpha PNGs still land in one shape, and a PNG's hash is unchanged.

glTF import no longer calls `gltf::import`, which decodes every image in the file and drops the encoded bytes. It reads the buffers (`gltf::import_buffers`), and each image a material references is read from its encoded bytes the first time it's used: a buffer view (a GLB's images), a `data:` URI (base64), or a file beside the glTF (percent-decoded, as the gltf crate resolves a buffer's URI). An image several materials share is stored once per import. An image no material uses is no longer decoded at all.

### Format: sniffed, not recorded

The store stays extensionless (ADR-0005), and nothing records a blob's format. `TextureFormat::sniff` reads the signature: PNG's 8-byte magic, or JPEG's SOI followed by a marker. `decode_texture(bytes, label)` decodes either to RGBA8, and the renderer calls it where it used to call `image::load_from_memory`. A blob in neither format (a mesh hash given as a texture, say) fails with `ASSET_IMAGE_ERROR` naming the hash.

A store written before this keeps working: its textures are PNGs, which decode as before. A store written after it also loads in an older binary, since `image::load_from_memory` sniffed JPEG too.

### The same pixels

Mips, sRGB handling, normal renormalization and alpha coverage all start from the decoded RGBA8 image (ADR-0026, ADR-0048) and are untouched. Decoding the JPEG at upload gives the same RGBA8 that decoding it at import and storing it as a PNG did, so every frame is the same:

- Both games' main scenes (1280×720, ticks 60 and 900) render byte-identical frames from the old binary and PNG store and from the new binary and JPEG store.
- The decoder is `zune-jpeg` (through `image`), which picks AVX2, SSE4.1 or scalar code at run time. All 139 JPEGs in both games' fetch caches decode to identical pixels natively (AVX2) and under `qemu-x86_64` as a Nehalem (no AVX2) and as `qemu64` (no SSE4.1). Before, the decode ran once at import, so the machine importing chose the pixels. Now the machine rendering decodes, so this is what keeps a render a function of its inputs across x86 machines. ARM's NEON path isn't checked.

### Hashes, stores and scenes

A re-imported JPEG gets a new hash (its own bytes'), so both games' stores were rebuilt from their manifests and their scene and prefab files moved to the new hashes: 125 textures, the campsite's 24 and 101 of the alley's 111. The fetch tooling didn't change. It runs `engine import`, so a re-fetch with this engine reproduces the new hashes, and the generated kit libraries are what the fetch writes. The alley's other 10 stay PNG: the 8 color and alpha maps the fetch merges into an RGBA PNG (`restore_alpha`), and the rat's normal and roughness maps, which Blender writes as PNG.

### Measured

| | before | after |
|---|---|---|
| packaged alley | 291.2 MB (447 files) | 186.7 MB |
| its 101 textures | 180.8 MB, all PNG | 76.3 MB: 95 JPEG (66.1 MB), 6 PNG (10.2 MB) |
| packaged campsite | 122.2 MB (55 files) | 94.2 MB |
| its 24 textures | 43.6 MB, all PNG | 15.7 MB, all JPEG |
| alley store, rebuilt from the manifests | 343.3 MB | 232.9 MB |
| campsite store | 93.5 MB | 65.5 MB |

Importing both games' manifests from their caches takes 13 s instead of 60 s (no PNG encoding).

## Alternatives considered

- **Store every source as-is**, PNGs included. One rule instead of two, and a few percent smaller for some PNGs. But a source PNG can be palette, grey, 16-bit or interlaced, and re-encoding normalizes those into the one RGBA8 shape the PNG path has always produced. It would also change every PNG texture's hash, in the stores and in engine-cli's committed fixture store, for little gain: the 2.5× is JPEG's.
- **Record the format**: a header on the blob, or a sidecar file or extension in the store. A header would make the stored JPEG no longer the source file and change every PNG's hash. Both signatures are unambiguous, and the renderer already sniffed.
- **Keep JPEGs, decoded through a pinned scalar decoder** (zune-jpeg with SIMD off), so no CPU feature can change the pixels. zune-jpeg 0.5 has no public option that turns AVX2 off, and every path checked gives the same pixels anyway. Revisit if one doesn't.
- **GPU-compressed textures (KTX2/BC7)** instead. That's a smaller GPU footprint, not a smaller package: BC7 is 1 byte per texel, larger on disk than a 1K JPEG. It stays in the assets backlog for memory, and would be encoded from the decoded pixels either way.

## Consequences

- The packaged alley is 36% smaller and the campsite's 23%. A JPEG texture costs its source's size in the store and in a package.
- A texture blob is a PNG or a JPEG, and the renderer accepts nothing else. A new stored texture format (KTX2, say) is a third signature in `TextureFormat`.
- A JPEG is decoded at every upload rather than once at import. That costs about what decoding the PNG it replaces did: 7.3 ms a texture for the alley's 95 JPEGs against 6.4 ms for its 101 PNGs before (release, one thread, `image` 0.25).
- Moving a game to this engine changes its JPEG textures' hashes. Scenes keep loading against an old store, since its PNGs still decode; a re-fetch then needs the scenes moved to the new hashes, which the fetch's JSON maps one to one.
- Rendering depends on zune-jpeg's paths agreeing (above), where before only the importing machine's decoder mattered.

## Revisit when

- A JPEG decodes to different pixels on some machine or decoder path (an ARM build, a zune-jpeg upgrade): pin the decoder, or decode at import again for that platform.
- Textures are GPU-compressed at import: the stored blob is then the compressed texture, and the source format no longer matters to the store.
- A source format other than PNG or JPEG becomes common (WebP, AVIF in glTF via `EXT_texture_webp`): store it as-is too, as a third signature.
