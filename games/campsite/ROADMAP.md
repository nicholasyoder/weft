# Campsite — vertical slice roadmap

A small sunlit clearing with a stone fire pit, a bench, a crate and a barrel, and a few boulders, built from CC0 Poly Haven scans and walked in first person. It exists to steer the engine. The game is only as big as it needs to be to show what Weft is missing.

```
cargo build -p engine-cli --bin engine
python3 tools/asset-fetch/polyhaven.py games/campsite/assets-src/polyhaven.toml --assets-dir games/campsite/assets
python3 tools/asset-fetch/direct.py games/campsite/assets-src/audio.toml --assets-dir games/campsite/assets   # needs ffmpeg + numpy
cargo run -p campsite                                  # play: mouse or arrows look, WASD walks, Shift jogs, Space jumps, E picks up firewood, Esc quits
cargo run -p campsite -- mix --to amb.wav --ticks 3600 # one minute of the ambience, headless
cargo run -p campsite -- render --to shot.png          # one headless frame, 1280x720
cargo run -p campsite -- inspect --format json         # any `engine` subcommand, over the game's registry
cargo run -p campsite -- mcp                            # the MCP tools over stdio, same registry
```

## How this roadmap relates to the engine's

There are two lists, and each one has its own job:

- **This file** holds the game's milestones and a **pain-point log**. That's anything that was hard, impossible, ugly, or slow while building the game.
- **[`/ROADMAP.md`](../../ROADMAP.md)** stays the single plan for engine work. Engine work is never tracked here.

The loop:

1. Work the next game milestone until something hurts.
2. Log it below with an ID (`P<n>`), what happened, and how bad it was.
3. Triage it: **engine** (add or reorder an item in `/ROADMAP.md`, tagged with the pain-point ID, and list it under "Unblocked when" for the milestone it blocks), **game** (fix it in this crate), or **accepted** (live with it, and say why).
4. When the engine item lands, re-run the game, take a new screenshot, and close the pain point.

A milestone is done when its screenshot or behavior is reviewed, not when its code compiles. That's the same bar as the engine's ground rule 5.

## Milestones

**Now:** M3. M2 was signed off on 2026-12-02 after a play-test. M3's engine blockers (in [`/ROADMAP.md`](../../ROADMAP.md)'s Now section, under "Unblocks campsite M3") have all landed, and its game-side work is under way: firewood is done, the fire is next. Each milestone lists exactly what has to land first, under "Unblocked when". Engine items use the same bold names as [`/ROADMAP.md`](../../ROADMAP.md), whose **Now** section is grouped by the milestone it unblocks. When an engine item lands, tick it here too.

### M0 — Scaffold ✅

Crate, first-person controller, manifest-driven CC0 assets, headless render, baseline screenshot ([`screenshots/2026-12-01-baseline.jpg`](screenshots/2026-12-01-baseline.jpg)), first pain-point pass.

### M1 — Looks right in daylight ✅

Signed off 2026-12-01 on the side-by-side review: [`screenshots/2026-12-01-pcf.jpg`](screenshots/2026-12-01-pcf.jpg) vs. [`screenshots/2026-12-01-baseline.jpg`](screenshots/2026-12-01-baseline.jpg). Known leftovers are tracked as P15, P16 and P17.

Lit by the sky, a tiled ground, no jaggies, soft shadows. Judge a new screenshot side by side with the baseline.

Unblocked when (engine, in `/ROADMAP.md` Now order):
- [x] **Material UV transform** (P2)
- [x] **Storage-buffer light list** (a prerequisite of IBL)
- [x] **Image-based lighting** (P1)
- [x] **Anti-aliasing: MSAA** (P3)
- [x] **Soft shadows (PCF)**

Game-side work for M1, all done: the ground tiles every 2 m (P2), the sun `Light` points away from the HDRI's sun, with an intensity in proportion to its sky (P12), and the ground plane is 400 m across (`scale = 100`, `uv_scale = [200, 200]`), so its edge sits ~200 m out, under half a degree below the horizon, where it reads as the horizon rather than a plane's corners (P11's stopgap; real terrain isn't needed for M1). Latest screenshot: [`screenshots/2026-12-01-pcf.jpg`](screenshots/2026-12-01-pcf.jpg).

### M2 — Feels right to walk ✅

