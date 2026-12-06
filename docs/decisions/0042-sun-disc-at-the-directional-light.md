# ADR-0042: The sun on screen is a disc at the shadow-casting light, and each map's own sun leaves the sky

- **Status**: accepted
- **Date**: 2026-12-02

## Context

Campsite M3's day cycle moves the sun `Light` from 29° up to the horizon while crossfading the day HDRI to a dusk one (ADR-0040). Both photographs' suns are clipped at RGB9E5's ceiling (65408). So at any blend strictly between 0 and 1, a few percent of either map is still a full-white disc. A second sun appears on the dusk map's horizon within seconds of the start, and the day map's sun stays 29° up until the last moments, with the light somewhere between them ([campsite P36](../../games/campsite/ROADMAP.md#pain-point-log)). The play-test made this an M4 blocker.

What the engine had: ADR-0031 already treats the sun as a `Light` and not part of the map. `map_lighting_clamp` (default 16) scales every map texel above it down to it before image-based lighting, and the clamp *is* the line between "the map's sun" and "the sky". The visible sky was never clamped. Every scene has at most one shadow-casting `Light`, which must be directional. The sky is a fullscreen pass drawn only when `[environment] map` is set, and its equirect is decoded and uploaded on the CPU (cached by hash, two at most).

Measured on the campsite maps (2048 × 1024):

- **Day** (`autumn_field_puresky`): 8 texels at 65408. 311 texels above 16 form a disc of about 1.8° radius around a 29°-up centre. Outside that the glow (aureole) falls off smoothly: about 10 at 2°, 5 at 2.8°, 2 at 5°, 1.5 at 10.5°, against a sky of about 1.2.
- **Dusk** (`syferfontein_1d_clear_puresky`): 5 texels at 65408, 0.9° up. 2018 texels above 16 form a 10° × 9° patch, the sunset's glow and horizon band, with values up to 1840 below the disc.

## Decision

**The sun on screen is a disc drawn at the shadow-casting directional `Light`. Each map's own sun is taken out of the visible sky, defined by the same clamp the lighting already uses.**

**1. Removing the map's sun.** `engine-render/src/sun.rs::remove_sun` runs on the CPU when a sky equirect is uploaded, so its bytes don't depend on the driver:

