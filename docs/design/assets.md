# Assets

The current plan for getting realistic content into Weft: where assets come from, what formats the engine accepts, and what the pipeline still needs. This is a living doc. The *why* behind the sourcing policy is [ADR-0023](../decisions/0023-asset-sourcing.md). The storage model is [ADR-0005](../decisions/0005-asset-pipeline.md) and [ADR-0020](../decisions/0020-multi-mesh-gltf-import.md).

## Principle: the engine accepts files, not sources

`engine import` takes standard files (glTF/GLB, PNG/JPEG, HDR/EXR, TTF/OTF, WAV/OGG) and stores them content-addressed under `assets/`. It doesn't know or care where a file came from. A developer's own Blender model, a marketplace purchase, a CC0 download, and a procedurally generated prop all go through the same command and are equally first-class.

Anything source-specific (downloading, converting, generating) is **developer-side tooling** under `tools/`, never engine code ([ADR-0009](../decisions/0009-asset-generation-workflow.md)).

## Sources

| Source | Use it for | Tooling |
|---|---|---|
| **Developer-made or self-obtained**: Blender, Substance, scans, marketplace purchases (Fab/Quixel, TurboSquid, CGTrader, Sketchfab) | Anything; hero assets especially | Export glTF (or convert, see below), then `engine import`. License terms are the developer's responsibility. |
| **CC0 libraries**: [Poly Haven](https://polyhaven.com) (HDRIs, textures, models), [ambientCG](https://ambientcg.com) (PBR materials) | HDR skies, ground/wall/rock materials, props, some vegetation | `tools/asset-fetch/polyhaven.py`: manifest-driven Poly Haven fetch + `engine import` (used by `games/campsite`, `games/alley` and `games/trail`). A modular kit (a facade laid out as a catalogue of modules) imports as a prefab library with `engine import --kit`, one prefab per module at its own origin ([ADR-0057](../decisions/0057-import-names-parts-after-gltf-nodes.md)). The fetch writes such a library from a manifest entry's `[asset.kit]` table (a name prefix and the game's material settings), as the alley's facade kits are. An entry with `[asset.convert]` fetches the model's .blend or FBX instead and converts it in headless Blender through a per-asset hook (`tools/asset-fetch/blender_convert.py`, [ADR-0061](../decisions/0061-an-animated-rat-rig-from-skin-weights-and-clip-crossfades.md): the alley's rat has its rig rebuilt from its skin weights and its clips authored there), and `[asset.prefab]` writes a one-prefab library. Planned: search, ambientCG. |
| **CC0 sound libraries**: [Freesound](https://freesound.org) (filter to Creative Commons 0) | Ambience beds, one-shots | `tools/asset-fetch/direct.py`: URL + sha256 manifest (license and source recorded per entry), optional seamless-loop cut, then `engine import` (the campsite's `assets-src/audio.toml`). Freesound's originals need a login, so it fetches the public HQ previews. |
| **Procedural**: headless Blender (`tools/asset-gen`) | Modular structure, prop variants, tiling materials, later terrain | Exists: `generate_crate.py`, `generate_humanoid.py` |
| **AI-generated** (text/image-to-3D tools) | Background clutter, quick placeholders | Developer-side only. Quality isn't photoreal yet: expect messy topology and baked-in lighting. |

The vertical slice should prove the CC0 path end to end first, since it needs no money, accounts, or license tracking.

## Formats to support

What exists, and what realistic content will need:

- **glTF 2.0 / GLB**: exists. Multi-mesh, PBR metallic-roughness, normal, emissive and occlusion maps, alpha modes, `doubleSided`, `KHR_materials_emissive_strength`, and `KHR_texture_transform` when a material's textures share one transform ([ADR-0049](../decisions/0049-texture-transform-rotation-and-double-sided-materials.md)), one skin per file, every animation imported as a named clip (linear channels only; a root joint's armature node folded in, [ADR-0061](../decisions/0061-an-animated-rat-rig-from-skin-weights-and-clip-crossfades.md)). 16-bit textures are rounded to 8 bits.
  - Only TEXCOORD_0 is imported; a texture reading another set is `ASSET_GLTF_UNSUPPORTED`. Blender exports `doubleSided` by default, so most scanned props import double-sided; drop the flag where culling is wanted.
  - Parts are named after their glTF nodes (else meshes), plus their material when a mesh has several primitives. `--prefab <name>` wraps a file in one prefab, and `--kit` makes one prefab per node with each mesh in its node's own space. The JSON reports each part's bounds ([ADR-0057](../decisions/0057-import-names-parts-after-gltf-nodes.md)).
  - Gaps: instancing (one mesh referenced by several nodes, a structured error today), a node hierarchy (flattened today).
- **Images (PNG, JPEG)**: exist, as material textures, loose or in a glTF (a buffer view, a `data:` URI or a file beside it). A JPEG is stored as its own bytes, so its hash is the file's sha256; anything else is stored as an 8-bit RGBA PNG. The renderer tells the two apart by their signature and decodes them to the same pixels a PNG re-encoding held ([ADR-0066](../decisions/0066-jpeg-textures-stored-as-jpeg.md)). A stored texture is about its source's size: the packaged alley went from 291 to 187 MB.
- **Meshes in the store**: quantized and compressed ([ADR-0084](../decisions/0084-meshes-stored-quantized-and-compressed.md)): positions on a power-of-two grid of at least 2^16 steps across the mesh, UVs on a 2^-15 grid, 12-bit octahedral normals and tangents, through meshoptimizer's vertex and index codecs and zstd, ~9 bytes a vertex where plain `f32`s were 48 (the trail's package went from 897 to 269 MB). Meshes stored before still load. The GPU vertex is still 48 bytes of `f32`; skin data is still plain. Skeletons and clips are quantized and compressed too, ~6 KB a second for an 80-joint rig, and `engine import --like <store>` keeps an earlier import's where the new ones differ only by float drift ([ADR-0097](../decisions/0097-skeletons-and-clips-quantized-and-kept-across-reimports.md)).
- **HDR images (`.hdr`, `.exr`)**: exist, as environment maps. Stored as a raw `RGB9E5` blob rather than through PNG ([ADR-0025](../decisions/0025-hdr-environment-maps-and-skybox.md)), up to 8192 in either dimension. HDR *material* textures (emissive, say) aren't supported yet.
- **GPU-compressed textures**: exist, opt-in at import ([ADR-0106](../decisions/0106-textures-compressed-to-bc7-at-import.md)): BC7 with its whole mip chain, a quarter of RGBA8's memory, uploaded as stored, or decoded on a GPU without it. Not yet: BC5 for normals, BC6H for HDR.
- **Mip chains**: made at upload for an uncompressed texture, at import for a compressed one, by the same code.
- **FBX / OBJ**: no native importer is planned. `tools/asset-fetch/blender_convert.py` converts a .blend, FBX or OBJ to glTF in headless Blender, with an optional hook script to fix the asset up first ([ADR-0061](../decisions/0061-an-animated-rat-rig-from-skin-weights-and-clip-crossfades.md)). Only the .blend path has met a real asset (the alley's rat); a real FBX rig is untested.

## Pipeline needs, roughly in order

1. ~~HDR image import → unblocks skies and IBL.~~ Done ([ADR-0025](../decisions/0025-hdr-environment-maps-and-skybox.md)).
2. ~~Mipmaps~~ (done, [ADR-0026](../decisions/0026-cpu-mip-chains-and-anisotropic-sampling.md)) → unblocks detailed textures that don't shimmer.
3. ~~CC0 fetch tool → unblocks the vertical slice's content.~~ Poly Haven done (`tools/asset-fetch/polyhaven.py`); search and ambientCG later.
4. ~~Alpha-cutout materials (glTF `alphaMode: MASK`) → foliage, fences, and `KHR_texture_transform` (the alley's chain-link fence requires it).~~ Done ([ADR-0048](../decisions/0048-alpha-modes-cutout-and-a-blend-stand-in.md), [ADR-0049](../decisions/0049-texture-transform-rotation-and-double-sided-materials.md)), with two-sided materials.
5. ~~Texture compression → memory once scenes grow.~~ Done ([ADR-0106](../decisions/0106-textures-compressed-to-bc7-at-import.md)).
6. Mesh LODs (generated at import, or authored) → dense scanned meshes at a distance. See [large worlds](large-worlds.md).
7. ~~Part names from glTF nodes, kits as prefab libraries~~ (done, [ADR-0057](../decisions/0057-import-names-parts-after-gltf-nodes.md)). Still open: glTF instancing + hierarchy → composite props, vegetation scatter.

## Packaging

A game ships as a directory made by `<game> package --out <dir>` ([ADR-0044](../decisions/0044-self-packaging-game-binaries.md)): the running binary, its scene and prefab files, its scripts, and a store holding only the assets the scene references, found by loading the scene and scanning the tick-0 world dump and the scripts for asset hashes. A `weft-package.toml` beside the binary points it at the package's scene and store, so it runs from anywhere. The game supplies a `NOTES.md` (controls, credits); the store itself carries no provenance, so credits come from the fetch manifests by hand.

Next, when needed: several scenes per package, Windows/macOS layouts, and an archive or installer format.

## Licensing hygiene

Assets checked into this repo (fixtures, `games/*/assets`) must be redistributable. A game whose store is too large to commit can gitignore it and rebuild it from a fetch manifest instead, as `games/campsite` does ([ADR-0027](../decisions/0027-vertical-slice-and-pain-point-loop.md)). CC0 is preferred, and any other license is noted next to the source file. Developers' own games can of course use whatever they've licensed. A packaged game's `NOTES.md` credits its assets for players.
