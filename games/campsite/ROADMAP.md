# Campsite — vertical slice roadmap

A small sunlit clearing with a stone fire pit, a bench, a crate and a barrel, and a few boulders, built from CC0 Poly Haven scans and walked in first person. It exists to steer the engine. The game is only as big as it needs to be to show what Weft is missing.

```
cargo build -p engine-cli --bin engine
python3 tools/asset-fetch/polyhaven.py games/campsite/assets-src/polyhaven.toml --assets-dir games/campsite/assets
cargo run -p campsite                                  # play: mouse looks, WASD walks, Space jumps, Esc quits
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

**Now:** M2. Its engine blockers are done (2 of 2), so what's left of M2 is game-side: walk the clearing and tune the controller at real scale, add ambient audio, and review. Each milestone lists exactly what has to land first, under "Unblocked when". Engine items use the same bold names as [`/ROADMAP.md`](../../ROADMAP.md), whose **Now** section is grouped by the milestone it unblocks. When an engine item lands, tick it here too.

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

### M2 — Feels right to walk

Colliders that match the meshes, no floating or sinking props, comfortable controller tuning at real scale, and ambient audio (wind, birds; audio playback already exists).

Unblocked when (engine, in `/ROADMAP.md` Now order, under "Unblocks campsite M2"):
- [x] **Collider offsets and a cylinder shape** (P7)
- [x] **Prefabs / templates** (P6)

Game-side work left for M2: comfortable controller tuning at real scale, ambient audio, and the review. Every prop is now a prefab placement (`scenes/props.toml`), so re-placing one is a one-line `Transform` edit.

### M3 — A tiny bit of game

Gather a few pieces of firewood, then light the fire as the sun sets. The fire is a flickering point light plus particles plus emissive embers, and the scene moves from day to dusk.

Unblocked when (engine, from backlogs; refine this list when M2 is done):
- [ ] Emissive materials (not on the engine roadmap yet; add it when M3 starts)
- [ ] Bloom
- [ ] Particle systems
- [ ] Mouse buttons, if picking things up uses a click (P13)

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
