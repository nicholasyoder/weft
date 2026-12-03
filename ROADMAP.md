# Roadmap

The plan for Weft, as a checklist. Each item is one line plus a link to wherever its details live: a design doc in [`docs/design/`](docs/design/), an ADR in [`docs/decisions/`](docs/decisions/), or the code itself. What's already been built is in [`docs/history.md`](docs/history.md).

**This is a living document.** Reorder, add, cut, or rewrite items whenever real implementation shows a better path. Don't build something just because it's written here.

## Direction

**Goal: realistic, high-fidelity 3D games, built and operated by AI agents.** Phases 0–19 built the foundations: a deterministic ECS core, a text scene format, a headless-first `wgpu` renderer with basic PBR and shadows, asset import, Lua scripting, physics, animation, audio, and a CLI/MCP surface over all of it. The next stretch is driven by two things:

1. **Realistic vertical slices.** Each is a small, playable, photoreal-looking environment built from real scanned assets, living in `games/`: the concrete consumer that decides what the engine needs next. The first, [`games/campsite`](games/campsite/ROADMAP.md) (a sunlit clearing), is finished and kept as a regression scene. The second, [`games/alley`](games/alley/ROADMAP.md), is a back alley at dusk going into night: many lights, an enclosed space, modular architecture ([ADR-0047](docs/decisions/0047-the-alley-as-the-second-vertical-slice.md)). Each keeps its own milestones and pain-point log, and pain points that need engine work become checklist items here, tagged with their ID (e.g. *campsite P2*, *alley P1*). The loop is in [`games/README.md`](games/README.md).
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
- Vertical-slice pain points go into the game's own log first (`games/<game>/ROADMAP.md`, see [`games/README.md`](games/README.md)), then get triaged. If one needs engine work, add or reorder an item here, tagged with its ID. A game milestone that's blocked on engine items says so in the game roadmap.
- When it's done: check it off here, add a numbered phase entry to [`docs/history.md`](docs/history.md), and write an ADR for any decision worth remembering *why*. When a section's items are all done, trim them to a one-line summary so this file stays short.
- A design doc in `docs/design/` describes the *current* plan for an area and gets edited freely. ADRs and `history.md` are records and don't get rewritten in hindsight.

---

## Now

In order. Items are grouped by the game milestone they unblock ([campsite](games/campsite/ROADMAP.md), then [alley](games/alley/ROADMAP.md)), so it's always clear which engine work a game is waiting on. When a group is done, that milestone is unblocked. Pull the next milestone's blockers into Now at that point.

