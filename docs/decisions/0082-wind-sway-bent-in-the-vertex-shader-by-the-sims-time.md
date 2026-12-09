# ADR-0082: Wind sway, bent in the vertex shader by the sim's time

- **Status**: accepted; its motion (the bend's signal, the flutter and the `Sway` fields) superseded by [ADR-0083](0083-wind-sway-a-placement-bend-and-per-piece-detail.md), the rest stands
- **Date**: 2026-12-08

## Context

The trail's wood stood perfectly still: 1,399 firs, a thousand saplings, thousands of ferns and grass patches, not a needle moving on a breezy day (*trail P17*, an M3 blocker). Foliage that never moves reads as a photograph. The fix is the usual one for real-time foliage: bend the vertices in the vertex shader. That leaves several choices: what drives the motion, who opts in, and how every pass that draws a mesh agrees on where it is.

The constraints are the engine's. `render` is deterministic per world: the same world at the same tick draws the same pixels, and a reused context draws what a fresh one does (ADR-0058). Scene settings live in `[environment]` and show in the world dump with every field, so a system can write them (ADR-0041). The campsite and the alley render byte-identically unless they opt in, which haze showed needs a pipeline constant, not a uniform branch (ADR-0071). The same mesh is drawn by the main pass, its dithered level-of-detail crossfade (ADR-0068), cutout pipelines (ADR-0048), the sun's cascades and local lights' shadow views (ADR-0051, ADR-0076), impostor cards (ADR-0069) and scatter placements without entities (ADR-0078), and all of them must bend it alike, or a fir's shadow would stand still under a swaying crown. Culling tests a mesh's bounds, which a bent mesh leaves. And the shadow layers are kept between frames while nothing they draw has changed (ADR-0058), which a swaying caster breaks on every tick.

## Decision

### The wind: `[environment.wind]`

```toml
[environment.wind]
strength = 0.3            # 0 (the default: still) to 1, the strongest wind a Sway is tuned for
direction = [0.8, 0.6]    # [x, z] it blows toward; normalized; 0 by 0 is an error
gust = 0.5                # 0-1: how much weaker the calm between gusts is
gust_size = 40.0          # metres across a gust, 1-10,000
gust_speed = 6.0          # metres a second the gusts travel downwind
```

It's `EnvironmentSettings::wind`, a `Wind` in `engine-types`, for the reasons haze is (ADR-0071): there's one per scene, it belongs to the air, and a day cycle writing the environment should be able to raise it. The world dump's `environment.wind` always has all five keys. Unknown keys fail at load (`SCENE_PARSE_ERROR`); values out of range fail at render with the message naming `wind.<field>` (`RENDER_INVALID_ENVIRONMENT`), since a system can write them too.

Strength is a fraction, not metres a second, on purpose: each mesh says how far it bends in the strongest wind, so the wind can't push a mesh further than its own `Sway` allows. That keeps the culling pad static (below) and puts tuning in the asset, where the plant's size and stiffness are known.

### The opt-in: a `Sway` component

```toml
components.Sway = { base = 1.5, height = 17.3, bend = 1.05, flutter = 0.12, frequency = 0.22 }
```

In the mesh's own space and metres, scaled by its `Transform`: a vertex `y` up moves downwind by `bend · ((y − base) / height)²` at strength 1; nothing at or below `base` moves (a rooted trunk), the point `height` above it moves `bend`. `flutter` shakes each vertex a little on its own phase at five times `frequency`, growing linearly with height: needles and fronds. `height` and `bend` are required, `base` defaults to 0, `flutter` to 0 and `frequency` to 0.4 Hz. Load checks (`SCENE_COMPONENT_ERROR`): a positive `height`, `bend` and `flutter` in [0, `height`], a finite `base`, `frequency` in 0.05–5 Hz, no unknown keys. A world built in Rust gets the same checks at render (`RENDER_INVALID_SWAY`, `context.entity`).

It needs a `Transform` and a `MeshRef`, and excludes `Animator` (`SCENE_COMPONENT_CONFLICT`): a skinned mesh is posed by its joints, and its culling bounds come from them (ADR-0065). A skinned `MeshRef` with a `Sway` built in Rust is `RENDER_INVALID_SWAY`.

A `Sway` belongs to a **placement**, like `Scatter` and `Grounded` (ADR-0074, ADR-0078): on a multi-part instance, or on a part that places a kit's module, it reaches every entity the placement spawns, an outer frame's fields winning, and a part override can't set it. A fir is four meshes (bark, trunk, twigs, dead branches) that must bend as one, and the kit's module is generated; the trail writes the `Sway` once, on the part placing the module.

It's a separate component, not a `MeshRef` field, so that every existing dump and scene stays as it was, and so a script can add or remove it like any other component (ADR-0080).

### The motion: a function of the sim's time

The renderer is given the world's time, `tick × dt` (`RenderContext::set_sim_time`, `render_scene_to_png`'s `sim_time`, the windowed loop's each frame). Never the wall clock: `render --ticks 60` draws the same pixels every run, and the next tick other ones. The bend, per vertex (`sway` in `draw_bindings.wgsl`):

- **Gusts**: two sine fronts, `gust_size` and 0.53 of it across, slanted differently, moving downwind at `gust_speed`, evaluated at the entity's origin. The strength there is `strength · (1 − gust · (1 − g))` with `g` the front's 0–1 height. Their phases are taken on the CPU in `f64` modulo a cycle, so they're exact however long the sim has run.
- **Lean and rock**: the lean downwind is `0.65 + 0.35 · sin` of the sway's frequency, never upwind, so a breeze leans the wood the way it blows. A cross-wind rock of 0.2 at 1.375 times the frequency keeps it from being a pendulum.
- **Phase**: each entity's own, a hash of its origin's position (4 cells a metre). Neighbours don't rock in step. A scatter's placement is phased by its own origin, so it sways exactly as an entity at that placement would.
- **Flutter**: at 5, 6.25 and 4.375 times the frequency on three axes, phased per vertex by its local position.
- **Drop**: the point sinks by `lean² / 2y`, at most half the lean, so a stem keeps roughly its length rather than shearing.

Times are taken modulo a period of 4,096 s, so `f32` keeps sub-millisecond precision forever. Every frequency is rounded to a multiple of 1/512 Hz, and every shader multiple is a multiple of an eighth, so every wave completes whole cycles in the period and the wrap is seamless.

### Every pass bends it alike

- **Main pass**, opaque, cutout, double-sided, and the dithered crossfade between levels: `vs_main` adds the displacement to the world position under `WIND`.
- **Shadow views**: the depth-only and cutout shadow shaders add it too, so a fir's shadow sways under its crown. A swaying caster isn't eligible for the shared depth-only pipeline; it gets its own.
- **Impostors**: the card is bent coherently with the mesh it stands in for. The `Sway` is converted to the impostor's unit-sphere space (`base`, `height` and `bend` over the radius, relative to the sphere's centre), the card's corners bend by their height, and the vertex's offset is passed to the fragment, which shifts the world position it lights, hazes and shadows by the same amount. No flutter on a card: it has four vertices.
- **Scatter placements**: each placement is its own instance with its own model matrix, so its phase and gusts are those of its own origin.
- **Light probes see the world still**: their captures are for lighting a room's reflections and are recaptured only when something they see moves (ADR-0054). A swaying mesh doesn't trigger recaptures.