- *Clamp.* Every texel above the map's lighting clamp is scaled down to it, hue kept, exactly as the lighting does. With no texel above the clamp, nothing else happens. So a map whose bright features no `Light` stands for keeps them visible in the sky and the lighting alike: raise its clamp, as ADR-0031 already says.
- *Aureole.* Clamping alone leaves the day sun as a 1.8°-radius plateau at 16. Tone-mapped at the campsite's exposure that's still a white disc, and mid-cycle it read plainly as a second sun (seen in the first renders). So the symmetric glow around the sun is taken out too:
  - The *centre* is the excess-weighted centroid of the above-clamp texels within 20° of the brightest one.
  - The *profile* is the per-channel median of each one-texel-wide ring around the centre. Only texels above the horizon count (a pure-sky map's lower half is a dark stand-in for the ground), clipped texels are left out, and the result is made non-increasing outward.
  - Each texel within the *radius* is scaled by `profile(radius) / profile(angle)`. The symmetric glow drops to the sky around it, while asymmetric structure (a cloud, a horizon band) is dimmed in proportion rather than erased. The clipped texels themselves carry no information and become the sky at the radius.
  - The correction is full out to half the radius and eases (smoothstep) to exactly none at the radius, so the sky's slope doesn't break. A hard cut at 10° showed as a faint ring.
- *Radius.* `min(20°, the sun's elevation)`. A ring that crosses the horizon isn't measuring a symmetric aureole: it measures the sky's horizon gradient, and toward a low sun that gradient *is* the sunset. Applied to the dusk map, the full removal punched a blue hole with a hard dome edge into the sunset glow. Clamping alone leaves a warm glow that the light sets into, which is right. So a sun on or near the horizon is only clamped, and a high sun loses its aureole. No new key is needed: the rule follows from where the profile can be measured.
- The upload cache is keyed by hash *and* clamp, so changing a clamp re-uploads that map's sky.
- **Lighting is unchanged.** IBL keeps ADR-0031's plain clamp, so the aureole's energy still lights the scene, and every scene without a visible map sun renders byte-identically. Mirror reflections still show the clamped (not removed) map. That's invisible on the campsite's rough materials, and the specular-occlusion item will revisit reflections.

**2. The disc.** `sky_shader.wgsl` adds it to the sky radiance, behind a uniform `sun.w > 0` branch, so a scene without one is the old arithmetic:

- *Where:* `-direction` of the shadow-casting `Light`, re-read every frame like every `Light`, so a day cycle moves it. No caster, a non-directional caster (already an error), or a zero direction means no disc. One sun, because the shadow caster is already the engine's notion of "the sun", and a fill light shouldn't draw one.
- *How bright:* mean radiance `color × intensity × sun_disc_intensity / Ω`, with `Ω = 2π(1 − cos r)` (computed as `4π sin²(r/2)` for precision). So the disc delivers exactly the light's own irradiance, and its color is the light's: tied to the light, never authored separately. A half-degree disc at the campsite's day intensity 5 is about 75 000, clamped hue-preserving at 60 000 to stay inside `Rgba16Float` (tone mapping went white long before). At dusk (intensity 0.15) it's about 2200 × the warm light color: a white core with a warm bloom.
- *Shape:* solar limb darkening `1 − 0.6 (1 − μ)`, normalized by its disc mean `1 − 0.6/3` so the total is unchanged. The edge is antialiased analytically over one pixel's angular size (from `dpdx`/`dpdy` of the view direction), since the sky's fragment runs once per pixel and not per MSAA sample. A disc narrower than a pixel is drawn half a pixel wide and dimmed by the ratio of areas, so it keeps its energy and doesn't flicker at low resolution.
- *Only with a map.* The disc is part of the sky pass, which exists only with a `map`. Without one the background is the flat clear color, and the scenes without maps (most goldens) are untouched.

**Scene surface**, in `[environment]`, added to `EnvironmentSettings` and therefore to the world dump (ADR-0041):

| Key | Meaning | Default |
|---|---|---|
| `sun_disc_size` | Angular diameter in degrees, `[0, 90]`. 0 draws no disc | 0.53 (the real sun) |
| `sun_disc_intensity` | Multiplier on the disc's radiance, finite and ≥ 0. Below 1 lets a dim sun's color show through tone mapping | 1 |

- Either key without a `map` is `SCENE_PARSE_ERROR`, following ADR-0031's "a key that does nothing fails" rule, since there's no sky to draw it in.
- Bad values are `RENDER_INVALID_ENVIRONMENT`, naming the key, and they're checked every frame because a system can write them.

## Alternatives considered

- **Clamp the visible sky and nothing more** (the roadmap's literal wording). Rendered first. It fixed the "few percent is still a white disc" problem for the dusk map, but the day map's 16-level plateau still read as a hazy second sun at mid-cycle. It's kept as what happens to a sun on the horizon.
- **Inpaint the sun region (harmonic fill from its boundary).** Prototyped. The fill is flat where the true aureole is peaked, so it shows as a pale disc with a visible edge, and across a horizon it punches a hole in the horizon band.
- **A ring-minimum profile instead of the median.** That was the first implementation. The minimum undershoots the local sky, so the old sun position became a darker spot.
- **A separate `map_sun_radius` per map** (or a separate visible-sky clamp). It would work, but it adds two or four keys whose right value depends on the photograph. The elevation rule gets the campsite's two very different maps right with no keys. Revisit if a map needs it (below).
- **Re-draw the measured aureole around the light**, so the photograph's glow moves with the sun. That's attractive and keeps the photographic look, but it needs a per-map profile in the sky bind group and more machinery than P36 needs. Bloom already gives the disc a glow.
- **Rotate or warp each map so its sun follows the light.** Rotation only changes azimuth, and warping a photograph's sky distorts everything else.
- **A disc per directional light, or a `sun_disc` field on `Light`.** More general, but "the sun" is the shadow caster everywhere else in the engine, and a fill light drawing a disc would be the same bug as P36. Keeping the settings in `[environment]` also puts them in the dump for free.
- **An authored disc color or radiance.** That decouples the visible sun from the light, which is P12/P36's root cause. `sun_disc_intensity` is a multiplier on the light-derived value, not a replacement.
- **Do the removal in the shader** (`min(radiance, clamp)` after sampling). It's cheaper to change, but the clamp would then act on filtered mips, not texels, and the aureole profile can't be measured per pixel.

## Consequences

- The campsite shows one sun through its whole day cycle, always where the light comes from (renders in [history](../history/README.md), Phase 38). P36 is closed pending the play-test.
- Every map whose sun is above its clamp loses it from the sky. Two goldens moved on purpose: `render_skybox` (its sun is now the 0.53° disc at its matching `Light`) and `render_environment_crossfade` (no caster, so no sun at all). The other 15 render byte-identically at 64² and 256². Tests that used a fixture map's sun as an orientation marker now raise the clamp to keep it, which also tests that path.
- Uploading a map costs one more pass over the equirect (decode, clamp, re-encode), plus two passes over the rows within 40° of the sun (about 0.9 M texels for a 2K map). That happens once per map and clamp, next to the mip chain the upload already builds.
- Mirror-like reflections still see the clamped map sun at 16, not the disc. A glossy floor shows a highlight from the directional light's specular term, not a reflected disc.
- The disc is drawn only by the sky pass. A scene without a map has no visible sun.

## Revisit when

- A map's sun sits a few degrees up with a wide aureole that the elevation rule cuts short, or a map's bright non-sun feature sits near its sun. Add a per-map removal radius (`map_sun_radius`, `map_b_sun_radius`).
- A procedural sky or a no-map scene needs a visible sun. Draw the disc without a sky pass (a far-plane quad), or with the procedural sky.
- Sharp reflections matter (reflection probes, SSR, or a mirror-level IBL cube). Draw the disc into what's reflected too, and take the aureole out of the specular cube.
- The disc needs to look like more than a bloomed disc (lens flare, a photographic aureole that follows the light, atmospheric reddening on its own). Reuse the measured profile from `sun.rs` around the light.