- [x] **HDR render target + tone mapping.** The main pass renders into `Rgba16Float`, then a tone-map pass (AgX by default) writes the output format. Exposure and curve are set per `Camera`. → [ADR-0024](docs/decisions/0024-hdr-target-and-tone-mapping.md), [history](docs/history.md#phase-20--hdr-render-target--tone-mapping--done-2026-12-01)
- [x] **HDR environment maps + skybox.** `.hdr`/`.exr` import as `RGB9E5`, and `[environment] map` draws an equirect sky. → [ADR-0025](docs/decisions/0025-hdr-environment-maps-and-skybox.md), [history](docs/history.md#phase-21--hdr-environment-maps--skybox--done-2026-12-01)
- [x] **Mipmaps.** Full mip chains are built on the CPU at upload (sRGB-correct, normals renormalized, HDR maps included), sampled trilinear + 16× anisotropic. → [ADR-0026](docs/decisions/0026-cpu-mip-chains-and-anisotropic-sampling.md), [history](docs/history.md#phase-22--mipmaps--done-2026-12-01)
- [x] **Vertical slice scaffold.** `games/campsite`: a CC0 campsite clearing in first person, with its own roadmap and pain-point log, a manifest-driven Poly Haven fetch (`tools/asset-fetch/polyhaven.py`), and a baseline screenshot. → [ADR-0027](docs/decisions/0027-vertical-slice-and-pain-point-loop.md), [game roadmap](games/campsite/ROADMAP.md), [history](docs/history.md#phase-23--vertical-slice-scaffold--done-2026-12-01)

- [x] **Campsite M1 blockers** (looks right in daylight; M1 signed off 2026-12-01): material UV transform, storage-buffer light list, image-based lighting, MSAA, PCF soft shadows. → [ADR-0028](docs/decisions/0028-material-uv-transform.md), [ADR-0030](docs/decisions/0030-storage-buffer-light-list.md), [ADR-0031](docs/decisions/0031-cpu-prefiltered-image-based-lighting.md), [ADR-0032](docs/decisions/0032-msaa-on-the-hdr-target.md), [ADR-0033](docs/decisions/0033-fixed-kernel-pcf-soft-shadows.md), [history](docs/history.md#phase-24--material-uv-transform--done-2026-12-01) (phases 24, 26–29)

- [x] **Campsite M2 blockers** (feels right to walk; M2 signed off 2026-12-02): collider offsets and a cylinder shape, prefabs, character-controller settings and a half-space collider. → [ADR-0034](docs/decisions/0034-collider-offset-and-cylinder-shape.md), [ADR-0035](docs/decisions/0035-load-time-prefabs.md), [ADR-0036](docs/decisions/0036-character-settings-and-half-space-ground.md), [history](docs/history.md#phase-30--collider-offsets-and-a-cylinder-shape--done-2026-12-01) (phases 30–32)
- [x] **Campsite M3 blockers** (a tiny bit of game; M3 signed off 2026-12-02): emissive materials, bloom, additive particles, environment-map crossfade, scene settings in the world dump. → [ADR-0037](docs/decisions/0037-emissive-materials.md), [ADR-0038](docs/decisions/0038-energy-conserving-bloom.md), [ADR-0039](docs/decisions/0039-additive-particles-as-a-function-of-age.md), [ADR-0040](docs/decisions/0040-environment-map-crossfade.md), [ADR-0041](docs/decisions/0041-scene-settings-in-the-world-dump.md), [history](docs/history.md#phase-33--emissive-materials--done-2026-12-02) (phases 33–37)
- [x] **Campsite M4 blockers** (ship it; M4 signed off 2026-12-02): sun disc at the directional light, occlusion maps with specular occlusion, ground-occluded lower hemisphere, packaging. → [ADR-0042](docs/decisions/0042-sun-disc-at-the-directional-light.md), [ADR-0043](docs/decisions/0043-occlusion-maps-and-specular-occlusion.md), [ADR-0044](docs/decisions/0044-self-packaging-game-binaries.md), [ADR-0045](docs/decisions/0045-ground-occluded-lower-hemisphere.md), [history](docs/history.md#phase-38--sun-disc-at-the-directional-light--done-2026-12-02) (phases 38–41)

- [x] **Second vertical slice scaffold.** `games/alley`: a 42 m back alley at dusk from Poly Haven's CC0 "hidden_alley" collection, its walls assembled from modular facade kits by a generator, lamps and lit windows, a city-night loop, walked with the first-person controller, now an engine built-in (`engine-controller`). Its own roadmap, an 18-item pain-point log and four baseline screenshots. → [ADR-0046](docs/decisions/0046-shared-first-person-controller.md), [ADR-0047](docs/decisions/0047-the-alley-as-the-second-vertical-slice.md), [game roadmap](games/alley/ROADMAP.md), [history](docs/history.md#phase-42--second-vertical-slice-scaffold-the-alley--done-2026-12-02)

**Unblocks alley M1** (looks right at dusk and night):

- [x] **Alpha modes on import + alpha cutout.** `Material.alpha_mode`/`alpha`/`alpha_cutoff` from glTF; `"mask"` is a cutout in both passes with MSAA coverage and coverage-preserving mips; `"blend"` is drawn opaque as the surface over black until sorted blending exists. Poly Haven's glTFs lose their alpha maps, so the fetch tool restores them. *alley P5.* → [ADR-0048](docs/decisions/0048-alpha-modes-cutout-and-a-blend-stand-in.md), [history](docs/history.md#phase-43--alpha-modes-on-import--alpha-cutout--done-2026-12-03)
- [x] **KHR_texture_transform on import.** A material's one shared transform becomes `uv_scale`/`uv_rotation`/`uv_offset` (rotation is new: the fence's wire is turned a quarter, and its normal map's tangent frame turns with it); textures that disagree are `ASSET_GLTF_TEXTURE_TRANSFORM`. Folded in: glTF's `doubleSided` as `Material.double_sided` (no culling in either pass, back faces lit with the normal reversed), so the fence is seen and shadows from both sides. *alley P4.* → [ADR-0049](docs/decisions/0049-texture-transform-rotation-and-double-sided-materials.md), [history](docs/history.md#phase-44--khr_texture_transform-on-import-and-double-sided-materials--done-2026-12-03)
- [x] **Spot lights.** `type = "spot"` with `direction`, `range` and inner/outer cone half-angles in degrees: glTF's `KHR_lights_punctual` cone and on-axis intensity, through the light list (`GpuLight` now 64 bytes, with room for a shadow slot) and the shared fragment stage. A spot's or directional light's direction is in its entity's frame, so a prefab's light turns with it. Every light's values are checked (`RENDER_INVALID_LIGHT`), and `Light` tables reject unknown keys. The alley's floodlight and lamps are spots. *alley P6.* → [ADR-0050](docs/decisions/0050-spot-lights.md), [history](docs/history.md#phase-45--spot-lights--done-2026-12-03)
- [x] **Shadows from spot and point lights.** Every spot and point light can set `casts_shadow`: perspective views in one 512² depth array, a spot up to 60° one view, a wider spot the cube faces its cone reaches, a point light six (as layers, not a cube texture), with the sun's PCF and biases in texels at the receiver's depth. A budget of 32 views a scene (`RENDER_SHADOW_BUDGET_EXCEEDED` lists every caster's views). Every shadow view culls its casters by frustum and a spot's cone (the alley: 12 474 → 1 340 draws). Folded in: the backlog's per-object opt-out, `MeshRef.casts_shadow`. The alley's lamps and floodlight cast shadows; their lanterns opt out. *alley P7.* → [ADR-0051](docs/decisions/0051-shadows-from-spot-and-point-lights.md), [history](docs/history.md#phase-46--shadows-from-spot-and-point-lights--done-2026-12-03)
- [x] **Cascaded shadow maps.** Four 2048² cascades out to `Camera.shadow_distance` (100 m by default), split at λ = 0.75, each fitted to a sphere around its slice and snapped to whole texels, blended over the last tenth of each slice and faded out at the end; PCF and biases in each cascade's texels. Folded in: every shadow draw's uniforms in one dynamic-offset buffer, so the alley's frame went from 17.1 to 14.9 ms despite 2 493 shadow draws (from 1 340). *alley P18, campsite P17.* → [ADR-0052](docs/decisions/0052-cascaded-shadow-maps.md), [history](docs/history.md#phase-47--cascaded-shadow-maps--done-2026-12-03)
- [x] **Two-sided shadows from one-sided meshes.** `MeshRef.two_sided_shadow` draws a one-sided mesh into every shadow view (cascades, spots, cube faces) with no culling, through the double-sided pipelines, cutouts included; seen and lit, it stays one-sided. Off by default (existing scenes byte-identical); no extra bias, since a lit surface's back faces are never nearer the light. The alley's facades set it, so the street lies in the west wall's shadow from the moon instead of in window-shaped patches; no measurable frame cost. Pulled in from the rendering backlog, ahead of the probes so they're judged with the wall's shadow in place. *alley P31.* → [ADR-0053](docs/decisions/0053-two-sided-shadows-from-one-sided-meshes.md), [history](docs/history.md#phase-48--two-sided-shadows-from-one-sided-meshes--done-2026-12-03)
- [ ] **Local light probes.** Image-based lighting captured inside the scene: irradiance and prefiltered reflection probes rendered from the scene's own geometry and sky, placed in the scene and blended by position, so a street between walls sees the walls and a strip of sky rather than the open sky. *alley P1.* Moved from the rendering backlog's "reflection probes"; SSAO stays there for contact shadows.

### Not blocking a game milestone

- [x] **Game-registry-aware CLI/MCP.** `engine_cli::Game` parameterizes every operation, the clap CLI (`cli::main`), and the MCP server (`WeftServer::for_game`) by a game's own registry and defaults. `campsite` is now the full CLI plus `campsite mcp`. *campsite P4.* → [ADR-0029](docs/decisions/0029-game-registry-aware-cli-mcp.md), [AGENTS.md](AGENTS.md#driving-a-game-not-just-the-engine), [history](docs/history.md#phase-25--game-registry-aware-climcp--done-2026-12-01)
- [ ] **Clustered light culling.** A compute pass bins lights into view-space clusters, and the forward shader loops only over its cluster's lights. → [rendering](docs/design/rendering.md#4-clustered-lighting)
- [ ] **Frustum culling + instanced drawing.** One draw call per drawable, with no culling, today; the alley has 475 at M0. *alley P12* (alley M2). → [large worlds](docs/design/large-worlds.md)

## Rendering backlog

→ [docs/design/rendering.md](docs/design/rendering.md)

- [ ] Sphere point lights: a source `radius` on point lights, so a light a few centimetres from a surface (a fire's light among its logs and stones) softens instead of hitting inverse-square's near-field spike. *campsite P34.* With it, shadows whose penumbra follows the source's size (PCSS), so a lantern's frame can cast again without throwing hard wedges across the street (*alley P28*; [ADR-0051](docs/decisions/0051-shadows-from-spot-and-point-lights.md)).
- [x] Shadows from one-sided shells seen from behind: `MeshRef.two_sided_shadow`, moved to Now for alley M1 and done ([ADR-0053](docs/decisions/0053-two-sided-shadows-from-one-sided-meshes.md)). *alley P31.*
- [ ] A visibility switch for drawables (a `hidden` flag, or `Visible`), so a game can show and hide a mesh without removing its `MeshRef` and keeping a copy aside. *campsite P33.*
- [x] Per-object shadow-casting opt-out: `MeshRef.casts_shadow`, done with local-light shadows ([ADR-0051](docs/decisions/0051-shadows-from-spot-and-point-lights.md)).
- [ ] Sorted alpha blending (glass, smoke). `"blend"` materials draw as an opaque stand-in, blended over black, today ([ADR-0048](docs/decisions/0048-alpha-modes-cutout-and-a-blend-stand-in.md)); cutouts are done, two-sided too ([ADR-0049](docs/decisions/0049-texture-transform-rotation-and-double-sided-materials.md)).
- [ ] Screen-space ambient occlusion (SSAO or GTAO), multiplied with material occlusion maps ([ADR-0043](docs/decisions/0043-occlusion-maps-and-specular-occlusion.md)), with GTSO from its bent normals. *campsite P15*; contact darkening for *alley P1*.
- [ ] Color grading (bloom moved to Now for campsite M3).
- [ ] Specular anti-aliasing: Toksvig-style roughness from normal-map variance, baked into the mip chain, so bumpy glossy surfaces don't crawl. *campsite P16.*
- [ ] Temporal anti-aliasing (TAA), later upscaling. Also addresses shading aliasing MSAA can't (*campsite P16*).
- [ ] Screen-space reflections (reflection probes moved to Now as local light probes, for alley M1).
- [ ] An option to draw `ground_albedo`'s ground below the horizon in the visible sky, not only in the lighting ([ADR-0045](docs/decisions/0045-ground-occluded-lower-hemisphere.md)), for pure skies seen past a scene's edge. *alley P9.*
- [ ] Particles beyond additive emitters ([ADR-0039](docs/decisions/0039-additive-particles-as-a-function-of-age.md)): sorted alpha-blended smoke, lit particles, soft-particle depth fade, world interaction (collisions, wind), GPU evaluation for large counts.
- [ ] Decals.
- [ ] Volumetric fog / light shafts.
- [ ] Global illumination beyond IBL (baked lightmaps/probes, then possibly real-time).
- [ ] Built-in mesh UVs are vertically flipped: the built-in cube and plane put UV `(0, 0)` at a face's bottom-left while texture row 0 is the image's top, so textures appear upside down compared with glTF assets. Fixing it moves every built-in-mesh golden (noted in [history](docs/history.md), Phase 24).
- [ ] Exploit per-frame buffer pooling in the one-shot render paths (`render_scene`/`render_scene_with_context`).

## Large worlds backlog

→ [docs/design/large-worlds.md](docs/design/large-worlds.md)

- [ ] Mesh LOD (distance-based swap), then impostors for very distant objects.
- [ ] Occlusion culling.
- [ ] Camera-relative rendering / origin rebasing. `Transform.position` is `f32`, which jitters at kilometer scale.
- [ ] Heightmap terrain. *campsite P11* (the ground is a finite plane with a visible edge).
- [ ] World streaming (chunked load/unload of entities and assets).
- [ ] GPU-driven culling and draw submission.

## Assets backlog

→ [docs/design/assets.md](docs/design/assets.md)

- [ ] GPU-compressed textures (KTX2 / BC7). Needed once scenes carry many high-resolution texture sets.
- [ ] FBX/OBJ → glTF conversion helper (headless Blender, dev-side). *alley P16*: Poly Haven's "rigged" rat has its rig only in the `.blend`/FBX.
- [ ] glTF instancing: a mesh referenced by several nodes. This is a structured error today.
- [ ] Parent/child transform hierarchy. Multi-part assets import as flat siblings today, each node's placement baked into its mesh. *alley P2.*
- [ ] Import names each part after its glTF node (and material), not `imported_<n>`, so a kit's modules can be found without walking the glTF by hand. *alley P2.*
- [ ] Multi-part skinned characters: more than one skinned mesh per file, kept in animation lockstep.
- [ ] Texture/mesh hot-reload under `--watch`. Scenes and Lua already hot-reload.
- [ ] Store JPEG sources as JPEG rather than re-encoding to PNG. The store is ~2.5× its sources today (*campsite P5, alley P15*). Texture compression above is the fuller fix.
- [ ] Import `KHR_lights_punctual` spot and point lights as `Light` entities (a light's node gives its position, and its −Z its direction). Not done with spot lights ([ADR-0050](docs/decisions/0050-spot-lights.md)): no asset in either game has one, the engine's light units aren't physical (*alley P13*), and glTF's range is optional. Until then a file's lights are dropped without a word, which should at least be reported.
- [ ] `engine import` (and `weft_import`) should report each imported mesh's bounds (AABB), so colliders can be sized without decoding the store by hand. *campsite P19, alley P8, P19* (the alley's placement check reads bounds from the glTFs instead).
- [ ] `engine import` (and `weft_import`) could emit a multi-part file as one `[prefab.<name>]` with parts, ready for a prefab library, instead of one `[[entity]]` per part. *campsite P21.*
- [ ] `engine import --format json` should return the structured hashes `weft_import` already returns (`mesh_hashes`, `texture_hash`, ...), not just the TOML fragment. *campsite P9.*
- [ ] CC0 fetch tooling, beyond what the slice needed: search from the CLI, ambientCG, and texture sets assembled into a `Material` fragment. `tools/asset-fetch/polyhaven.py` covers manifest-driven Poly Haven fetch + import, and `tools/asset-fetch/direct.py` URL-pinned files (the slices' CC0 Freesound audio) with an optional seamless-loop cut. → [sources](docs/design/assets.md#sources)

## Scene format backlog

- [ ] Entity names usable from Rust: `SceneName` is private to engine-scene, so game code and tests can't look up an entity by its scene name. *campsite P8.* The renderer's errors name entities by id too (`RENDER_INVALID_LIGHT`, `RENDER_SHADOW_BUDGET_EXCEEDED`'s casters). *alley P30.*
- [ ] Nested prefabs (kits) and libraries that include libraries; removing a prefab's component from one instance ([ADR-0035](docs/decisions/0035-load-time-prefabs.md)). *alley P3* (alley M2): the alley's walls are assembled from kit modules by a generator, every part repeating its module's hashes.

## Gameplay & engine backlog

- [ ] Animation blending and state machines; multiple simultaneous clips, root motion, IK ([ADR-0015](docs/decisions/0015-animation-data-pipeline.md)).
- [ ] Physics: velocity-based kinematic bodies; Lua shape-casts; character settings stored on the body rather than per call ([ADR-0036](docs/decisions/0036-character-settings-and-half-space-ground.md); the first-person controller itself is now built in, [ADR-0046](docs/decisions/0046-shared-first-person-controller.md)); a step-up that holds at box corners, since rapier's autostep lifts a capsule sliding past one (*campsite P24*); a named collision-layer registry; mesh/convex-hull and compound colliders, plus a collider rotation offset (*campsite P18*, [ADR-0034](docs/decisions/0034-collider-offset-and-cylinder-shape.md)); an opt-in collider that scales with `Transform.scale`, so one prefab's collider fits every placement size (*campsite P20, alley P11*); joints/constraints ([ADR-0018](docs/decisions/0018-physics-gameplay-substrate.md)).
- [ ] A proper capsule render mesh. The sandbox player is a scaled sphere.
- [ ] Audio: spatial/3D audio (*campsite P25*: the birds can't be placed; alley M3's city and aircon hum), named mixer groups per source rather than loops→music and one-shots→sfx (*campsite P26*), pause/resume, real-time fades, music layering, streaming large files (*campsite P28*: a 135 s bed is ~52 MB decoded) ([ADR-0016](docs/decisions/0016-audio-playback-baseline.md)).
- [ ] Save-game system. Also finish or retire the placeholder `Recording` wiring for `engine play` ([ADR-0010](docs/decisions/0010-live-input-and-windowed-run-loop.md)).
- [ ] UI beyond screen-space text: panels, buttons, world-space text; text alignment/anchoring (centred and right-aligned, relative to the window) and glyphs beyond printable ASCII (*campsite P30*) ([ADR-0014](docs/decisions/0014-text-rendering-and-minimal-ui.md)).
- [ ] Mouse buttons and scroll. Cursor delta and grab already exist (`MouseDelta`); nothing needs clicks yet (*campsite P13*).
- [ ] Gamepad input.

## Ship readiness backlog

- [ ] Packaging beyond one Linux directory ([ADR-0044](docs/decisions/0044-self-packaging-game-binaries.md)): several scenes per package, Windows/macOS layouts and libraries, an archive or installer (AppImage/Flatpak, `.zip`), and assets named from game Rust code.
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