### Off is byte-identical: a `WIND` pipeline constant

As for haze, a uniform branch isn't enough to keep frames byte-identical, so the sway code sits behind `override WIND: bool = false;`. A pipeline is built with it only for a mesh that has a `Sway` while the scene has wind (`MeshPipelineKey::sway`, the frame's variant key `(msaa, haze, wind)`); every other pipeline compiles exactly as before, and the original arithmetic is kept in the `else` path (the shadow shader's `view_proj · model · pos` association included). A mesh with a `Sway` in still air gets the material and pipeline it had before. The swaying shadow pipelines are built the first frame a scene has wind. The campsite and the alley at ticks 60 and 720 are byte-identical to the previous binary, with identical `stats`.

### Culling allows for the bend

A swaying mesh's bounds are grown, in every direction, by `Sway::reach(top)` (`1.05 · bend · h² + 1.5 · flutter · h` at the mesh's top, a bound on the shader's displacement), whatever the wind is now, since strength never exceeds 1. The pad is in the mesh's space before the model, so scaled placements and scatter cells pad by their own scale. Pixels never pop as a crown leans into view. The cost: a mesh with a `Sway` in still air can be tested by a view that would have culled it, so `stats` counts may differ from the same world without one; its pixels don't. Level-of-detail selection uses the sphere unpadded: a mesh's level doesn't depend on the wind.

### Shadow layers, and far cascades in steps

A shadow layer is kept while its view and the stamps of what it draws are unchanged (ADR-0058). A layer that draws a swaying caster adds its wind's words to the stamps, so it's redrawn when the wind or its time moves, and kept otherwise (a paused sim, frames between ticks). Standing still in the wind, that would redraw every cascade on every tick, as walking does. So a sun cascade's swaying casters bend at the sim's time **held for a step**: 1 tick for the nearest cascade and for local lights, 2, 4 and 8 for the cascades beyond, staggered (the 4-tick steps start on ticks ≡ 1 mod 4, the 8-tick ones on ticks ≡ 3 mod 8) so they seldom redraw on the same tick. The far cascades' texels are tens of centimetres to metres across and barely resolve the bend; their shadows lag the meshes by at most 8 ticks of a slow sway. It's a function of the time alone, so a frame is still a pure function of its world and tick.

## Alternatives considered

- **Wall-clock time.** It's what most engines do and it would sway even in a paused sim. It would make `render` depend on when it ran, and `--frames` repeats non-repeatable. The sim's time makes a frame a function of its world and tick, and a test can render two ticks and diff them.
- **Wind as metres a second, with stiffness per mesh.** More physical, but then nothing bounds the bend but the scene's wind, and the culling pad has to follow the wind (and every kept view's bounds change when it does). A 0–1 strength against a per-mesh maximum keeps the pad static and the tuning in the asset.
- **Baked per-vertex weights (vertex colors or a second UV set, as in SpeedTree or Unreal's pivot painter).** Better bending, branch by branch. But the imported Poly Haven kits have no such channel, the importer would need a bake step and the mesh format a new attribute, and the height-squared profile already reads well for firs, saplings, ferns and grass. It stays open: a weight channel could scale the same function.
- **A field on `MeshRef`.** It would change every `MeshRef` in every dump, and a part override would set it on one mesh of a fir rather than all four.
- **Sway everything in the scene's wind.** Rocks and logs mustn't move. Opt-in per thing.
- **A uniform branch instead of the override constant.** ADR-0071 showed it changes the generated code and breaks byte-identity even when never taken.
- **Redrawing every shadow layer each tick in wind.** Simple and exact, but standing in the wind costs what walking does (~8 ms of GPU at the trail's start). Holding far cascades for 2–8 ticks roughly halves it, and the far shadows' lag is invisible at their resolution.
- **Swaying light probes.** They'd be recaptured on every tick (~0.2 s each on the alley).

## Consequences

- **Cost on the trail** (release, radv on an RX 9060 XT, 1280×720, `render --frames 30`, five cameras, GPU frame medians; the previous binary → this one with the trail's breeze): standing 10.1–15.0 → 10.7–15.2 ms (main pass +0.1–0.6 ms for the vertex work), walking 18.7–22.2 → 19.6–23.4 ms (shadows +0.25–1.5 ms, `cull` +0.1 ms for the padded bounds). `render --frames` repeats one tick, so it can't show what standing in a moving wind costs; from the per-cascade times, it's the nearest cascade every tick and the others in steps: ~4.6–5.4 ms of shadow on average, 5.4–6.2 ms on the worst tick, against 0 for a still wood and 7.7–10.1 ms walking.
- **The trail** opts in its firs, saplings, ferns and grass (`hillside.py`'s `SWAY`) and a breeze of 0.3 toward the south-east with gusts: a big fir's crown leans ~0.3 m and rocks slowly, the ground cover stirs. Moss, rocks and deadwood don't move.
- The campsite and the alley don't use wind and render byte-identically.
- `ViewUniform` grows by 48 bytes (the wind frame), `MaterialUniform` by 32 (the sway). A swaying mesh draws through its own pipeline variant, so a scene's draw classes split by sway.
- A world with a `Sway` and no wind can count a few more instances as tested in `stats` (the padded bounds); its pixels are unchanged.
- The bend has no physics: colliders don't move, and a fir's trunk collider stays put (its first 1.5 m don't bend anyway).
- The bend is by height alone: a fern's fronds, which spread sideways more than they rise, move by their height above the ground, and a branch tip and the trunk at its height move alike.

## Revisit when

- A plant needs branch-level motion (a broadleaf tree, a palm): add a per-vertex weight or pivot channel at import and feed it to the same function.
- Colliders should move with what they belong to (a sapling the player brushes): that's physics, not this.
- The sun's cascades are redrawn every tick anyway (a moving sun, a day cycle): drop the stepped times.
- Wind must vary by place beyond gusts (a sheltered hollow, a ridge): a wind field texture over the terrain in place of the two fronts.
- Interactive foliage (the player pushing through ferns): a displacement source per character, added to the same offset.
- Probes in a windy outdoor scene look wrong for the still world they captured: recapture them on a slow schedule with the wind.