Signed off 2026-12-02 after the user played it: walking, the controller and the ambience all felt right. The one new issue was shadow edges jittering as the player moves, logged as P29 and fixed the same day. P18 and P24–P28 are still open.

Colliders that match the meshes, no floating or sinking props, comfortable controller tuning at real scale, and ambient audio (wind, birds; audio playback already exists).

Unblocked when (engine, in `/ROADMAP.md` Now order, under "Unblocks campsite M2"):
- [x] **Collider offsets and a cylinder shape** (P7)
- [x] **Prefabs / templates** (P6)
- [x] **Character-controller settings and a half-space collider** (P23; found while tuning the walk, not a blocker beforehand)

Game-side work for M2, done 2026-12-02. Screenshot: [`screenshots/2026-12-02-m2.jpg`](screenshots/2026-12-02-m2.jpg), the same view as M1's from the settled 1.665 m eye.

- **Colliders**: every prop's collider was re-audited against its mesh (sizes from P7's bounds, all standing on the ground, `prop_colliders_sit_on_the_ground`), and a new test walks and jogs at every prop: the capsule reaches each one, never gets inside any, and never climbs onto one. The ground's collider is now a half-space (P23). Every prop is a prefab placement (`scenes/props.toml`), so re-placing one is a one-line `Transform` edit.
- **Controller** (`src/first_person.rs` documents every number): walk 1.4 m/s; Shift jogs at 3.5 m/s, forward only; 8 m/s² to speed (walking pace in 0.18 s) and 12 m/s² to a stop (8 cm from a walk); 2 m/s² of air control; gravity 9.81 m/s²; a 0.4 m jump (2.8 m/s, 0.57 s in the air) that needs a fresh press; eye at 1.665 m on a 1.8 m × 0.3 m capsule; mouse at 0.00115 rad/count (the Source default), arrows at 100°/s. Bumps under ~9 cm are walked over; anything taller is jumped (step-up is off, P24). Mouse look now gets all its motion, once (P22).
- **Ambience** (`assets-src/audio.toml`, all CC0 from Freesound): wind in the trees as a seamless 135 s loop, and a great tit, a chaffinch and a blackbird calling every 4–14 s at random distances (`Birdsong`, seeded, so `mix` is reproducible). A one-minute mix peaks at −5 dBFS with no clipping and sits around −33 dBFS RMS. Birds come from nowhere in particular (P25).

