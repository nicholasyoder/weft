# Roadmap

The plan for Weft, as a checklist. Each item is one line plus a link to wherever its details live: a design doc in [`docs/design/`](docs/design/), an ADR in [`docs/decisions/`](docs/decisions/), or the code itself. What's already been built is in [`docs/history.md`](docs/history.md).

**This is a living document.** Reorder, add, cut, or rewrite items whenever real implementation shows a better path. Don't build something just because it's written here.

## Direction

**Goal: realistic, high-fidelity 3D games, built and operated by AI agents.** Phases 0–19 built the foundations: a deterministic ECS core, a text scene format, a headless-first `wgpu` renderer with basic PBR and shadows, asset import, Lua scripting, physics, animation, audio, and a CLI/MCP surface over all of it. The next stretch is driven by two things:

1. **A realistic vertical slice.** This is a small, playable, photoreal-looking environment built from real scanned assets, living in `games/`. It's the concrete consumer that decides what the engine needs next. It's [`games/campsite`](games/campsite/ROADMAP.md). It keeps its own milestones and a pain-point log there, and pain points that need engine work become checklist items here, tagged with their ID (e.g. *campsite P2*).
2. **A renderer able to reach that bar.** This means HDR, image-based lighting, many lights, soft shadows, and anti-aliasing. The architecture is clustered forward ([ADR-0022](docs/decisions/0022-clustered-forward-rendering.md), [design](docs/design/rendering.md)). Large-world scalability is a separate track ([design](docs/design/large-worlds.md)).

Assets can come from anywhere a developer likes: their own work, free CC0 libraries, marketplaces, procedural generation. The engine only cares that the files are in standard formats ([ADR-0023](docs/decisions/0023-asset-sourcing.md), [design](docs/design/assets.md)).

## Ground rules

1. **Every capability gets a CLI command (with `--format json`) before or alongside anything else.** If a feature can only be exercised through ad hoc test code, it isn't done.
2. **Headless is the default, not a flag.** A window is a consumer of the headless path, never a separate code path.
3. **Determinism is enforced everywhere**: fixed timestep, one explicitly-threaded seeded RNG, stable iteration order.
4. **Every bug found becomes a permanent regression test.**
5. **An item isn't done until it works end-to-end through the real CLI/scene surface** (and, for visual work, a reviewed golden image), not when the code merely compiles.

## How to work this list

- Take the top unchecked item in **Now**, unless something more urgent has come up. Pull from the backlog sections when the vertical slice (or anything else concrete) needs it.
- Before starting, ask whether the item still makes sense, given what's been learned since it was written.
- Vertical-slice pain points go into the game's own log first ([`games/campsite/ROADMAP.md`](games/campsite/ROADMAP.md)), then get triaged. If one needs engine work, add or reorder an item here, tagged with its ID. A game milestone that's blocked on engine items says so in the game roadmap.
- When it's done: check it off here, add a numbered phase entry to [`docs/history.md`](docs/history.md), and write an ADR for any decision worth remembering *why*. When a section's items are all done, trim them to a one-line summary so this file stays short.
- A design doc in `docs/design/` describes the *current* plan for an area and gets edited freely. ADRs and `history.md` are records and don't get rewritten in hindsight.

---

## Now

In order. Items are grouped by the [campsite](games/campsite/ROADMAP.md) milestone they unblock, so it's always clear which engine work the game is waiting on. When a group is done, that milestone is unblocked. Pull the next milestone's blockers into Now at that point.

