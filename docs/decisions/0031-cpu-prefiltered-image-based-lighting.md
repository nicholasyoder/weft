# ADR-0031: Image-based lighting, prefiltered on the CPU at load

- **Status**: accepted
- **Date**: 2026-12-01

## Context

Surfaces were lit by [ADR-0021](0021-hemisphere-ambient-lighting.md)'s hemisphere ambient: a sky/ground color blended by the normal's up-component, split into diffuse and specular by `fresnel_schlick(n·v)`. That specular term ignored roughness. On a normal-mapped surface, perturbed normals near grazing angles pushed the Fresnel factor toward 1, and every bump reflected the full sky color. This put a white "wet" sheen on the campsite's ground and rocks, which was the vertical slice's worst visual problem ([campsite P1](../../games/campsite/ROADMAP.md#pain-point-log)). Scenes could also draw an HDR sky ([ADR-0025](0025-hdr-environment-maps-and-skybox.md)), but it lit nothing.

The constraints:

- **Bindings.** The skinned pipeline uses all four of wgpu's default bind groups. [ADR-0030](0030-storage-buffer-light-list.md) left bindings 4+ of the lighting group free for this.
- **Determinism across drivers.** Goldens are generated on radv and must pass on lavapipe, which is what CI runs, within `MAX_CHANNEL_DIFF` 8 and 1% outliers up to 32. Earlier phases found that hard-edged, high-contrast content breaks that budget, because drivers filter it differently. An HDRI's sun is the hardest-edged, highest-contrast thing a scene has: about 72 texels at RGB9E5's 65408 ceiling, next to a sky of about 1.
- **The sun is already a `Light`.** Every scene has a directional light, the built-in fallback included, and it's the only thing that casts shadows. Image-based lighting is unshadowed, so a sun left in the map would light every shadow.

## Decision

**Prefilter on the CPU when the environment changes, and upload the results.** `engine-render/src/ibl.rs` builds everything with plain f32 arithmetic in a fixed order (f64 for the SH sums), one thread per cube face, with each face writing only its own slice. The output bytes are the same whichever driver then samples them. The GPU only does trilinear sampling of smooth data, the same kind of work every existing golden already depends on.

**Three resources:**

| What | Representation | Where |
|---|---|---|
| Diffuse irradiance | Order-2 spherical harmonics (9 RGB coefficients), convolved with the clamped cosine and divided by π, with basis constants folded in | `LightingUniforms::irradiance_sh` (binding 0) |
| Prefiltered specular | Cubemap, `Rgb9e5Ufloat`, 128² faces, 6 mips (128 → 4). Mip `i` is GGX-convolved for perceptual roughness `i / 5`, and mip 0 is the unfiltered mirror | binding 4, `texture_cube` |
| BRDF integration LUT | 64², `Rg16Float`: Karis's split-sum scale and bias, indexed by `(n·v, roughness)` | binding 5 |
| | One clamp-to-edge trilinear sampler | binding 6 |

- **Irradiance as SH, not a cube.** It's nine numbers, so there's no texture binding, no seams, and no sampling differences between drivers. The projection is one pass over the equirect, weighted by each texel's exact solid angle. Three bands ring slightly negative opposite a very bright source, so the shader clamps at zero. With the sun clamped out (below), there's nothing bright enough to make that ringing matter.
- **Specular as a cube, not an equirect.** A cube has no pole pinching, no u = 0/1 seam, and seamless hardware filtering across faces. Equirect roughness mips would need the sky shader's explicit-derivative seam handling, and they blur unevenly toward the poles.
- **Prefiltering details.** The equirect is box-filtered down until it's at most 4 texels wide per cube texel (512 wide for a 128 cube), then resampled into the cube with 2×2 supersampling. The cube gets a full box-filtered mip chain. Each prefiltered texel takes 64 Hammersley GGX samples under the usual N = V = R assumption. Each sample reads the source mip whose texel solid angle matches its share of the lobe (filtered importance sampling, GPU Gems 3 ch. 20), so 64 samples come out smooth.
- **The BRDF LUT** is computed once per process (128 samples per texel, Smith-GGX with k = α/2). It's 4096 texels, a few milliseconds even in a debug build. It's computed rather than embedded because it's small and deterministic, and so can't go stale.
- **Fixed-size resources, built once.** The specular cube is allocated at its fixed size in `RenderContext::from_core`, and the lighting bind group is still built once. A new environment rewrites the cube's texels and the SH, and only when the environment's identity changes: map hash plus clamp, or sky plus ground color. Intensity and rotation are uniforms.

**Shading** is in `pbr_fragment.wgsl`, one fragment stage that the static and skinned shaders both concatenate:

- Split-sum specular, `prefiltered(R′, roughness · 5) × (F·A + B)`. `R′` leans toward the normal as roughness grows (Frostbite's dominant direction).
- **Roughness-aware Fresnel**: `F = F0 + (max(1 − roughness, F0) − F0)(1 − n·v)⁵`, plus Fdez-Agüera's multiple-scattering energy compensation. Together they set how much energy goes to the diffuse term. A rough dielectric's grazing reflectance now stays close to F0 instead of climbing to 1. This is the P1 fix.
- **Horizon fading**: `specular × saturate(1 + 1.3 · R·N_geometric)²`. A normal-mapped bump that would reflect the view ray below the actual surface reflects nothing there, instead of glinting with sky.
- Diffuse is `albedo × (1 − metallic) × (1 − F·A − B − multi-scatter) × irradiance(n)`.

**Scenes without a map light the same way.** The environment is the hemisphere gradient `mix(ground, sky, y·0.5 + 0.5)`, which is linear in `y`. So its SH is exact in closed form (`E/π = mean + ⅔·half_difference·n.y`), and so is every GGX-filtered mip: the lobe's mean cosine `k` turns it into `mean + half_difference·k·R.y`, and `k` is measured with the same sample set the map path uses. One shader path, and no per-scene prefiltering cost for the most common case. A unit test checks the numeric projection of a gradient equirect against the closed form.

**The sun stays a `Light`.** `[environment] map_lighting_clamp` (default 16) scales every map texel brighter than the clamp down to it, keeping its hue, before anything else. The visible sky is never clamped. A Poly Haven sun at 65408 goes, the sky and its aureole stay. For the campsite map, the irradiance toward the sun changes by about 4% between clamps of 16 and 100. Only the sun's disc and its edge are above that range. A scene whose map has bright features no `Light` stands for (a softbox, a window) raises it.

**How the scene knobs map:**

- With a `map`: the map is the environment. `map_intensity` scales the sky and the lighting together, `map_rotation` turns both, and `map_lighting_clamp` applies.
- Without a map: `sky_color`/`ground_color` are the environment's radiance straight up and straight down, and `intensity` scales it. They now mean radiance rather than an ad hoc ambient color, but the numbers carry over directly: the default `0.35 × sky` looks about as it did.
- The two sets are exclusive, and that's checked at load. A `map` alongside `sky_color`, `ground_color`, or `intensity`, or a `map_*` key without a `map`, fails as `SCENE_PARSE_ERROR` instead of silently doing nothing. `[environment]` parses through a raw all-`Option` struct with `serde(try_from)` to tell "unset" from "default".
- New loud failures, all `RENDER_INVALID_ENVIRONMENT`: a non-positive or non-finite `map_lighting_clamp`, a negative or non-finite `intensity`, or a negative or non-finite sky or ground color. Programmatic worlds bypass the scene file, so these are checked at render.

## Alternatives considered

- **Prefilter on the GPU at load** (compute or render passes, as the rendering plan sketched). It's faster for big cubes and the usual choice in engines. But every IBL texel would then come from the driver's sin/cos, `log2`, and texture-LOD precision, applied to a source with a 65408 sun next to a sky of about 1. A sample that lands one texel differently swings the result by thousands of times the sky's radiance. The results would feed every lit pixel of every golden. The CPU path costs about 0.7 s for the 2K campsite map in a debug build and under 0.1 s in release, and its bytes don't depend on the driver.
- **Prefilter at import** (store the cube and SH in the asset). It's free at load, but it changes the `WEFTENV1` format and the hash, ties the prefilter to one clamp value, and every tuning of sizes or sample counts would invalidate every imported map. Load-time work keeps the asset format from ADR-0025 unchanged. Revisit if load time becomes a problem.
- **An irradiance cubemap** (32² faces, convolved). It would match the plan's binding sketch, but it's another texture, more CPU convolution work, and sampling differences between drivers, all for detail that order-2 SH already captures (irradiance is that low-frequency).
- **Keep the hemisphere ambient as a separate fallback path.** That means two lighting models, and the old one's roughness-blind specular is the bug. Synthesizing the fallback as an environment gives every scene the fix.
- **Leave the sun in the IBL, or make clamping opt-in.** Physically complete for a scene with no directional light, but the engine always has one, and an unclamped sun fills every shadow. The campsite measured about 5.8 irradiance from the clipped sun alone, three times the rest of the sky.
- **Derive the scene's sun `Light` from the map** (direction from the brightest texels, intensity from their energy), as P12 suggested. It's attractive, but the stored sun is clipped at RGB9E5's ceiling, so its energy is unknowable, and a scene's sun often wants art direction. The campsite measured its direction once and documents it.
- **An analytic BRDF fit** (Karis's mobile `EnvBRDFApprox`) instead of a LUT. It saves a binding, but it's less accurate at grazing angles, which is exactly where P1 lived.
- **Larger cubes, more samples.** A 256² mirror level would sharpen smooth reflections, but no current content needs that, and it quadruples prefiltering time. Local reflection probes and SSR are the long-term answer for sharp reflections.

## Consequences

- P1 is fixed. The campsite ground is matte and the boulders lose their white streaks. Shading changes everywhere, so 12 goldens were regenerated and reviewed (see [history](../history/README.md)). `render_imported` moved to 128², because its logo edges were within one pixel of the lavapipe outlier budget at 64².
- The HDR sky now lights the scene. A scene's sun `Light` should match the map's sun direction (the campsite's does, P12), and its intensity should be in proportion to the sky.
- Glossy scanned materials (the campsite rocks, at roughness 0.3–0.5) now reflect the sky everywhere, crevices included, because there's no ambient occlusion yet. Specular occlusion from an AO map would fix that.
- `sky_color`/`ground_color`/`intensity` alongside a map is now a load error. The campsite was the only scene doing it.
- The lighting uniform grows from 112 to 240 bytes. The fragment stage now samples 6 of 16 textures and 3 of 16 samplers, inside even downlevel limits.
- The static and skinned shaders share one fragment file, so lighting can't drift between them again.

## Revisit when

- A scene's environment changes often at runtime (time of day, many probes). CPU prefiltering at up to 0.1 s (release) per change is then too slow, and the GPU path (with its determinism story) or prefiltering at import is due.
- Content needs sharp mirror reflections. Raise the mirror level's size, or add reflection probes or SSR (rendering backlog).
- Materials gain an occlusion map. Add specular occlusion from AO (Lagarde's approximation) next to horizon fading.
- Multiple environments or local probes. They need a cube array and a per-draw probe index, which belongs with the bind-group restructure ADR-0030 deferred.
