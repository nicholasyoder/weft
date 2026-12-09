# ADR-0084: Meshes stored quantized and compressed

- **Status**: accepted
- **Date**: 2026-12-09

## Context

The trail's store was 1,108 MB fresh and its package 897 MB, and 749 MB of the package was the 132 meshes and their tangents the scene draws (*trail P14*). A mesh was stored as `bincode` of plain `f32` positions, normals and UVs plus `u32` indices, with tangents (`f32 × 4`) as a separate asset: 48 bytes a vertex and 4 an index. The firs alone are 8.3 million vertices, and with their levels of detail the scene's meshes are 13.0 million vertices and 10.3 million triangles. Textures are already small (JPEG kept as JPEG, ADR-0066), so GPU-compressed textures wouldn't help.

What a fix has to keep:

- **Content addressing.** The store's file names are the sha256 of the bytes, and an import must be deterministic.
- **What's drawn.** "The same within a stated error", and no visible change to the slices that were signed off.
- **Everything that reads a mesh**: the renderer (plain, skinned, levels, scatter placements, wind sway, whose piece detection welds vertices at bit-identical positions, ADR-0083), the importer's level generation and impostor bake (which reads its meshes back from the store), and `package`. Physics reads no meshes: colliders are primitives or a terrain's heightmap.
- **Stores and scenes already written.** The campsite's and the alley's scenes, and the test fixtures, reference meshes by the hashes of their current bytes.

## Decision

Meshes and tangents are stored **quantized, through meshoptimizer's vertex and index codecs, and then zstd** (`crates/engine-assets/src/vertex_codec.rs`, `mesh.rs`, `tangent.rs`):

- **Positions** on a power-of-two grid with at least 2^16 steps across the mesh's longest side (never finer than `f32` keeps at its largest coordinate), offsets from the mesh's lowest corner: a position moves at most 1/131,072 of the mesh's size, 0.15 mm on a 19 m fir. A power-of-two grid keeps round numbers exact (a kit module's 3.0 m edge), so modules that met still meet, and grid values decode to exact `f32`s.
- **UVs** on a grid of 2^-15 in texture space, whatever the mesh's size, so tiling UVs keep the same precision in every repeat: at most 1/65,536 of a texture, 0.03 texels at 2K.
- **Normals and tangents** as 12-bit octahedral pairs, at most 0.07° off (an 8-bit normal map's own step is ~0.45°), and the tangent's handedness as a bit.
- **One 24-byte vertex** (three `u32` grid offsets, two `u32` UV offsets, two `i16` octahedral components) through `meshopt`'s vertex codec (format 1, level 3), indices through its index codec (a plain index sequence for anything that isn't triangles), the whole payload zstd-compressed at level 9.
- A stored blob starts `weftmsh1` (or `wefttan1`). **Blobs stored before still decode**: without the magic, the bytes are read as the old `bincode` form. Nothing is re-imported for this; a store gets the new form when its assets are next imported.
- **Decoding gives back exactly the quantized values, and encoding those gives the same bytes**, so a mesh read from the store stores as itself. The grid is chosen again from the quantized points until it doesn't coarsen, and an octahedral pair on the square's fold, where two pairs are one vector, is kept as one of them. `mesh::quantize` gives what the store keeps without the compression.
- **The importer derives everything from the file's own precision**, as before: tangents, bounds, levels of detail and their switch sizes. Each mesh is quantized only as it's stored, so the levels (and the pruned subsets of a grass patch's blades) are the ones a full-precision import makes, and don't change with the stored form. The impostor bake reads the stored meshes, so it bakes what's drawn.
- **The GPU vertex is unchanged**: 48 bytes of `f32`, decoded at load. The decoded positions are exactly the grid's values.
- A decoded blob is checked before anything is allocated from its counts (vertex and index counts against what their bytes could hold, the payload's size against zstd's ratio) and every index against the vertex count: a corrupt store is `ASSET_ENCODE_ERROR`, never a crash. No error codes are new.

Measured on the trail's 132 meshes (13.0 M vertices): 748.8 → 119.8 MB (9.2 bytes a vertex, 6.3×), encoding 3.9 s, decoding 0.74 s in memory (`bincode`: 0.48 s, from 6× the bytes).

## Alternatives considered

From a bench over the trail's meshes (MB for the 132 meshes and their tangents, 748.8 before):

| | MB |
|---|---|
| `f32` through the meshopt codecs, no quantization | 442 |
| quantized (16-bit positions per mesh, 16-bit octahedral, 16-bit UVs), no codec | 436 |
| the same through the meshopt codecs | 212 |
| the same, then zstd 19 | 137 |
| 12-bit octahedral, 14-bit UVs, then zstd | 113 |
| 8-bit octahedral (0.95° off), then zstd | 89 |
| gltfpack's defaults (14-bit positions, 10-bit octahedral, 12-bit UVs), then zstd | 89 |
| **this: 17-bit positions, 12-bit octahedral, 2^-15 UVs, zstd 9** | **120** |

- **8- or 10-bit normals** (another 25–30% off): 0.95° and 0.24° off. A smooth, glossy surface shows a degree; 0.07° is safely below anything an 8-bit normal map adds. Not worth a visible risk for ~30 MB.
- **A position grid fitted to each mesh's box** (gltfpack's way): the same precision for the bits, but round numbers stop being exact, so kit modules that share an edge could open a hairline crack. A fixed absolute grid (say 1/8,192 m for every mesh) keeps every seam exact across meshes but is coarse for small props and wasteful for large ones.
- **UVs on the mesh's own box**: a mesh whose UVs tile 50 times would keep 1/1,300 of a repeat, ~3 texels at 4K.
- **Vertex-cache ordering before encoding**: halves the index stream (22.6 → 10.6 MB), but zstd then does slightly worse overall (137 → 140 MB), and it reorders what's drawn.
- **Deflate instead of zstd** (already a dependency through PNG): 6% larger and slower to decode. **zstd 15 or 19**: 1% and 2.5% smaller, 3.4 and 7.5 times slower to encode.
- **Quantizing at import, before the levels and tangents are made** (tried first): every derived thing is then made from what's drawn, but a grass patch's pruned levels came out as other subsets of its blades (welding at the quantized positions joins a few pieces), so mid-distance grass drew differently, and the simplified levels' switch sizes moved by up to 3%. Deriving from the file's precision keeps the levels the user signed off.
- **Re-encoding every store instead of reading both forms**: every committed scene that names a mesh (the campsite, the alley, the test fixtures) would need its hashes rewritten, for no change to what they draw. Reading `bincode` is a dozen lines.
- **A compact GPU vertex now** (octahedral normals and tangents as `snorm16`, quantized UVs: ~24 bytes): halves vertex memory and fetch, but touches every pipeline's vertex layout (main, shadow, cutout, skinned, sway, impostor bake, scatter). Phase 81 found vertex-cache ordering made no measurable difference, so the trail isn't vertex-fetch bound, and GPU-driven culling (the next M4 item) will likely move to vertex pulling from storage buffers, where the layout is the shader's choice. Decide it there, measured.