- [x] **HDR render target + tone mapping.** The main pass renders into `Rgba16Float`, then a tone-map pass (AgX by default) writes the output format. Exposure and curve are set per `Camera`. → [ADR-0024](docs/decisions/0024-hdr-target-and-tone-mapping.md), [history](docs/history.md#phase-20--hdr-render-target--tone-mapping--done-2026-12-01)
- [x] **HDR environment maps + skybox.** `.hdr`/`.exr` import as `RGB9E5`, and `[environment] map` draws an equirect sky. → [ADR-0025](docs/decisions/0025-hdr-environment-maps-and-skybox.md), [history](docs/history.md#phase-21--hdr-environment-maps--skybox--done-2026-12-01)
- [x] **Mipmaps.** Full mip chains are built on the CPU at upload (sRGB-correct, normals renormalized, HDR maps included), sampled trilinear + 16× anisotropic. → [ADR-0026](docs/decisions/0026-cpu-mip-chains-and-anisotropic-sampling.md), [history](docs/history.md#phase-22--mipmaps--done-2026-12-01)
- [x] **Vertical slice scaffold.** `games/campsite`: a CC0 campsite clearing in first person, with its own roadmap and pain-point log, a manifest-driven Poly Haven fetch (`tools/asset-fetch/polyhaven.py`), and a baseline screenshot. → [ADR-0027](docs/decisions/0027-vertical-slice-and-pain-point-loop.md), [game roadmap](games/campsite/ROADMAP.md), [history](docs/history.md#phase-23--vertical-slice-scaffold--done-2026-12-01)

### Unblocks campsite M1 (looks right in daylight)

- [x] **Material UV transform.** `Material.uv_scale`/`uv_offset` tile a material's textures instead of stretching them, one transform shared by all its maps. *campsite P2.* → [ADR-0028](docs/decisions/0028-material-uv-transform.md), [history](docs/history.md#phase-24--material-uv-transform--done-2026-12-01)
- [x] **Storage-buffer light list.** Lights moved from a fixed 4-entry uniform array to a read-only storage buffer (cap 1024, still `RENDER_TOO_MANY_LIGHTS` past it). It stays in the lighting bind group, whose bindings 4+ are left free for IBL. → [ADR-0030](docs/decisions/0030-storage-buffer-light-list.md), [rendering](docs/design/rendering.md#4-clustered-lighting), [history](docs/history.md#phase-26--storage-buffer-light-list--done-2026-12-01)
- [x] **Image-based lighting.** SH irradiance, a GGX-prefiltered specular cube, and a BRDF LUT, all built on the CPU so the bytes don't depend on the driver. Roughness-aware Fresnel and horizon fading replace [ADR-0021](docs/decisions/0021-hemisphere-ambient-lighting.md)'s roughness-blind sheen (*campsite P1*). Scenes without a map light from the sky/ground gradient. `map_lighting_clamp` leaves the HDRI's sun to the shadow-casting `Light`. → [ADR-0031](docs/decisions/0031-cpu-prefiltered-image-based-lighting.md), [rendering](docs/design/rendering.md#3-image-based-lighting), [history](docs/history.md#phase-27--image-based-lighting--done-2026-12-01)
- [x] **Anti-aliasing: MSAA.** The main pass is multisampled, color and depth, and resolves before tone mapping. `Camera.msaa` sets the count: default 4 (every adapter has it), `1` is off. An unsupported count is `RENDER_MSAA_UNSUPPORTED`, never a fallback. *campsite P3.* → [ADR-0032](docs/decisions/0032-msaa-on-the-hdr-target.md), [rendering](docs/design/rendering.md#2-texture-quality), [history](docs/history.md#phase-28--anti-aliasing-msaa--done-2026-12-01)
- [x] **Soft shadows (PCF).** A fixed 3×3 grid of bilinear comparison taps gives a ~4-texel penumbra in place of the one-texel staircase. It has no noise or rotation, so drivers agree, and no new scene key. A 1.5-texel normal offset keeps it acne-free down to a 5° sun, and fragments outside the shadow volume are now lit. → [ADR-0033](docs/decisions/0033-fixed-kernel-pcf-soft-shadows.md), [rendering](docs/design/rendering.md#5-shadows), [history](docs/history.md#phase-29--soft-shadows-pcf--done-2026-12-01)

### Unblocks campsite M2 (feels right to walk)

- [ ] **Collider offsets and a cylinder shape.** A collider can't be offset from its entity's origin, and there's no cylinder. Scanned props have their origin at the base, so a box collider sits half underground, and the barrel and fire pit use approximating boxes. *campsite P7.* Pulled from the gameplay backlog's physics item for M2. → [ADR-0018](docs/decisions/0018-physics-gameplay-substrate.md)
- [ ] **Prefabs / templates.** Define an asset's `MeshRef` + `Material` (+ collider) once and place it many times. Today every placement repeats seven hashes, and multi-part assets repeat a `Transform` per part. Not strictly blocking, but M2 re-places every prop. *campsite P6.* Pulled from the scene-format backlog for M2.

### Not blocking a campsite milestone

- [x] **Game-registry-aware CLI/MCP.** `engine_cli::Game` parameterizes every operation, the clap CLI (`cli::main`), and the MCP server (`WeftServer::for_game`) by a game's own registry and defaults. `campsite` is now the full CLI plus `campsite mcp`. *campsite P4.* → [ADR-0029](docs/decisions/0029-game-registry-aware-cli-mcp.md), [AGENTS.md](AGENTS.md#driving-a-game-not-just-the-engine), [history](docs/history.md#phase-25--game-registry-aware-climcp--done-2026-12-01)
- [ ] **Clustered light culling.** A compute pass bins lights into view-space clusters, and the forward shader loops only over its cluster's lights. → [rendering](docs/design/rendering.md#4-clustered-lighting)
- [ ] **Frustum culling + instanced drawing.** One draw call per drawable, with no culling, today. → [large worlds](docs/design/large-worlds.md)

## Rendering backlog

→ [docs/design/rendering.md](docs/design/rendering.md)

- [ ] Cascaded shadow maps (today: one fixed 26-unit-radius orthographic volume around the camera target).
- [ ] Spot lights.
- [ ] Shadows from more than one light; point-light (cubemap) shadows.
- [ ] Per-object shadow-casting opt-out.
- [ ] Transparency: alpha-cutout (foliage, fences) first, then sorted alpha blending (glass, smoke). Blending is hardcoded off today.
- [ ] Ambient occlusion: a material occlusion map (glTF `occlusionTexture`; Poly Haven packs it in the ARM map's R channel) with specular occlusion for IBL, then SSAO or GTAO. *campsite P15.*
- [ ] Bloom and color grading.
- [ ] Temporal anti-aliasing (TAA), later upscaling.
- [ ] Screen-space reflections, or reflection probes.
- [ ] Particle systems.
- [ ] Decals.
- [ ] Volumetric fog / light shafts.
- [ ] Global illumination beyond IBL (baked lightmaps/probes, then possibly real-time).
- [ ] Built-in mesh UVs are vertically flipped: the built-in cube and plane put UV `(0, 0)` at a face's bottom-left while texture row 0 is the image's top, so textures appear upside down compared with glTF assets. Fixing it moves every built-in-mesh golden (noted in [history](docs/history.md), Phase 24).
- [ ] Exploit per-frame buffer pooling in the one-shot render paths (`render_scene`/`render_scene_with_context`).

## Large worlds backlog

→ [docs/design/large-worlds.md](docs/design/large-worlds.md)

- [ ] Mesh LOD (distance-based swap), then impostors for very distant objects.
- [ ] Occlusion culling.
- [ ] Cascaded shadows (shared with the rendering backlog above).
- [ ] Camera-relative rendering / origin rebasing. `Transform.position` is `f32`, which jitters at kilometer scale.
- [ ] Heightmap terrain. *campsite P11* (the ground is a finite plane with a visible edge).
- [ ] World streaming (chunked load/unload of entities and assets).
- [ ] GPU-driven culling and draw submission.

## Assets backlog

→ [docs/design/assets.md](docs/design/assets.md)

- [ ] GPU-compressed textures (KTX2 / BC7). Needed once scenes carry many high-resolution texture sets.
- [ ] FBX/OBJ → glTF conversion helper (headless Blender, dev-side).
- [ ] glTF instancing: a mesh referenced by several nodes. This is a structured error today.
- [ ] Parent/child transform hierarchy. Multi-part assets import as flat siblings today.
- [ ] Multi-part skinned characters: more than one skinned mesh per file, kept in animation lockstep.
- [ ] Texture/mesh hot-reload under `--watch`. Scenes and Lua already hot-reload.
- [ ] Store JPEG sources as JPEG rather than re-encoding to PNG. The store is ~2.5× its sources today (*campsite P5*). Texture compression above is the fuller fix.
- [ ] `engine import --format json` should return the structured hashes `weft_import` already returns (`mesh_hashes`, `texture_hash`, ...), not just the TOML fragment. *campsite P9.*
- [ ] CC0 fetch tooling, beyond what the slice needed: search from the CLI, ambientCG, and texture sets assembled into a `Material` fragment. `tools/asset-fetch/polyhaven.py` covers manifest-driven Poly Haven fetch + import. → [sources](docs/design/assets.md#sources)

## Scene format backlog

- [ ] Entity names usable from Rust: `SceneName` is private to engine-scene, so game code and tests can't look up an entity by its scene name. *campsite P8.*

## Gameplay & engine backlog

- [ ] Animation blending and state machines; multiple simultaneous clips, root motion, IK ([ADR-0015](docs/decisions/0015-animation-data-pipeline.md)).
- [ ] Physics: velocity-based kinematic bodies; Lua shape-casts; scene-authorable character-controller tuning; a named collision-layer registry; mesh/convex-hull colliders; joints/constraints ([ADR-0018](docs/decisions/0018-physics-gameplay-substrate.md)).
- [ ] A proper capsule render mesh. The sandbox player is a scaled sphere.
- [ ] Audio: spatial/3D audio, pause/resume, real-time fades, music layering, streaming large files ([ADR-0016](docs/decisions/0016-audio-playback-baseline.md)).
- [ ] Save-game system. Also finish or retire the placeholder `Recording` wiring for `engine play` ([ADR-0010](docs/decisions/0010-live-input-and-windowed-run-loop.md)).
- [ ] UI beyond screen-space text: panels, buttons, world-space text ([ADR-0014](docs/decisions/0014-text-rendering-and-minimal-ui.md)).
- [ ] Mouse buttons and scroll. Cursor delta and grab already exist (`MouseDelta`); nothing needs clicks yet (*campsite P13*).
- [ ] Gamepad input.

## Ship readiness backlog

- [ ] Packaging: standalone executable plus asset bundling. Today a game runs via `cargo run -p <game>`.
- [ ] Windows and macOS verification. Only Linux has been run (Xvfb, and native Wayland on Fedora).
- [ ] CI cross-platform build matrix.
- [ ] WASM / console / mobile targets; touch input alongside mobile.
- [ ] Networking/multiplayer. Note: `rapier3d` isn't bit-identical across hardware, which matters for lockstep.

## Deferred on purpose

Not scheduled. Revisit only when the stated trigger happens.

- **LLM-driven NPC dialogue/behavior layer**: an opt-in gameplay layer, not a core dependency. Trigger: a game that wants it ([research/02](research/02-world-models-and-generative-tooling.md)).
- **Neural world-model rendering**: Trigger: a public, stable, controllable API exists ([research/00](research/00-synthesis-and-recommendations.md)).
- **Engine-integrated generative-asset APIs**: rejected, not just deferred. Asset generation stays a developer-side workflow ([ADR-0009](docs/decisions/0009-asset-generation-workflow.md)).

## Known issues

Places where the code doesn't do what its own docs, tests or design claim, or debt that's cheap now and expensive later. Fix these before building new things on top of them, and remove each item once it's fixed (`git log` is the record).

- None currently open.
