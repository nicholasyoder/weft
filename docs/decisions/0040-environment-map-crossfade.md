# ADR-0040: Environment-map crossfade, two prefiltered maps mixed per frame in the shaders

- **Status**: accepted
- **Date**: 2026-12-02

## Context

Campsite M3 goes from day to dusk. On 2026-12-02 the user chose to crossfade from the day HDRI to a CC0 dusk HDRI. The alternatives were tinting the day map (its sun disc would stay 29° up) and a procedural sky (it loses the photographed sky). The sky, its diffuse irradiance and its specular reflections all have to fade together, or surfaces would be lit by a sky that isn't the one on screen.

What the engine had: `[environment]` with one `map` (ADR-0025), lit by image-based lighting prefiltered on the CPU (ADR-0031) into nine SH coefficients and a 128² × 6-mip specular cube. The cube is rebuilt only when the map's identity (hash plus clamp) changes, and intensity and rotation are uniforms. `EnvironmentSettings` is a `Resources` entry that every render path (`engine render`/`weft_render` through `Game::render_scene`, and `engine play`'s window loop) clones from the sim *each frame*. So a Rust system that writes it already changes the next frame. Lua scripts can't reach resources, only components.

Constraints: the blend changes every tick in a day cycle, so it has to be cheap (no prefiltering per change). With no second map and the blend absent or 0, every existing golden has to render byte-identically. Bad input fails with stable codes. It has to work in every render path. The skinned pipeline already uses all four bind groups.

## Decision

**Scene surface** (all in `[environment]`, all optional):

| Key | Meaning | Default |
|---|---|---|
| `map_b` | Second environment-map hash, the one the scene fades toward | none |
| `map_b_intensity` | `map_b`'s radiance multiplier | 1 |
| `map_b_rotation` | `map_b`'s rotation around +Y, in degrees | 0 |
| `map_b_lighting_clamp` | `map_b`'s lighting clamp | 16 |
| `map_blend` | 0 = only `map`, 1 = only `map_b`, linear between | 0 |

```toml
[environment]
map = "<day hash>"
map_b = "<dusk hash>"
map_b_intensity = 0.8
map_blend = 0.0        # a game system ramps this to 1
```

`EnvironmentSettings` gains the same five fields. A game system fades the sky by writing `map_blend` (and anything else) into the resource. The renderer re-reads it every frame.

**Per-map settings, not shared.** Each map gets its own intensity, rotation and clamp, and they don't inherit from `map`'s:

- *Rotation must be per map.* Two photographs put their suns at different azimuths. Each map has to be turned separately so its sun lines up with the scene's sun `Light`, which a day cycle also moves. A shared rotation would make one of the two suns wrong.
- *Intensity per map* normalizes two independently exposed HDRIs. A dusk map is often several stops darker or brighter than the day map, and the author fixes that once in the scene rather than in every frame of a system. A system can still scale both, since both are runtime-mutable.
- *Clamp per map* costs nothing, because each map is prefiltered separately anyway. The maps' suns differ: a disc on the horizon may want a different clamp, or none.
- *No inheritance*, so each key means one thing. If `map_b_intensity` defaulted to `map_intensity`, editing the day map's intensity would silently change the dusk map's too. Defaults are the engine's, the same as `map_*`.

**Load-time structure checks** (`SCENE_PARSE_ERROR`), extending ADR-0031's "a key that needs something absent fails" rule: `map_b` without `map`; any `map_b_*` key or `map_blend` without `map_b`; unknown keys, as before.

**Render-time value checks** (`RENDER_INVALID_ENVIRONMENT`, naming the key). Programmatic worlds and systems bypass the scene file, so these run every frame: `map_blend` non-finite or outside `[0, 1]`; `map_blend > 0` with no `map_b`; `map_b` with no `map`; a negative or non-finite `map_b_intensity`, a non-finite `map_b_rotation`, or a non-positive or non-finite `map_b_lighting_clamp`, through the same validator as `map`'s. A `map_b` that isn't an environment map, or isn't in the store, is `RENDER_ASSET_ERROR`, exactly like `map`. Both fail even at blend 0, because `map_b` is loaded as soon as it's set.

**GPU side.** Mixing happens in the shaders, with each map's resources resident:

