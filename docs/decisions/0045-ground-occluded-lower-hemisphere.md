# ADR-0045: A lit ground stands in for an environment map below its horizon, in the lighting only

- **Status**: accepted
- **Date**: 2026-12-02

## Context

After occlusion maps (ADR-0043), the campsite's props and rocks still looked pale blue on their sun-shadowed sides ([campsite P37](../../games/campsite/ROADMAP.md#pain-point-log)). Both of the campsite's HDRIs are Poly Haven "puresky" maps, which have no ground in them. Below the horizon they're still sky: the day map is bright blue down to −10° and still blue at −45°. Image-based lighting (ADR-0031) treats the whole sphere as light, so that lower half lit every vertical face from below. On the boulder it gave about 40% of a shadowed face's irradiance, and it also showed up in the prefiltered reflection. Real ground would bounce a dim brown. The play-test kept finding the blue bad, so P37 became a campsite M4 blocker.

What the engine had:

- IBL is prefiltered on the CPU (ADR-0031) into order-2 SH irradiance plus a 6-mip GGX cube for each map slot. A slot is re-prefiltered only when its source key (hash, clamp) changes, so a day cycle that ramps `map_blend` every tick (ADR-0040) only updates a uniform.
- `[environment]` is runtime-mutable. Every render path re-reads `EnvironmentSettings` each frame, and the campsite's `DayCycle` writes `map_blend`, the sun `Light` and the exposure every tick.
- `ground_color`/`sky_color`/`intensity` describe the hemisphere *fallback*, used without a map. A scene file that sets them alongside a map is rejected.
- The shadow-casting directional `Light` is "the sun" (ADR-0042). The lighting clamp keeps the map's own sun out of IBL.
- The direct-light BRDF is `albedo / π × E`, so a `Light`'s intensity is irradiance at normal incidence.

## Decision

**With `[environment] ground_albedo = [r, g, b]`, image-based lighting sees a uniform, lit ground below the horizon instead of the map's lower half. Its radiance is `albedo × (E_sun + E_sky) / π`, re-derived every frame. The visible sky doesn't change.**

**1. The ground's radiance follows the sun and the sky.** It's what an open, horizontal Lambertian plane of that albedo reflects:

- `E_sun / π = Σ color × intensity × max(−d̂.y, 0) / π` over every directional `Light` (the synthesized fallback light included). It's unshadowed: what a surface sees of the ground is mostly open ground. Point lights are local and left out.
- `E_sky / π` is the exact `∫ L · max(y, 0) dΩ / π` of each map's clamped upper half, measured once at prefilter time (`ibl::Ibl::sky_up`). It's weighted per frame exactly as the shader weights the two maps: each map's intensity, and `map_blend` when it's above 0.

So the ground darkens with the sun through a day cycle with no game code. At the campsite's dusk end (sun at 1°, intensity 0.15, dusk map at 0.25) the ground is about a tenth of its daytime radiance. A fixed ground colour would have stayed lit at dusk. It also follows the sun's colour and the sky's tint: under a very blue sky, a brown albedo gives only a mildly warm ground, which is right.

An *albedo* was chosen rather than a radiance because it's a property of the ground that an author can measure from the scene's own ground texture. The campsite's value is `forest_ground_06`'s mean linear albedo. A radiance would have to be re-picked for every time of day and exposure.

**2. A hard horizon, with the ground added in the shader.** With a ground, each map slot is prefiltered with every texel whose centre is below the horizon zeroed (`Equirect::zero_below_horizon`, before the SH projection and the cube). The slot's cache key gains a `ground` flag, so only turning the ground on or off re-prefilters. A new albedo, the sun and the blend change only a uniform. The shader then adds the ground after the crossfade and the maps' intensities:

- *Diffuse:* `ground × (1 − n.y) / 2`. That's the exact cosine-weighted share of a plane horizon below a surface, and it's linear in `n.y`, so no SH is needed. The zeroed map's SH is exact to order 2 for the same reason: a hemisphere step has no even bands above 0, and the clamped cosine's odd bands above 1 vanish. A uniform sky over a ground of the same radiance therefore lights exactly like a uniform sphere.
- *Specular:* `ground × lobe(y, lod)`, the share of the prefiltered lobe that falls below the horizon. `ibl::ground_lobe()` measures it once per process, by pushing a 0-above/1-below equirect through the *same* equirect → cube → GGX code every map goes through: 6 levels × 64 entries, packed into the lighting uniform. Entry `k` sits at `y = sign(s)·s²` with `s` linear in `k`, which spends the entries near the horizon, where the mirror level is a step. The shader interpolates linearly in `s` and between levels, like the cube's trilinear lookup. Sky plus ground then reproduces a seamless environment to within 4% at every level and direction (unit-tested), horizon included.

The cut is at the geometric horizon, `y = 0`, and it's hard: an infinite ground plane occludes there exactly, at any eye height that matters. The only softening is the cube's own resolution, about 0.7° at the mirror level, and the GGX lobe at higher roughness. A soft blend band would have been a free parameter with no physical meaning. It would also have broken the exact diffuse share and the clean lobe table.