## Consequences

- The trail: a fresh store 1,108 → 275 MB, its package 897 → 269 MB (as `tar.gz`, 557 → 236). In the package, meshes and tangents are 120 MB; textures 82 MB (16 impostor atlases among them) and sound, sky and heightmap 34 MB are now most of it.
- Drawing: the trail's five views render with identical `stats`, and a frame takes the same GPU time (within 0.01 ms; it draws the same triangles from the same 48-byte vertices). Loading is ~0.1 s faster. Still air, before and after differ by a mean of 0.2–0.4 levels of 255, 0.6–1.0% of pixels by more than 8: isolated pixels at the needles' cutout edges, nothing with structure. A test draws a lit, glossy, normal-mapped sphere close up both ways: about 1% of its pixels differ, by 1 or 2 levels.
- Wind sway's pieces are welded at the stored positions. Vertices within half a grid step of each other now weld: on the trail no swaying mesh's piece count changed (4 moss meshes, which don't sway, lost a quarter of theirs). A grass blade's phase is a hash of its root's position bits (`pivot = "base"`), so re-importing deals the grass new phases, from the same distribution; in the wind the trail's grass moves differently, blade by blade, and everything else as before.
- Every re-imported mesh, tangent and impostor atlas has a new hash; the scenes' libraries are regenerated with them, nothing else in them changes. The stores of the campsite and the alley, and the test fixtures, keep their `f32` meshes and draw byte-identically (the trail's old store and scenes render byte-identically through the new binary).
- A stored mesh's bytes depend on the meshopt and zstd encoders. Their formats decode across versions, but an upgrade that changes what they emit would give a re-import new hashes; `default_imports_keep_their_mesh_hashes` pins a few, so such an upgrade is noticed.
- Skinned meshes store their geometry the same way. Their skin data (joints and weights), skeletons and clips stay `bincode`: only the alley's rat has any.
- The import's JSON is unchanged. `bounds` are the file's, within the quantization's error of the stored mesh.

## Revisit when

- A mesh needs finer than 1/131,072 of its size (a long ribbon with millimetre detail, a kilometre-scale mesh). Raise its steps, or split it.
- A smooth, glossy surface shows banding a 12-bit normal could explain.
- GPU-driven culling's vertex pulling picks the GPU vertex: store what it reads.
- Load time is dominated by decoding (it isn't: 0.74 s of the trail's ~8 s first frame, on one thread). Decode meshes in parallel, or use meshopt's SIMD filters.
- Another slice's store is mostly something else (textures): GPU-compressed textures are the next lever then.