- *IBL:* a second specular cube (same size and format as the first) at lighting binding 7, always allocated, so the lighting bind group never changes shape. `LightingUniforms` gains `ibl_b` (intensity, cos/sin of the rotation, blend) and `irradiance_sh_b`. `ensure_ibl` caches each slot by its own source (hash plus clamp). Ramping the blend, or changing either map's intensity or rotation, prefilters nothing. Changing one map re-prefilters only that slot.
- *When prefiltering happens:* `map_b` is prefiltered the first frame it's set, even at blend 0, so ramping the blend from 0 later never stalls a frame. A scene that knows it will fade sets `map_b` from the start.
- *Shading:* lighting is linear in the environment's radiance. So `pbr_fragment.wgsl` samples both cubes and both SH sets, each in its own rotated frame, and mixes the lookups with weights `intensity_a × (1 − blend)` and `intensity_b × blend`, which is mixing the two lit results. The sky shader does the same with a second equirect at sky binding 3. Uploaded equirects are kept by hash, two at most, so changing one map of the pair doesn't re-upload the other. Without `map_b`, `map` is bound in both slots.
- *Exact at 0:* both shaders put the second map behind a uniform `blend > 0` branch, and the one-map path keeps its arithmetic exactly (the final multiply by `map_intensity` becomes a multiply by a variable that holds it). All 17 golden scenes render byte-identically at 256² and 64² on radv and lavapipe against the previous binary.

**Memory.** Per `RenderContext`, always: the second specular cube, 21 840 texels × 6 faces × 4 B ≈ **0.5 MB** of GPU memory. While a `map_b` is set: its equirect with a full mip chain, about 4/3 × w × h × 4 B. For the campsite's 2K maps (2048 × 1024) that's **≈ 11.2 MB** more, the real cost, doubling the sky's GPU footprint. There's also a transient CPU cost when it loads: the decoded blob (8 MB for 2K) plus the prefilter's box-filtered copy, freed after. The lighting uniform grows from 240 to 400 bytes, and the sky uniform from 80 to 96. The fragment stage now samples 7 of 16 textures. Per frame with blend > 0: one more cube sample and one more SH evaluation per lit fragment, one more equirect sample per sky pixel.

## Alternatives considered

- **Mix the prefiltered data on the CPU and upload one cube per frame.** There'd be no shader changes, but that's 0.5 MB of RGB9E5 decode, mix and re-encode, and an upload, every frame the blend moves. It also can't mix two equirect skies of different sizes without a resample. GPU mixing costs two texture reads.
- **Re-prefilter a blended equirect when the blend changes.** ADR-0031's own revisit note already says 0.1 s (release) per environment change is too slow for a time of day.
- **Shared intensity, rotation and clamp.** One fewer set of keys, but wrong as soon as the two photographs' suns differ in azimuth, which they always do in practice. See above.
- **`map_b_*` inheriting `map`'s values.** Shorter scenes, but coupled keys. Rejected for clarity.
- **A list of N maps with N weights** (`maps = [...]`, `weights = [...]`). More general (day, dusk, night), but N cubes need a cube array and a per-weight loop, which is the bind-group restructure ADR-0030 deferred. Two slots cover a crossfade, and a longer cycle is a sequence of pairs: when the blend reaches 1, a system sets `map` to the old `map_b`, `map_b` to the next one, and the blend back to 0. (That swap re-prefilters both slots, a one-off stall at the boundary. See "Revisit when".)
- **Allocating the second cube only when `map_b` appears.** It saves 0.5 MB, but the lighting bind group would then be rebuilt on the change and need a dummy binding before it.
- **Exposing the blend to Lua.** Scripts only see components today, and adding resource access to the script API is a contract change of its own. The campsite's day cycle is a Rust system, which can already write the resource.

## Consequences

- The campsite can fade from day to dusk by ramping one number from a system. The dusk HDRI is `syferfontein_1d_clear_puresky` (2K, `4740687056bea3de…`), in the campsite's Poly Haven manifest. Wiring the day cycle is game-side work.
- Mid-blend, the two photographs are simply superimposed. Two suns at different elevations both show at partial strength, and two horizons that don't match would show as a double horizon. *(The suns no longer show: [ADR-0042](0042-sun-disc-at-the-directional-light.md) takes each map's sun out of the sky and draws one at the light.)* Pure-sky HDRIs with flat horizons, like the campsite's pair, avoid the latter, and a scene's sun `Light` is the author's to move.
- `inspect` doesn't show the environment: resources aren't part of the world dump, for `map_blend` as for every other `[environment]` value. A system's blend shows only in renders. *(No longer true: [ADR-0041](0041-scene-settings-in-the-world-dump.md) added `environment` to the dump.)*
- New fixture `tests/fixtures/hdr/test_dusk.hdr` (from `generate_test_sky.py --dusk`), and a new `render_environment_crossfade` golden.

## Revisit when

- A day cycle needs more than two maps at once, or swapping pairs at a boundary stalls visibly. Keep a small cache of prefiltered results by source, so a map moving from slot B to slot A is an upload rather than a re-prefilter, or move to a cube array.
- Lua scripts need to drive the environment. Add resource access (or an environment API) to the script host.
- Memory matters on a target device. Use a smaller second map (the dusk sky rarely needs 2K), or move environment maps to BC6H with the KTX2 item.
- The two maps' horizons visibly disagree in real content. That's an art call: pick better-matched maps, or add a horizon-preserving blend.