What to judge in the play-test: walking and jogging pace across the ~10 m clearing, how starts and stops feel (snappy vs. icy), mouse sensitivity (`FirstPerson.mouse_sensitivity` in the scene changes it), the jump, sliding along the rocks and round the fire pit, and whether the wind and birds sit at a comfortable level (`volume` on the `wind` and `birds` entities, or `[audio]`'s master).

### M3 — A tiny bit of game

Gather a few pieces of firewood, then light the fire as the sun sets. The fire is a flickering point light plus particles plus emissive embers, and the scene moves from day to dusk.

Unblocked when (engine, in `/ROADMAP.md` Now order, under "Unblocks campsite M3"):
- [x] **Emissive materials**: glowing embers, and the first thing bright enough for bloom to catch ([ADR-0037](../../docs/decisions/0037-emissive-materials.md))
- [x] **Bloom**: the embers, flames and fire-lit highlights glow instead of clipping to flat shapes ([ADR-0038](../../docs/decisions/0038-energy-conserving-bloom.md); `Camera.bloom`, try ~0.06)
- [x] **Particles (additive)**: the flames and sparks ([ADR-0039](../../docs/decisions/0039-additive-particles-as-a-function-of-age.md); a `ParticleEmitter` with `emitting = false` that the fire system switches on, plus `[[system]] name = "particles"`; `crates/engine-cli/tests/fixtures/scenes/render_particles.toml` is a starting point)
- [x] **Environment-map crossfade**: the sky fades from the day HDRI to a CC0 dusk HDRI, its lighting with it ([ADR-0040](../../docs/decisions/0040-environment-map-crossfade.md); `[environment] map_b` + `map_blend`, ramped by a system writing `EnvironmentSettings`. The dusk map is `syferfontein_1d_clear_puresky` at 2K, already in `assets-src/polyhaven.toml`: `map_b = "4740687056bea3de83f31b30c26a1093fd555ed11996a4277870060d95352f25"`. Its sun is a disc on the horizon, 0.9° up at atan2(z, x) ≈ 36°, so the sun `Light` can sink in place)

The sky's change to dusk was decided 2026-12-02: crossfade to a dusk HDRI (over tinting the day map, whose sun disc would stay 29° up, or a procedural sky). The two HDRIs' horizons may not match mid-blend; judge that at review.

Already in the engine, so not blockers: point lights (windowed inverse-square falloff with a `range`), and every `Light`, `Material`, `Camera` and `[environment]` value is re-read each frame, so a system can flicker or fade them; `PhysicsState::cast_ray` for looking at a log (sensors are hit, and the character walks through them); despawn (physics, render and audio all evict); screen-space `Text` for a prompt and a counter; keyboard input (`Input::is_held`); and an `AudioSource` with `playing = false` that starts when a system sets it.

Game-side plan:
- **Firewood**: a few log prefabs around the clearing with sensor colliders, so the camera's ray finds them and the player walks through them rather than needing step-up (P24). Looking at one within ~2 m shows a `Text` prompt; a fresh press of **E** (edge-tracked like the jump) despawns it and counts it in a corner `Text`. E rather than a click, so mouse buttons (P13) don't block M3.
- **The fire**: with the wood gathered, E at the fire pit lights it. That spawns or enables the fire's parts: a point `Light` whose intensity and color a system flickers from the seeded RNG, ember logs whose `emissive` pulses with it, a particle emitter, and a CC0 crackle loop (`AudioSource` set playing).
- **Day to dusk**: a game `DayCycle` component, dumped so `inspect` shows the time of day (the environment it writes is in the dump's `environment` key, [ADR-0041](../../docs/decisions/0041-scene-settings-in-the-world-dump.md)), drives the sun's direction, color and intensity down to the horizon, with `map_intensity` and `Camera.exposure`, plus the environment-map blend from day to dusk.
- **Accepted for M3, judged at review**: point lights cast no shadows, so firelight reaches props on the far side of the bench and barrel (rendering backlog); the crackle isn't positional and its volume is fixed once started (P25, audio backlog); HUD text is placed in pixels for the default 1280×720 window.

Game-side work for M3 so far:

- **Firewood**, done 2026-12-02. Screenshot: [`screenshots/2026-12-02-m3-firewood.jpg`](screenshots/2026-12-02-m3-firewood.jpg), standing 1.4 m from the first log and looking down at it, prompt up. Four logs lie around the clearing (`firewood` to `firewood_4`, none in the pit), each a `firewood` prefab in `scenes/props.toml`: Poly Haven's `dead_quiver_branch_02`, a 53 cm weathered log scanned on its end, which the prefab's `Transform` lays on its side with its lowest point on the ground, so a placement is a position and a yaw. Its collider is the mesh's bounds as a sensor box: `PhysicsState::cast_ray` from the eye finds it, and the player walks straight through it (no step-up needed, P24). `src/firewood.rs`: `firewood_system` runs after `first_person_camera`, casts the view ray up to `Gatherer.reach` (2 m from the eye, so a log is picked up from about 1.3 m away, looking down at it), shows `[E] Pick up firewood` just below the centre of the view, and on a fresh press of E (edge-tracked like the jump; E held while turning onto a log doesn't take it) despawns the log and counts it in the top-left `Firewood n/4`. The player's `Gatherer` (`reach`, `gathered`, `total`, `use_held`) is dumped, so `inspect` shows progress. **Hook for the fire**: `Gatherer::all_gathered()` (`gathered == total`, `total > 0`), read off the `FirstPerson` body. `tests/firewood.rs` covers the prompt in and out of reach and looking away, one log per press, the counter, the log leaving the world, the renderer's drawables and physics (the same ray then hits the ground), walking through a log at standing height, and a playthrough that walks round the clearing and gathers all four. New pain points: P30–P32. To judge at review: the scan is pale desert deadwood rather than split firewood (P31), and there's no crosshair, so a log is aimed at with the centre of the view.

### M4 — Ship it

A standalone build someone else can run.

Unblocked when:
- [ ] Packaging (ship-readiness backlog)

## Pain-point log

Severity: **high** blocks a milestone or badly hurts the look; **med** is real friction with a workaround; **low** is a papercut.

| ID | Found | Pain point | Sev | Triage |
|---|---|---|---|---|
| P1 | M0 | Bumpy, normal-mapped surfaces (ground, rocks) get a white "wet" sheen. The hemisphere-ambient specular term is `fresnel × sky`, and it ignores roughness, so perturbed normals near grazing angles reflect the full sky. Confirmed: with ambient intensity 0, the sheen disappears. | high | **closed.** engine → "Image-based lighting" ([ADR-0031](../../docs/decisions/0031-cpu-prefiltered-image-based-lighting.md)). Roughness-aware Fresnel and horizon fading took the sheen off the ground entirely; see [`screenshots/2026-12-01-ibl.jpg`](screenshots/2026-12-01-ibl.jpg) vs. the UV-tiling shot. The boulders lose their white streaks, and what's left on them is P15 |
| P2 | M0 | No UV tiling. `Material` has no UV scale, and the built-in plane has one 0..1 tile, so a 1K ground texture is stretched over 40 m and looks blurry. | high | **closed.** engine → "Material UV transform" ([ADR-0028](../../docs/decisions/0028-material-uv-transform.md)). The ground now tiles every 2 m; see [`screenshots/2026-12-01-uv-tiling.jpg`](screenshots/2026-12-01-uv-tiling.jpg) vs. the baseline. The finer grain also shrinks P1's sheen from blotches to sparkle, but doesn't fix it |
| P3 | M0 | No anti-aliasing. Prop edges are visibly jagged at 1280×720. | med | **closed.** engine → "Anti-aliasing: MSAA" ([ADR-0032](../../docs/decisions/0032-msaa-on-the-hdr-target.md)). 4× by default. The bench's legs, the fire-pit stones, the barrel's rim, and the ground's far edge against the sky are smooth; see [`screenshots/2026-12-01-msaa.jpg`](screenshots/2026-12-01-msaa.jpg) vs. the IBL shot. Shadow edges were still stair-stepped until the PCF item ([ADR-0033](../../docs/decisions/0033-fixed-kernel-pcf-soft-shadows.md)) softened them; see [`screenshots/2026-12-01-pcf.jpg`](screenshots/2026-12-01-pcf.jpg) |
| P4 | M0 | `engine render` / `inspect` / `test` / `run` and the MCP tools only know the engine's built-in components, so they can't load a game's own scene. The game has to hand-roll its own `render` path and argument parsing, and an agent can't drive the game through the documented CLI/MCP surface at all. | high | engine → "game-registry-aware CLI/MCP" item. **Closed**: `campsite` is now the shared engine CLI (and `campsite mcp` the MCP server) over the game's registry, and the hand-rolled render path and parser are gone ([ADR-0029](../../docs/decisions/0029-game-registry-aware-cli-mcp.md)) |
| P5 | M0 | The imported store is about 2.5× the size of its sources (47 MB from 19 MB of JPEG/HDR), because import re-encodes JPEG as PNG. Too big to commit, so the store is gitignored and rebuilt from the manifest. | med | engine → assets backlog (texture compression item; also keep JPEG as-is). Game: gitignored store + manifest ([ADR-0027](../../docs/decisions/0027-vertical-slice-and-pain-point-loop.md)) |
| P6 | M0 | The scene format has no prefabs. Every placement repeats the mesh, tangent, and five texture hashes, and a multi-part asset (the crate is 3 meshes) needs one entity per part, each with a duplicated `Transform`. | med | **closed.** engine → "Prefabs / templates" ([ADR-0035](../../docs/decisions/0035-load-time-prefabs.md)). Every prop is defined once in `scenes/props.toml` and placed in four lines; the crate is one placement that expands to `crate/lid`, `crate/body` and `crate/latch`. The scene went from 310 lines to 138, with the same entities in `inspect` and a byte-identical render. The rocks still repeat a collider per placement (P20). A real hierarchy stays the assets-backlog item |
| P7 | M0 | Colliders have no offset from the entity origin, and there's no cylinder shape. Scanned props have their origin at the base, so a box collider sits half underground. The barrel and fire pit use approximating boxes. | med | **closed.** engine → "Collider offsets and a cylinder shape" ([ADR-0034](../../docs/decisions/0034-collider-offset-and-cylinder-shape.md)). Every prop's collider is now sized from its mesh's bounds and offset onto the ground; the barrel and fire pit are cylinders; the ground's collider top is the visible plane, so the player no longer walks 10 cm above it. The boulders and stones got colliders too (boxes, see P18). `prop_colliders_sit_on_the_ground` keeps them there |
| P8 | M0 | Scene entity names (`SceneName`) are private to engine-scene, so Rust code and tests can't look an entity up by the name the scene gave it. Tests find entities by marker component instead. | low | engine → gameplay backlog |
| P9 | M0 | `engine import --format json` returns only the TOML `fragment`. The hashes (`mesh_hashes`, `texture_hash`, ...) that `weft_import` returns aren't there, so a script has to regex them out of TOML. | low | engine → assets backlog |
| P10 | M0 | Poly Haven "texture" downloads ship as a glTF preview sphere, so importing one gives a useless mesh. The fetch tool imports the three maps as separate images instead, and the scene wires them into a `Material` by hand. | low | game/tooling: handled in `tools/asset-fetch` |
| P11 | M0 | The ground is a finite 40 m plane, and its edge is visible against the sky. | med | engine → existing heightmap terrain item (large-worlds backlog). **Stopgap done (game)**: the plane is 400 m, so its edge is a straight line at the horizon instead of a plane's corners ([`screenshots/2026-12-01-pcf.jpg`](screenshots/2026-12-01-pcf.jpg)). Growing it exposed an engine bug, ground outside the fixed shadow volume going dark, which was fixed with PCF ([ADR-0033](../../docs/decisions/0033-fixed-kernel-pcf-soft-shadows.md)). Stays open for real terrain |
| P12 | M0 | The sun light and the HDRI's sun are authored separately, so nothing keeps their directions or colors consistent. | low | **closed** (game). The `sun` direction is measured from the map's brightest texels (29° up, 36° azimuth) and documented in the scene. IBL's `map_lighting_clamp` keeps the map's sun out of the lighting so it isn't counted twice. Deriving the light from the map was rejected for now, because the stored sun is clipped at RGB9E5's ceiling, so its energy can't be recovered ([ADR-0031](../../docs/decisions/0031-cpu-prefiltered-image-based-lighting.md)) |
| P13 | M0 | The "Mouse input" item on the engine roadmap was stale: cursor delta and cursor grab already exist (`MouseDelta`, used by the sandbox). Only buttons and scroll are missing, and nothing needs them yet. | low | engine → item rewritten and moved to the gameplay backlog |
| P14 | M0 | Every game re-writes a character controller and camera rig (the sandbox has third-person, this game has first-person; same `move_character` + gravity + jump code). | low | accepted for now. Revisit when a third game wants one |
| P15 | M1 | The scanned rocks are authored glossy (roughness 0.3–0.5), and with IBL they reflect the sky everywhere, crevices and shadowed faces included, which reads as a faint bluish sheen. `Material` has no occlusion map, so nothing darkens the reflections in cavities (Poly Haven ships AO in the ARM map's R channel). | med | engine → rendering backlog "Ambient occlusion" item (occlusion map + specular occlusion first) |
| P16 | M1 | MSAA smooths silhouettes only. The barrel's ribbed normal map and the gravel still show a little shading aliasing (specular crawl), which shows more in motion than in a still. | low | engine → rendering backlog: "Specular anti-aliasing" (Toksvig) item, and the TAA item |
| P17 | M1 | Shadows end abruptly ~26 m from the camera target: there's one fixed orthographic shadow volume, so distant props and the far ground are never shadowed. | low | engine → rendering backlog "Cascaded shadow maps" item |
| P18 | M2 | The rocks' colliders are boxes (scaled mesh bounds, trimmed ~10% horizontally), so the player bumps into air at their corners and can't touch the rock where it's narrower than its box. A rock wants a convex hull. | low | engine → gameplay backlog's physics item (convex-hull and compound colliders) |
| P19 | M2 | Nothing reports a mesh's bounds, so sizing a collider to a scanned prop meant decoding the store's mesh files by hand (a throwaway script reading the bincode positions). `engine import` (or `inspect`) could report each mesh's AABB. | low | engine → assets backlog (report mesh bounds from import). Prefabs (P6) will make it a once-per-asset chore rather than once per placement |
| P20 | M2 | Colliders ignore `Transform.scale` (ADR-0034), so the rock prefabs can't carry a collider: each rock placement at a different size writes its own `Collider` in scaled meters, which is the one thing prefabs didn't take out of the scene. | low | engine → gameplay backlog's physics item (an opt-in collider that scales with the entity) |
| P21 | M2 | `engine import` emits a multi-part model as one `[[entity]]` per part. Turning that into a prefab (shared material, named parts) for `props.toml` is a hand edit, and the part names have to be worked out from the meshes' bounds. | low | engine → assets backlog (import emits a `[prefab]` fragment) |
| P22 | M2 | Mouse look lost motion: the live loop inserted one `MouseDelta` per rendered frame, so a frame that ran no sim tick (most frames on a display faster than 60 Hz) dropped its motion and a frame that ran two applied it twice. Look was slower than its sensitivity said and uneven. | med | **closed.** engine (bug fix): `run_due_ticks` hands all motion since the last tick to the next tick only, unit-tested without a window |
| P23 | M2 | The player bobbed by up to 2.3 cm and stumbled about once a second walking on the 400 m ground box: rapier's shape casts lose precision against a box that much larger than the capsule. It shows as the near ground shimmering a pixel or two. | med | **closed.** engine → `ColliderShape::HalfSpace` ([ADR-0036](../../docs/decisions/0036-character-settings-and-half-space-ground.md)). The ground is a half-space; the capsule holds its height within 0.1 mm and walks at exactly 1.4 m/s |
| P24 | M2 | Rapier's autostep (now `CharacterSettings.step_height`) steps onto a straight ledge cleanly, but a capsule jogging past a box rock's corner is lifted up to 11 cm and pushed ~4 cm into the box. The campsite leaves step-up off; low bumps (< 9 cm) still ride under the capsule, and taller things are jumped. | low | engine → gameplay backlog's physics item (a step-up that holds at corners). Needed by M3 if firewood logs should be stepped over |
| P25 | M2 | No spatial audio: the birds can't be placed around the clearing, so every call is heard dead centre and "distance" is only a quieter call. The wind doesn't turn with the head either. | med | engine → gameplay backlog's audio item (spatial/3D audio; kira has listeners and spatial tracks) |
| P26 | M2 | Mixer groups are fixed: a looping `AudioSource` always goes through `[audio]`'s `music` and a one-shot through `sfx`, so the wind bed and the birdsong are in different groups and there's no "ambience" volume. | low | engine → gameplay backlog's audio item (named groups per source) |
| P27 | M2 | Getting a seamless ambience loop was a dev-side job: the engine wraps a loop with no crossfade (a hard seam clicks or jumps in level, which every CC0 wind recording tried had), and Freesound's originals need a login, so the source is its lossy preview. `direct.py` cuts and crossfades the loop with ffmpeg + numpy, and pins the result's hash, because a different ffmpeg could decode it differently. | low | game/tooling: handled in `tools/asset-fetch/direct.py`. Accepted: loop prep is authoring, not engine work |
| P28 | M2 | A long ambience is decoded whole at its first tick: the 135 s wind loop is ~52 MB of f32 frames in memory. Fine for one bed, not for several. | low | engine → gameplay backlog's audio item (streaming large files) |
| P29 | M2 | Shadow edges jitter as the player moves. The shadow map's orthographic volume is re-centred on the camera target every frame without snapping to whole shadow texels (~2.5 cm), so the rasterized edges shift from frame to frame. Seen in the M2 play-test. | med | **closed.** engine → rendering backlog "Stable shadow maps": the volume now moves in whole texels, so the texel grid stays fixed in the world; `shadow_texel_grid_stays_fixed_in_the_world_as_the_target_moves` pins it |
| P30 | M3 | HUD text is printable ASCII only and has no alignment. The firewood prompt can't use a dash ("E — pick up firewood" became `[E] Pick up firewood`), and it's centred by hand from the default font's monospaced 0.5 em advance, which breaks with any other font or window size. | low | engine → gameplay backlog's UI item (text alignment/anchoring, glyphs beyond ASCII) |
| P31 | M3 | Poly Haven has no firewood: its logs are 3–4 m trunks, so the firewood is `dead_quiver_branch_02`, a 53 cm Karoo quiver-tree branch. It's real scale and sits right on the ground, but it's pale, pinkish desert deadwood rather than split, bark-covered firewood. | low | accepted for now (asset sourcing, not engine). Revisit at M3's review: another CC0 source, or several pieces stacked by the pit once the fire exists |
| P32 | M3 | A test can't move the player once physics has registered it: the controller's own move overwrites `set_kinematic_translation` in the same tick, and `Transform` edits are ignored. The gather-everything test walks the player round the clearing by waypoints instead. | low | accepted: walking there is the more honest test, and a game wanting teleports would add them with the controller (P14) |