**3. Lighting only. The visible sky keeps the map's lower half.** The sky is the photograph. A scene that shows the sky below the horizon (no ground geometry, or a cliff edge) would show a flat ground colour with a hard edge. That's a worse visible artefact than a little blue below a distant horizon, and the campsite's 400 m ground plane hides it anyway. The sun-disc removal (ADR-0042) is a sky-upload step and is untouched.

**4. It works with what's already there.**

- *Crossfade:* both slots are zeroed, and there's one ground, added after the mix, with the blended sky irradiance. Fading to a map of intensity 0 still leaves the sunlit ground lighting from below (tested).
- *Lighting clamp:* `sky_up` is measured on the clamped map, so the map's own sun isn't counted twice. The sun's share comes from the `Light`.
- *Occlusion, specular occlusion and horizon fading* (ADR-0043, ADR-0031) apply to the ground term as to the sky, since it's added before them.

**Scene surface**, in `[environment]`, added to `EnvironmentSettings` and so to the world dump (ADR-0041), as `null` when unset:

| Key | Meaning | Default |
|---|---|---|
| `ground_albedo` | Linear diffuse reflectance of the ground that replaces the map below the horizon in the lighting, each channel in `[0, 1]` | unset (the map's own lower half, as before) |

- Without a `map` it's `SCENE_PARSE_ERROR` at load, and `RENDER_INVALID_ENVIRONMENT` when a system sets it. The fallback environment already has a ground (`ground_color`), and the "a key that does nothing fails" rule (ADR-0031) applies. A wrong arity or type is `SCENE_PARSE_ERROR`.
- A channel outside `[0, 1]` or non-finite is `RENDER_INVALID_ENVIRONMENT`, naming the key, and it's checked every frame because a system can write it.
- Unset, the uniform's `ground.w` is 0 and the shader skips the term behind a uniform branch, so every existing scene renders byte-identically. All 19 goldens were checked against the previous binary, and so was the campsite with the key removed.

## Alternatives considered

- **Bake a fixed ground colour into the prefiltered maps.** This is the backlog's literal wording, and it's the simplest change. But the colour would be a radiance, fixed per map: it wouldn't darken or redden at dusk. Following the sun would mean re-running a map's whole CPU prefilter, far longer than a frame, on every tick of a day cycle. Splitting the ground out as a uniform term with a precomputed lobe keeps the per-frame cost at a few multiplies.
- **Reuse `ground_color`.** It's the fallback's *radiance*, scaled by `intensity`, and it's rejected alongside a map today. Overloading it as a map-mode reflectance would make one key mean two different units.
- **Derive the ground from the scene's geometry or ground material.** The engine doesn't know which entity is "the ground". Real terrain makes this a GI/probe problem, which belongs to the backlog's reflection probes and GI items.
- **A per-map ground** (`ground_albedo` and `map_b_ground_albedo`). Both maps sit over the same physical ground, so one albedo is right. The two maps' different light reaches it through `sky_up`.
- **A soft horizon band or a fade below it.** See above: it adds a parameter, it isn't physical for a plane, and it breaks the exact diffuse share.
- **Replace the visible sky below the horizon too.** See above. The lighting is what P37 is about, and the campsite never shows the lower sky.
- **Only the shadow caster lights the ground.** "The sun" is the shadow caster elsewhere (ADR-0042), but every directional light lights open ground, and leaving a fill light out would be arbitrary. The difference only matters in scenes with several directional lights.
- **Shadow the ground term by the sun's shadow** (the ground next to a rock is in the rock's shadow). This needs knowledge of the scene that IBL doesn't have. It's the job of SSAO/GTAO or probes, already in the backlog.

## Consequences

- On the campsite, the boulder's shadowed side goes from pale blue to its own warm rock colour: blue/red 1.29 → 0.97 over the face, about 30% darker, and not flat. At dusk the props lose the orange glow the dusk map's bright horizon band gave them from below, and a backlit rock facing the sunset reads as backlit. Screenshots are in [history](../history/README.md), Phase 41.
- A new golden, `render_ground`. Every existing golden and the campsite without the key render byte-identically.
- The lighting uniform grows by 1552 bytes (the ground vec4 plus the 96-vec4 lobe table). That's one write per frame, and it doesn't change the bind-group layout.
- Turning a ground on or off re-prefilters both slots, a one-time CPU cost like changing a clamp. The lobe table is built once per process on first use, through the same pipeline (one 512 × 256 step map), and only by scenes with a ground.
- The table is measured on a 512-wide source, the width every map of 2K or more is prefiltered from. Smaller maps have a blurrier horizon in their cube than the table assumes, so near-mirror reflections show a faint seam at the horizon. Fixture-sized maps only.
- Mirror-like reflections of the ground are a flat colour. That's right for "open ground", wrong for anything with structure.

## Revisit when

- A scene shows the sky below its horizon and the photograph's lower half looks wrong there. Draw the ground in the sky pass too, behind its own switch.
- The ground isn't open. A forest floor under a canopy, or a canyon, needs occlusion of the sky's and sun's share. That's probes or GI.
- Terrain arrives, or the visible ground differs a lot from one place to another. Derive the ground from probes rather than one albedo.
- A map's useful content sits below the horizon (an HDRI with a real, lit ground in it). Today that's "leave `ground_albedo` unset", but a blend of the map's ground and the albedo term could keep both.
- Sharp reflections matter (SSR, probes). The flat ground in reflections then needs real content.
