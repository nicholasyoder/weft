# ADR-0071: Distance haze, analytic height fog applied per fragment

- **Status**: accepted
- **Date**: 2026-12-05

## Context

The trail's far slopes and the trees 200 m away were as crisp and saturated as the ones at 20 m, so the hill had no depth and the wood ended against the sky like a cut-out (*trail P10*). Real air between the eye and a far surface does two things: it absorbs and scatters the surface's light away (extinction), and it scatters the sky's and the sun's light toward the eye (inscatter). Together they're aerial perspective. Far ridges fade toward the color of the sky behind them, and they fade less higher up, where the air is thinner.

The constraints are the engine's usual ones. `render` is deterministic, and a reused context draws what a fresh one does (ADR-0058). Scene settings live in `[environment]` and appear in the world dump with every field, so a system can write them and `engine test` diffs them (ADR-0041). The campsite and the alley have to render byte-identically unless they opt in. The main pass is forward-shaded into an MSAA HDR target, resolved, then bloomed (ADR-0038) and tonemapped. It draws opaque, cutout (ADR-0048), blend stand-in, impostor (ADR-0069) and terrain (ADR-0070) surfaces, plus additive particles (ADR-0039). Light probes capture the scene from inside it (ADR-0054). And it had to fit one phase: volumetric light shafts are out of scope.

## Decision

### The settings: `[environment.haze]`

```toml
[environment.haze]
density = 0.0008          # extinction per metre at base_height; 0 (the default) is off
height_falloff = 0.015    # per metre: 1/e as dense every 1/falloff metres up; 0 is uniform
base_height = 0.0         # world metres where the extinction is `density`
start_distance = 20.0     # metres of clear air in front of the camera
color = "sky"             # or a linear radiance [r, g, b]
sun_scatter = 0.2         # 0-1: how much of the sun the haze scatters toward the eye
sun_anisotropy = 0.7      # Henyey-Greenstein g, strictly between -1 and 1
```

It's `EnvironmentSettings::haze`, a `Haze` in `engine-types`, beside the rest of the environment. It isn't a separate `[haze]` table or a component. Haze belongs to the air, like the sky and the ambient light: there's one per scene, and a day cycle that writes `map_blend` will want to thin the haze in the same system. Every field has a default, and `Haze::OFF` (density 0) is the default of the whole table. The world dump's `environment.haze` always carries all seven keys, `color` as `"sky"` or `[r, g, b]`, and a system's writes show there the tick they happen. `HazeColor` serializes both ways, so a dumped environment writes back as `[environment.haze]` unchanged.

### The model: exponential height fog, integrated exactly

The extinction at height `y` is `σ(y) = density · exp(−height_falloff · (y − base_height))` per metre. Along the ray from the camera at `o` to a surface at distance `d` in unit direction `v`, the first `start_distance` (`s`) is clear, and the optical depth over the rest is exact:

```
τ = σ(o.y + v.y·s) · L · (1 − e^(−k·v.y·L)) / (k·v.y·L),   L = d − s,  k = height_falloff
```

`(1 − e^−x)/x` uses the series `1 − x/2 + x²/6` for `|x| < 0.01`, so level rays and `k = 0` are exact and stable, and every exponent is clamped to ±80, so a camera far below `base_height` can't overflow. The transmittance is `T = e^−τ`, and the surface is drawn as `mix(inscatter, surface, T)`.

The inscatter has two terms:

- **The sky in the view direction** (`color = "sky"`). A far ridge should fade into the sky behind it: bluer overhead, paler and warmer at the horizon, brighter toward the sun. Each environment map gets a small table at load: 48 azimuths × 5 elevations (0°, 10°, 25°, 45°, 90°) of the map's upper hemisphere, blurred with a von Mises–Fisher lobe (κ = 64, about 10°) over a 128-wide downsample, so a cloud doesn't print onto a hillside. Directions below the horizon use the horizon row: haze is lit by the sky, not the ground. Each frame the CPU turns each map's table by its `map_rotation`, weights the two maps by their intensities and `map_blend` exactly as the IBL does, and resamples the result to a 24 × 5 world-space table in the lighting uniform (120 `vec4`s, 1.9 KB). The shader interpolates it bilinearly. The fallback gradient environment gets the same table from its gradient. With `color = [r, g, b]`, the table is that color everywhere.
- **The sun** (`sun_scatter`). The shadow-casting directional light's irradiance × `sun_scatter` × a Henyey–Greenstein phase with `g = sun_anisotropy`, so the haze glows a little toward the sun. It uses no shadowing: the haze isn't shaded by the canopy or by terrain (see *Revisit when*). Without a shadow-casting directional light, the term is zero.

The model is physically shaped but not a full atmosphere. `T` is the right transmittance for a single exponential layer. The inscatter takes the sky's radiance as what the air scatters toward the eye, which is exact for a uniform haze lit by that sky and a good stand-in otherwise. It's cheap: two `exp`s per fragment and four entries of a uniform table.

### Where it applies: per fragment, in the main pass

Haze is applied at the end of each main-pass fragment shader, in linear HDR, before the MSAA resolve, bloom and tonemap:

- **Opaque, cutout and double-sided meshes, skinned or not** (`fs_main`, `fs_mask` and their dithered crossfade twins): the lit color is hazed by its own world position.
- **The blend stand-in** (ADR-0048): the alpha multiply comes first, then the haze, so a far glass pane fades to the haze like the wall behind it, not to black.
- **Impostors** (ADR-0069): the lit card is hazed by its fragment's position on the card. The card is within the object's radius of where its pixels really are, which at the distances impostors draw is a fraction of a percent of `τ`.
- **Terrain** (ADR-0070): both terrain fragment shaders.
- **Particles** (ADR-0039): additive particles add light, so hazing them toward the inscatter would make every particle add the haze's color. Instead the vertex shader multiplies each particle's light by `T` at its centre, with no inscatter: a far ember dims and adds nothing.
- **Not the sky.** The sky pass draws the environment, which is already the view through the whole atmosphere. A surface hazed to `T = 0` matches the sky behind it at the horizon, because the haze's sky table is that sky blurred. A test renders a far wall against the sky and checks the seam.
- **Not light-probe captures** (ADR-0054). A probe captures a box a few metres across for the lighting inside it. Hazing those captures would fog the near walls' reflections twice: once in the probe, then again when the reflecting surface is hazed in the view.
- **Not shadow maps or depth-only passes.** Haze has no depth.

Because it runs before the resolve, MSAA averages hazed samples. That's what a surface's edge against a hazed one behind it should be. Bloom and the tonemap see the hazed HDR image, so a far lit window blooms less, as it should.

### Off is byte-identical: a pipeline constant

With density 0, haze has to cost nothing and change nothing. A uniform branch was the first version, and it wasn't enough: campsite and alley frames differed from the previous commit's in 1–3 pixels by one LSB. The driver's code generation changed around the new code even though it never ran (forcing the branch with `if (true)` showed the same thing). So the haze's code sits behind a WGSL `override HAZE: bool = false;`, and the main pass's pipelines are built both ways. The renderer keeps them keyed by `(samples, haze)`, and the frame's draw tables and interned pipeline ids by the same pair. A frame without haze runs exactly the shader it ran before haze existed. The campsite and the alley at ticks 60 and 400 are byte-identical to the commit before this one. The second set of pipelines is built only when a scene turns haze on, and a test checks that a reused context switching haze on and off matches fresh contexts.

### Failure codes

- `SCENE_PARSE_ERROR` at load: an `[environment.haze]` with an unknown key, or a `color` that isn't `"sky"` or three numbers.
- `RENDER_INVALID_ENVIRONMENT` at render, with the message naming `haze.<field>`: a negative or non-finite `density`, `height_falloff`, `start_distance` or `sun_scatter`, a non-finite `base_height`, a `sun_anisotropy` outside (−1, 1), or a negative or non-finite `color`. These are checked at render, not at load, because a system can write them too, and the renderer is the one place every write passes through. The other environment fields work the same way.

