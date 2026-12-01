# ADR-0026: Mip chains generated on the CPU at upload, sampled trilinear + 16× anisotropic

- **Status**: accepted
- **Date**: 2026-12-01

## Context

Every texture was uploaded with `mip_level_count: 1` and sampled with `mipmap_filter: Nearest`. Any texture drawn smaller than its native size aliased: fine detail turned into shimmer and moiré, which is the first thing that breaks a realistic look once scanned 2K–4K materials go onto floors and walls. The equirect sky had the same problem whenever a large HDRI was minified, and ADR-0025 sampled it at explicit LOD 0 because there were no mips.

Goldens are compared across radv (hardware) and lavapipe (software), and the engine's determinism rule says the same inputs produce the same output. So how the mips are built matters as much as having them.

## Decision

- **Generate the full chain on the CPU, at upload time, in `engine-render/src/mipmap.rs`.** It's a 2×2 box filter per level, down to 1×1 (odd axes round down, the same as Vulkan's level sizes). The arithmetic is integer-only for 8-bit textures, and plain IEEE `+ * sqrt` for normals and RGB9E5. A chain therefore never depends on a GPU driver or the platform's libm, and it's byte-identical on every machine.
- **Average by what the texels mean** (`TextureKind`):
  - Base color (sRGB): decode to 16-bit linear through a lookup table, average, and re-encode by searching the sRGB midpoints. A 1-texel black/white checker minifies to sRGB 188, not the byte average 128.
  - Metallic-roughness: linear, averaged as stored.
  - Normal maps: decoded to vectors, averaged, and renormalized. Opposing normals that cancel out fall back to flat.
  - Alpha: always a linear average.
- **Environment maps get a chain too.** RGB9E5 texels are decoded exactly, averaged in `f32`, and re-encoded. The sky samples with `textureSampleGrad`, with u's screen derivatives wrapped into [−0.5, 0.5). Implicit derivatives would jump at the u = 0/1 seam and pick the smallest mip there, which shows as a line. This replaces ADR-0025's explicit LOD 0.
- **The material sampler is trilinear with `anisotropy_clamp: 16`.** wgpu drops this to 1× on adapters without anisotropic filtering, so it never fails. The sky sampler is trilinear without anisotropy.
- **Text gets its own sampler** (bilinear, clamped, no anisotropy). Glyphs draw 1:1 in screen space, and sharing the material sampler made lavapipe shift them by a pixel.
- **Goldens tolerate a small outlier budget.** Up to 1% of pixels may exceed the existing ±8 per-channel tolerance, as long as none differs by more than 32. Trilinear LOD precision and anisotropic footprints are implementation-defined. radv and lavapipe disagree by up to ~20 on a few dozen texels of the 64² textured goldens, even with anisotropy off (~11). Losing mips moves many pixels by 70 or more, so the check still catches that.

## Alternatives considered

- **GPU downsample (a blit or compute pass per level).** Faster for very large textures, but the result depends on the driver's filtering and float rounding. It also needs per-format shader variants: wgpu can't write storage textures in `Rgba8UnormSrgb` or `Rgb9e5Ufloat`. CPU generation is simple and deterministic, and it runs once per texture per `RenderContext` (the bind-group LRU caches the result).
- **Generate mips at import time and store them in the asset.** That's the right home once textures become KTX2/BC7 (assets backlog): the encoder needs the mips anyway, and the cost moves off the render path. Doing it now would mean changing the stored PNG format twice.
- **A better filter than a box (Kaiser, Lanczos).** Sharper distant detail, but more code and more parameters. A box filter in linear light is the standard baseline, and it's easy to swap later because the chain is built in one place.
- **Byte-exact goldens per driver.** That would mean keeping two golden sets and choosing between them by adapter name. The outlier budget is simpler and still catches real regressions.

## Consequences

- Minified textures no longer alias. Grazing-angle floors stay sharp further out than with trilinear alone.
- Uploads cost more CPU: a 4K texture is ~22M texel operations, which is noticeable in debug builds. Textures are cached per `RenderContext`, so a session pays it once per texture.
- GPU memory per texture grows by ~⅓.
- The golden comparison is looser than before. A future change that moves a handful of pixels by 9–32 could slip through; a broad change can't.
- Renormalized normal mips flatten detail with distance and don't feed back into roughness (no Toksvig/LEAN). Distant bumpy surfaces will look a bit too glossy.

## Revisit when

- Textures move to KTX2/BC7. Generate mips at import then, and delete the upload-time path.
- Upload time shows up in a profile (for example, the vertical slice loading dozens of 4K sets). Options are a GPU path for plain `Rgba8Unorm`, or moving work to import.
- Distant normal-mapped surfaces look visibly too shiny. Add Toksvig-style roughness adjustment to the normal/roughness chains.
- The outlier budget hides a real regression, or a new driver needs more than 32.