### Determinism

The haze sky tables are computed on the CPU in a fixed order from the stored map, and the per-frame table from the environment settings. The shader's arithmetic is a pure function of the uniform and the fragment's position. A haze test renders twice on fresh contexts and on a reused one.

## Alternatives considered

- **A fullscreen pass over the resolved depth.** It's the common approach and touches no material shader. But it reads one depth per pixel after the resolve, so MSAA edges between a near trunk and the far hill get one of the two hazes, and halos show along every silhouette against a hazed background. Cutout foliage, the bulk of the trail's edges, would show it worst. It also can't treat additive particles differently from the surface behind them. Fixing both would take a per-sample depth read and a particle path anyway.
- **Sampling the IBL's specular cube's blurriest mip for the inscatter color.** It needs no new table, but that cube's lower half is the ground (or `ground_albedo`, ADR-0045), and its blur reaches across the horizon, so the haze at the horizon would be darker than the sky right above it, a seam where a far slope meets the sky. The table blurs the upper hemisphere only.
- **Binding the sky's equirect (or a mip of it) to every material shader.** It would avoid a CPU table, but it adds a texture and a sampler to the shared bind group of every pipeline, mesh and terrain alike, for a color that varies slowly. 120 uniform `vec4`s carry it.
- **A separate top-level `[haze]` table or a `Haze` component.** A component would allow several hazes, which nothing needs. The scene has one environment, and haze is part of it.
- **A procedural sky model (Preetham, Hosek–Wilkie or Bruneton) to derive both sky and haze.** That's the right long-term answer for a moving sun, but the games' skies are HDR photographs, and the haze has to match them.
- **Haze in the light probes.** Rejected above: it would double-haze reflections.

## Consequences

- **Cost on the trail** (release, radv on an RX 9060 XT, 1280×720, medians of 15 frames on a reused context, two runs, haze off → on): start 21.1 → 21.4 ms, switchback 26.6 → 27.6, down 25.8 → 26.2, top 24.5 → 25.1, tread 15.6 → 15.5, walking 44.6 → 45.0. That's 0.3–0.9 ms where far surfaces fill the frame, and nothing at the tread, where everything is within the 20 m start. The first frame with haze builds a second set of main pipelines, lost in the first frame's load.
- **The trail** turns haze on, tuned subtle for a partly cloudy midday: about 13% at the top of the hill seen from the bottom, thinning by 1/e every ~67 m up, and clear within 20 m. Far slopes and the far wood lift toward the sky's pale blue, and near ground and shadows are unchanged.
- The campsite and the alley don't use haze and render byte-identically.
- The lighting uniform grows by 1.98 KB (4 `vec4`s and the 120-entry table), and the particle frame uniform by 32 bytes. Each environment map stores a 240-entry table.
- Every main-pass pipeline exists in a second variant once a scene turns haze on: one more set of pipeline compiles on that frame.
- The inscatter is the same along a ray's whole length: no light shafts, and the canopy doesn't darken the haze beneath it. In a dense wood, the haze between trunks is as bright as in the open.

## Revisit when

- Light shafts or volumetric lights are wanted (a dusk wood, a torch in a cave): a froxel volume with shadowed inscatter replaces the analytic integral and makes the haze's light shadow-aware.
- A canopy or a cliff should shade the haze under it: sample the sun's cascades along the ray, or at least at the surface.
- A procedural sky, or a sun that moves through a day: derive the haze color and the sky from one atmosphere model.
- A view needs its own haze (an underwater camera, a cutscene): move the settings, or an override of them, onto the `Camera`.
- Transparent surfaces are sorted and blended for real (rendering backlog): each layer should haze with its own depth, which the per-fragment approach already does.
