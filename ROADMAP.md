# Roadmap

The plan for Weft, as a checklist. Each item is one line plus a link to wherever its details live: a design doc in [`docs/design/`](docs/design/), an ADR in [`docs/decisions/`](docs/decisions/), or the code itself. What's already been built is in [`docs/history.md`](docs/history.md).

**This is a living document.** Reorder, add, cut, or rewrite items whenever real implementation shows a better path. Don't build something just because it's written here.

## Direction

**Goal: realistic, high-fidelity 3D games, built and operated by AI agents.** Phases 0–19 built the foundations: a deterministic ECS core, a text scene format, a headless-first `wgpu` renderer with basic PBR and shadows, asset import, Lua scripting, physics, animation, audio, and a CLI/MCP surface over all of it. The next stretch is driven by two things:

1. **Realistic vertical slices.** Each is a small, playable, photoreal-looking environment built from real scanned assets, living in `games/`: the concrete consumer that decides what the engine needs next. The first, [`games/campsite`](games/campsite/ROADMAP.md) (a sunlit clearing), is finished and kept as a regression scene. The second, [`games/alley`](games/alley/ROADMAP.md), is a back alley at dusk going into night: many lights, an enclosed space, modular architecture ([ADR-0047](docs/decisions/0047-the-alley-as-the-second-vertical-slice.md)); finished (M4 signed off 2026-12-05) and kept as a regression scene too. The third, [`games/trail`](games/trail/ROADMAP.md), is a hillside trail through woodland in daylight: open terrain, dense foliage and long views, the first slice to push the [large-worlds](docs/design/large-worlds.md) track past culling and cascades. Both earlier slices are ~40 m across; this one is a few hundred metres, still short of needing origin rebasing or streaming. Water is left for a later slice ([ADR-0067](docs/decisions/0067-the-trail-as-the-third-vertical-slice.md)). Each keeps its own milestones and pain-point log, and pain points that need engine work become checklist items here, tagged with their ID (e.g. *campsite P2*, *alley P1*). The loop is in [`games/README.md`](games/README.md).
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

In order. Items are grouped by the game milestone they unblock ([campsite](games/campsite/ROADMAP.md), then [alley](games/alley/ROADMAP.md), then [trail](games/trail/ROADMAP.md)), so it's always clear which engine work a game is waiting on. When a group is done, that milestone is unblocked. Pull the next milestone's blockers into Now at that point.

- [x] **HDR render target + tone mapping.** The main pass renders into `Rgba16Float`, then a tone-map pass (AgX by default) writes the output format. Exposure and curve are set per `Camera`. → [ADR-0024](docs/decisions/0024-hdr-target-and-tone-mapping.md), [history](docs/history.md#phase-20--hdr-render-target--tone-mapping--done-2026-12-01)
- [x] **HDR environment maps + skybox.** `.hdr`/`.exr` import as `RGB9E5`, and `[environment] map` draws an equirect sky. → [ADR-0025](docs/decisions/0025-hdr-environment-maps-and-skybox.md), [history](docs/history.md#phase-21--hdr-environment-maps--skybox--done-2026-12-01)
- [x] **Mipmaps.** Full mip chains are built on the CPU at upload (sRGB-correct, normals renormalized, HDR maps included), sampled trilinear + 16× anisotropic. → [ADR-0026](docs/decisions/0026-cpu-mip-chains-and-anisotropic-sampling.md), [history](docs/history.md#phase-22--mipmaps--done-2026-12-01)
- [x] **Vertical slice scaffold.** `games/campsite`: a CC0 campsite clearing in first person, with its own roadmap and pain-point log, a manifest-driven Poly Haven fetch (`tools/asset-fetch/polyhaven.py`), and a baseline screenshot. → [ADR-0027](docs/decisions/0027-vertical-slice-and-pain-point-loop.md), [game roadmap](games/campsite/ROADMAP.md), [history](docs/history.md#phase-23--vertical-slice-scaffold--done-2026-12-01)

- [x] **Campsite M1 blockers** (looks right in daylight; M1 signed off 2026-12-01): material UV transform, storage-buffer light list, image-based lighting, MSAA, PCF soft shadows. → [ADR-0028](docs/decisions/0028-material-uv-transform.md), [ADR-0030](docs/decisions/0030-storage-buffer-light-list.md), [ADR-0031](docs/decisions/0031-cpu-prefiltered-image-based-lighting.md), [ADR-0032](docs/decisions/0032-msaa-on-the-hdr-target.md), [ADR-0033](docs/decisions/0033-fixed-kernel-pcf-soft-shadows.md), [history](docs/history.md#phase-24--material-uv-transform--done-2026-12-01) (phases 24, 26–29)

- [x] **Campsite M2 blockers** (feels right to walk; M2 signed off 2026-12-02): collider offsets and a cylinder shape, prefabs, character-controller settings and a half-space collider. → [ADR-0034](docs/decisions/0034-collider-offset-and-cylinder-shape.md), [ADR-0035](docs/decisions/0035-load-time-prefabs.md), [ADR-0036](docs/decisions/0036-character-settings-and-half-space-ground.md), [history](docs/history.md#phase-30--collider-offsets-and-a-cylinder-shape--done-2026-12-01) (phases 30–32)
- [x] **Campsite M3 blockers** (a tiny bit of game; M3 signed off 2026-12-02): emissive materials, bloom, additive particles, environment-map crossfade, scene settings in the world dump. → [ADR-0037](docs/decisions/0037-emissive-materials.md), [ADR-0038](docs/decisions/0038-energy-conserving-bloom.md), [ADR-0039](docs/decisions/0039-additive-particles-as-a-function-of-age.md), [ADR-0040](docs/decisions/0040-environment-map-crossfade.md), [ADR-0041](docs/decisions/0041-scene-settings-in-the-world-dump.md), [history](docs/history.md#phase-33--emissive-materials--done-2026-12-02) (phases 33–37)
- [x] **Campsite M4 blockers** (ship it; M4 signed off 2026-12-02): sun disc at the directional light, occlusion maps with specular occlusion, ground-occluded lower hemisphere, packaging. → [ADR-0042](docs/decisions/0042-sun-disc-at-the-directional-light.md), [ADR-0043](docs/decisions/0043-occlusion-maps-and-specular-occlusion.md), [ADR-0044](docs/decisions/0044-self-packaging-game-binaries.md), [ADR-0045](docs/decisions/0045-ground-occluded-lower-hemisphere.md), [history](docs/history.md#phase-38--sun-disc-at-the-directional-light--done-2026-12-02) (phases 38–41)

- [x] **Second vertical slice scaffold.** `games/alley`: a 42 m back alley at dusk from Poly Haven's CC0 "hidden_alley" collection, its walls assembled from modular facade kits by a generator, lamps and lit windows, a city-night loop, walked with the first-person controller, now an engine built-in (`engine-controller`). Its own roadmap, an 18-item pain-point log and four baseline screenshots. → [ADR-0046](docs/decisions/0046-shared-first-person-controller.md), [ADR-0047](docs/decisions/0047-the-alley-as-the-second-vertical-slice.md), [game roadmap](games/alley/ROADMAP.md), [history](docs/history.md#phase-42--second-vertical-slice-scaffold-the-alley--done-2026-12-02)

- [x] **Alley M1 blockers** (looks right at dusk and night; engine side done 2026-12-03, and the game-side night sky and fade, phase 50; M1 signed off 2026-12-04): alpha modes and cutouts, KHR_texture_transform and double-sided materials, spot lights, shadows from spot and point lights, cascaded shadow maps, two-sided shadows from one-sided meshes, local light probes (box probes captured from inside the scene, the sky relit through their visibility every frame, *alley P1*). → [ADR-0048](docs/decisions/0048-alpha-modes-cutout-and-a-blend-stand-in.md), [ADR-0049](docs/decisions/0049-texture-transform-rotation-and-double-sided-materials.md), [ADR-0050](docs/decisions/0050-spot-lights.md), [ADR-0051](docs/decisions/0051-shadows-from-spot-and-point-lights.md), [ADR-0052](docs/decisions/0052-cascaded-shadow-maps.md), [ADR-0053](docs/decisions/0053-two-sided-shadows-from-one-sided-meshes.md), [ADR-0054](docs/decisions/0054-local-light-probes.md), [history](docs/history.md#phase-43--alpha-modes-on-import--alpha-cutout--done-2026-12-03) (phases 43–49)

- [x] **Alley M2 blockers** (walkable and scaled; M2 signed off 2026-12-04): frustum culling and instanced batches, nested prefabs (kits) and library includes, import naming parts after glTF nodes with kits imported as prefab libraries, drawables and shadow maps kept across frames (*alley P2, P3, P12, P46*). Compound colliders weren't needed (collider-only prefab parts compose instead) and went back to the physics backlog. → [ADR-0055](docs/decisions/0055-frustum-culling-and-instanced-batches.md), [ADR-0056](docs/decisions/0056-nested-prefabs-and-library-includes.md), [ADR-0057](docs/decisions/0057-import-names-parts-after-gltf-nodes.md), [ADR-0058](docs/decisions/0058-drawables-kept-across-frames.md), [history](docs/history.md#phase-51--frustum-culling--instanced-drawing--done-2026-12-04) (phases 51–58, 54–57 game-side)

- [x] **Alley M3 blockers** (the errand and ambient life; M3 signed off 2026-12-04): kinematic bodies that follow their `Transform` (moving doors), a visibility switch for drawables, an animated rat (a rig rebuilt from skin weights, every glTF animation as a clip, crossfades), spatial audio heard from the camera, mouse buttons (*alley P16, P32; campsite P13, P25, P33*). → [ADR-0059](docs/decisions/0059-moving-doors-kinematic-bodies-follow-their-transform.md), [ADR-0060](docs/decisions/0060-a-visibility-switch-for-drawables.md), [ADR-0061](docs/decisions/0061-an-animated-rat-rig-from-skin-weights-and-clip-crossfades.md), [ADR-0062](docs/decisions/0062-spatial-audio-one-placement-function-for-mix-and-play.md), [ADR-0063](docs/decisions/0063-mouse-buttons-in-input-and-presses-latched-to-a-tick.md), [history](docs/history.md#phase-59--moving-doors-kinematic-bodies-follow-their-transform--done-2026-12-04) (phases 59–63)

- [x] **Alley M4 blockers** (ship it; M4 signed off 2026-12-05 after a play-test of the packaged build): components declare what they need, so a scene entity missing a companion fails to load (`SCENE_MISSING_COMPONENT`, `PHYSICS_BODY_INCOMPLETE`), and skinned meshes that cull by their posed joint boxes (*alley P51, P54*). → [ADR-0064](docs/decisions/0064-components-declare-what-they-need.md), [ADR-0065](docs/decisions/0065-skinned-meshes-cull-by-their-posed-joint-boxes.md), [history](docs/history.md#phase-67--components-declare-what-they-need--done-2026-12-05) (phases 67–70, 69–70 game-side)

- [x] **Store JPEG sources as JPEG.** A JPEG texture, loose or in a glTF, is stored as its own bytes and decoded at upload to the pixels its PNG re-encoding held; anything else is stored as PNG, as before. Both games' stores and scenes moved to the new hashes, every frame unchanged. The packaged alley went from 291 MB to 187 MB (its 101 textures 181 → 76 MB), the campsite's from 122 to 94 MB, and the alley's store from 343 to 233 MB. *campsite P5, alley P15.* → [ADR-0066](docs/decisions/0066-jpeg-textures-stored-as-jpeg.md), [history](docs/history.md#phase-71--store-jpeg-sources-as-jpeg--done-2026-12-05)
- [x] **Third vertical slice scaffold.** `games/trail`: a ~555 m trail climbing ~50 m up a generated hillside through a fir wood from Poly Haven's CC0 "pine_forest" collection, in daylight, walked with the first-person controller. The hill is a deterministic generator's: a terrain mesh, a tread ribbon, 10,497 tilted boxes for its collider, and 21,000 entities of woodland. Its own roadmap, a 19-item pain-point log with measurements and five baseline screenshots. Of the expected pressures, M0 confirmed LOD and impostors (the firs are millions of triangles each; a thinned wood of 732 takes ~0.35 s a frame, *trail P5*), terrain with blended materials (*P1, P3, P11*), haze (*P10*), a heightfield collider and many fixed bodies (*P2, P7*); not GPU-compressed textures (the store is meshes, *P14*). Foliage culling and batching held up (7,385 instances in 38 draws); AA, SSAO and wind wait for a frame rate to judge them in motion. → [ADR-0067](docs/decisions/0067-the-trail-as-the-third-vertical-slice.md), [game roadmap](games/trail/ROADMAP.md), [history](docs/history.md#phase-72--third-vertical-slice-scaffold-the-trail--done-2026-12-05)

- [x] **Trail M1 blockers** (looks right in daylight, and fast enough to judge walking; engine side done 2026-12-05, M1 sign-off awaits the user's play-test): mesh levels of detail and impostors, heightmap terrain with blended ground layers and its heightfield collider, distance haze (*trail P1–P5, P7, P10, P11*).
  - [x] **Mesh LOD and impostors.** Distant copies of a mesh drawn with a fraction of its triangles, the furthest as impostors (a camera-facing card from captured views), so a dense wood of multi-million-triangle firs draws in a few milliseconds. At M0 every fir cost ~0.45 ms a frame wherever it was, nearly all of it the main pass's vertex work. *trail P5* (and *P6*'s hang). → [large worlds](docs/design/large-worlds.md), [ADR-0068](docs/decisions/0068-mesh-lod-generated-at-import-and-chosen-by-screen-size.md) (levels, the 732-fir start view 353 → 24 ms), [ADR-0069](docs/decisions/0069-impostors-baked-at-import-as-the-last-level.md) (impostors: the full 1,399-fir wood in 15–25 ms), [history](docs/history.md#phase-73--mesh-levels-of-detail--done-2026-12-05), [history](docs/history.md#phase-74--impostors-and-the-trails-full-wood--done-2026-12-05)
  - [x] **Heightmap terrain with blended ground materials.** A heightmap drawn as terrain, painted with several ground materials blended by weight maps, with a macro variation to break the tiling, so a path is worn into the floor rather than a strip laid on it. *trail P1, P3, P11; campsite P11.* Done with the heightfield collider pulled forward from M2 (*P2, P4, P7*): a 16-bit PNG heightmap (`engine import --heightmap`), a `Terrain` in 64-cell chunks with five levels each and skirts, up to eight layers laid on by masks with height blending, anti-tiling and macro variation, and `kind = "terrain"` colliders on the same triangles. The trail's hill is 130 chunks, its frames within a millisecond of the old mesh's, its tick 2.42 → 0.34 ms (12,626 → 2,130 colliders) and its load 0.44 → 0.22 s. → [ADR-0070](docs/decisions/0070-heightmap-terrain-with-blended-ground-layers.md), [history](docs/history.md#phase-75--heightmap-terrain-with-blended-ground-layers--done-2026-12-05)
  - [x] **Distance haze.** Aerial perspective (height and distance fog toward the sky's color), so far slopes recede. *trail P10.* Done as `[environment.haze]`, off by default and in the world dump: exponential height fog integrated exactly along each view ray past a clear start distance, fading every surface (meshes, cutouts, impostors, terrain; particles dimmed) toward a blurred table of the sky in the view direction plus an optional sun glow, before bloom and the tone map. Its code sits behind a pipeline constant, so the campsite and the alley render byte-identically. On the trail, +0.3–0.9 ms a frame at 1280×720. → [ADR-0071](docs/decisions/0071-distance-haze-as-analytic-height-fog-per-fragment.md), [history](docs/history.md#phase-76--distance-haze--done-2026-12-05)

### Not blocking a game milestone

- [x] **Game-registry-aware CLI/MCP.** `engine_cli::Game` parameterizes every operation, the clap CLI (`cli::main`), and the MCP server (`WeftServer::for_game`) by a game's own registry and defaults. `campsite` is now the full CLI plus `campsite mcp`. *campsite P4.* → [ADR-0029](docs/decisions/0029-game-registry-aware-cli-mcp.md), [AGENTS.md](AGENTS.md#driving-a-game-not-just-the-engine), [history](docs/history.md#phase-25--game-registry-aware-climcp--done-2026-12-01)
- [ ] **Clustered light culling.** A compute pass bins lights into view-space clusters, and the forward shader loops only over its cluster's lights. → [rendering](docs/design/rendering.md#4-clustered-lighting)

## Rendering backlog

→ [docs/design/rendering.md](docs/design/rendering.md)

- [ ] Sphere point lights: a source `radius` on point lights, so a light a few centimetres from a surface (a fire's light among its logs and stones) softens instead of hitting inverse-square's near-field spike. *campsite P34.* With it, shadows whose penumbra follows the source's size (PCSS), so a lantern's frame can cast again without throwing hard wedges across the street (*alley P28*; [ADR-0051](docs/decisions/0051-shadows-from-spot-and-point-lights.md)).
- [x] Shadows from one-sided shells seen from behind: `MeshRef.two_sided_shadow`, moved to Now for alley M1 and done ([ADR-0053](docs/decisions/0053-two-sided-shadows-from-one-sided-meshes.md)). *alley P31.*
- [x] Per-object shadow-casting opt-out: `MeshRef.casts_shadow`, done with local-light shadows ([ADR-0051](docs/decisions/0051-shadows-from-spot-and-point-lights.md)).
- [ ] Sorted alpha blending (glass, smoke). `"blend"` materials draw as an opaque stand-in, blended over black, today ([ADR-0048](docs/decisions/0048-alpha-modes-cutout-and-a-blend-stand-in.md)); cutouts are done, two-sided too ([ADR-0049](docs/decisions/0049-texture-transform-rotation-and-double-sided-materials.md)).
- [ ] Screen-space ambient occlusion (SSAO or GTAO), multiplied with material occlusion maps ([ADR-0043](docs/decisions/0043-occlusion-maps-and-specular-occlusion.md)), with GTSO from its bent normals. *campsite P15*; contact darkening for *alley P1*.
- [ ] Color grading (bloom moved to Now for campsite M3).
- [ ] Specular anti-aliasing: Toksvig-style roughness from normal-map variance, baked into the mip chain, so bumpy glossy surfaces don't crawl. *campsite P16.*
- [ ] Temporal anti-aliasing (TAA), later upscaling. Also addresses shading aliasing MSAA can't (*campsite P16*).
- [ ] Screen-space reflections (reflection probes done as local light probes, [ADR-0054](docs/decisions/0054-local-light-probes.md)).
- [ ] Light probes that keep up with moving lights: a sun moving every tick or a flickering lamp recaptures every probe each frame it changes (~0.2 s on the alley). Time-sliced recapture (a probe or a face a frame), GPU prefiltering, or a relit layer per directional light, like the sky's. *alley P32.* → [ADR-0054](docs/decisions/0054-local-light-probes.md)
- [ ] An option to draw `ground_albedo`'s ground below the horizon in the visible sky, not only in the lighting ([ADR-0045](docs/decisions/0045-ground-occluded-lower-hemisphere.md)), for pure skies seen past a scene's edge. *alley P9.*
- [ ] Particles beyond additive emitters ([ADR-0039](docs/decisions/0039-additive-particles-as-a-function-of-age.md)): sorted alpha-blended smoke, lit particles, soft-particle depth fade, world interaction (collisions, wind), GPU evaluation for large counts.
- [ ] Cables: a thin tube (or camera-facing ribbon) along a sagging curve between two points, for overhead wires, hanging cables and ropes, so they're round close up and follow their anchors when one moves. The alley's line is 70 stretched cubes written by a script today. *alley P44.*
- [x] Skinned meshes that cull: moved to Now for alley M4 and done ([ADR-0065](docs/decisions/0065-skinned-meshes-cull-by-their-posed-joint-boxes.md)). *alley P54.*
- [ ] Decals.
- [x] Distance haze: moved to Now for trail M1 and done ([ADR-0071](docs/decisions/0071-distance-haze-as-analytic-height-fog-per-fragment.md)). *trail P10.*
- [ ] Wind sway for foliage (a vertex displacement by height and a wind field). *trail P17*, trail M3.
- [ ] Volumetric fog / light shafts.
- [ ] Global illumination beyond IBL (baked lightmaps/probes, then possibly real-time).
- [ ] Built-in mesh UVs are vertically flipped: the built-in cube and plane put UV `(0, 0)` at a face's bottom-left while texture row 0 is the image's top, so textures appear upside down compared with glTF assets. Fixing it moves every built-in-mesh golden (noted in [history](docs/history.md), Phase 24).
- [ ] A frame-time readout: GPU and CPU milliseconds per pass in `render --format json`'s `stats`, and an on-screen or logged readout in `play`. Every frame time in the slices' logs came from a temporary bench. *trail P16*, trail M2.
- [ ] Exploit per-frame buffer pooling in the one-shot render paths (`render_scene`/`render_scene_with_context`).

## Large worlds backlog

→ [docs/design/large-worlds.md](docs/design/large-worlds.md)

- [ ] Mesh LOD (distance-based swap), then impostors for very distant objects: moved to Now for trail M1. *trail P5.*
- [ ] Occlusion culling.
- [ ] Camera-relative rendering / origin rebasing. `Transform.position` is `f32`, which jitters at kilometer scale.
- [x] Heightmap terrain: moved to Now for trail M1 and done, with blended ground materials and its heightfield collider ([ADR-0070](docs/decisions/0070-heightmap-terrain-with-blended-ground-layers.md)). *campsite P11; trail P1, P2, P3, P4, P7, P11.*
- [ ] Placing things on terrain from a scene: a load-time snap of a placement to the ground's height and normal (`TerrainGrid::height_at`/`normal_at` exist in Rust; the trail's generator places with the same triangulation today). *trail P8*, trail M2.
- [ ] Terrain beyond a few hundred metres: triplanar layers for cliffs, compressed or virtual layer textures (the trail's terrain holds ~105 MB of GPU textures), clipmaps or a quadtree once a world streams ([ADR-0070](docs/decisions/0070-heightmap-terrain-with-blended-ground-layers.md)'s revisit list). *trail P23.*
- [ ] Instanced scatter: placements of a mesh with no entity each, for foliage by the ten thousand. The trail's 21,000 entities load in 0.38 s, so not yet. *trail P9.*
- [ ] World streaming (chunked load/unload of entities and assets).
- [ ] GPU-driven culling and draw submission.

## Assets backlog

→ [docs/design/assets.md](docs/design/assets.md)

- [ ] GPU-compressed textures (KTX2 / BC7). Needed once scenes carry many high-resolution texture sets. Not yet: the trail's store is meshes (*trail P14*).
- [ ] Mesh quantization and compression (16-bit positions and UVs, octahedral normals, or meshopt), for stores and packages that are mostly vertices: the trail's 792 MB store is ~500 MB of fir meshes at 48 bytes a vertex. *trail P14*, trail M4.
- [ ] FBX/OBJ → glTF conversion: `tools/asset-fetch/blender_convert.py` exists and converted the alley's rat from its .blend ([ADR-0061](docs/decisions/0061-an-animated-rat-rig-from-skin-weights-and-clip-crossfades.md)). Left: a real FBX rig and an OBJ through it, and a way to run it outside the Poly Haven fetch's manifest.
- [ ] glTF instancing: a mesh referenced by several nodes. This is a structured error today.
- [ ] Parent/child transform hierarchy. Multi-part assets import as flat siblings today, each node's placement baked into its mesh (or, with `--kit`, dropped: a prefab per node, [ADR-0057](docs/decisions/0057-import-names-parts-after-gltf-nodes.md)). No asset needs it yet.
- [ ] Multi-part skinned characters: more than one skinned mesh per file, kept in animation lockstep.
- [ ] Texture/mesh hot-reload under `--watch`. Scenes and Lua already hot-reload.
- [x] Store JPEG sources as JPEG: moved to Now, ahead of the trail, and done ([ADR-0066](docs/decisions/0066-jpeg-textures-stored-as-jpeg.md)). *campsite P5, alley P15.*
- [ ] Import `KHR_lights_punctual` spot and point lights as `Light` entities (a light's node gives its position, and its −Z its direction). Not done with spot lights ([ADR-0050](docs/decisions/0050-spot-lights.md)): no asset in either game has one, the engine's light units aren't physical (*alley P13*), and glTF's range is optional. Until then a file's lights are dropped without a word, which should at least be reported.
- [x] `engine import` (and `weft_import`) report each imported mesh's bounds (AABB) in `parts[].bounds`, done with named parts ([ADR-0057](docs/decisions/0057-import-names-parts-after-gltf-nodes.md)). *campsite P19, alley P8, P19.*
- [x] `engine import --prefab <name>` emits a file as one `[prefab.<name>]` with named parts, and `--kit` a prefab per node ([ADR-0057](docs/decisions/0057-import-names-parts-after-gltf-nodes.md)). *campsite P21.*
- [x] `engine import --format json` returns the same object as `weft_import` (every hash, plus `parts`), built in one place ([ADR-0057](docs/decisions/0057-import-names-parts-after-gltf-nodes.md)). *campsite P9.*
- [ ] CC0 fetch tooling, beyond what the slice needed: search from the CLI, ambientCG, and texture sets assembled into a `Material` fragment. `tools/asset-fetch/polyhaven.py` covers manifest-driven Poly Haven fetch + import, and `tools/asset-fetch/direct.py` URL-pinned files (the slices' CC0 Freesound audio) with an optional seamless-loop cut. → [sources](docs/design/assets.md#sources)

## Scene format backlog

- [ ] Runtime checks for what a component needs, beyond physics: the renderer, audio and controller skip a Rust-built entity missing part of its set (a `MeshRef` without a `Material`) without a word; scene files fail at load ([ADR-0064](docs/decisions/0064-components-declare-what-they-need.md)). The registry's `require` table, checked once per tick, would cover them all, once a game builds such entities at runtime.
- [ ] Entity names usable from Rust: `SceneName` is private to engine-scene, so game code and tests can't look up an entity by its scene name. *campsite P8.* The renderer's errors name entities by id too (`RENDER_INVALID_LIGHT`, `RENDER_SHADOW_BUDGET_EXCEEDED`'s casters). *alley P30.*
- [ ] Removing a prefab's component from one instance ([ADR-0035](docs/decisions/0035-load-time-prefabs.md)), or a nested prefab's part from one placement. Nested prefabs and library includes are done ([ADR-0056](docs/decisions/0056-nested-prefabs-and-library-includes.md)).
- [ ] Overriding a component on every leaf of a multi-part prefab instance at once (an instance's `components` are rejected on a prefab with parts, so turning off `casts_shadow` for a whole building means one override per leaf). *alley P47.*
- [ ] A repeat/array construct for kits (a row of windows, a gutter run), so a wall isn't one part per module placement, if a converted kit shows it's needed ([ADR-0056](docs/decisions/0056-nested-prefabs-and-library-includes.md)). The alley's converted walls didn't: with bay prefabs they're one line per bay, 134 in all (phase 54).
- [ ] Prefab namespaces, or a name prefix on `engine import --kit`: prefab names are one namespace across every library, and two kits from one publisher share module names, so the alley's fetch prefixes each kit's prefabs itself. *alley P36.*

## Gameplay & engine backlog

- [ ] Animation state machines; multiple simultaneous clips (layers, additive), root motion, IK ([ADR-0015](docs/decisions/0015-animation-data-pipeline.md)). A crossfade between two clips exists (`Animator.fade`, [ADR-0061](docs/decisions/0061-an-animated-rat-rig-from-skin-weights-and-clip-crossfades.md)). An opt-in way to step a scene without its animation assets (`animation` reads clips from the store every tick, so headless commands fail without it; the alley's CI tests carry a fixture store for the rat, *alley P53*).
- [ ] Physics: velocity-based kinematic bodies; Lua shape-casts; character settings stored on the body rather than per call ([ADR-0036](docs/decisions/0036-character-settings-and-half-space-ground.md); the first-person controller itself is now built in, [ADR-0046](docs/decisions/0046-shared-first-person-controller.md)); a step-up that holds at box corners, since rapier's autostep lifts a capsule sliding past one (*campsite P24*); a named collision-layer registry; mesh/convex-hull and compound colliders, plus a collider rotation offset (*campsite P18*, [ADR-0034](docs/decisions/0034-collider-offset-and-cylinder-shape.md); alley M2 didn't need them: static shapes compose from collider-only prefab parts, each part's `Transform` turning its box, so compound colliders are for a moving body of several shapes, and convex hulls for rounded props, which boxes fit only to ~5 cm, *alley P40, P41*); profile the step with many fixed bodies, which costs ~0.35 µs per static collider a tick (*alley P42*) and ~0.2 µs over the trail's 12,000 (2.3–2.8 ms a tick, *trail P7*; the heightfield took the trail to 2,130 colliders and 0.34 ms a tick, so it's no longer an M2 blocker); an opt-in collider that scales with `Transform.scale`, so one prefab's collider fits every placement size (*campsite P20, alley P11*); joints/constraints ([ADR-0018](docs/decisions/0018-physics-gameplay-substrate.md)).
- [ ] A proper capsule render mesh. The sandbox player is a scaled sphere.
- [ ] Audio (spatial audio done, [ADR-0062](docs/decisions/0062-spatial-audio-one-placement-function-for-mix-and-play.md); next: occlusion and reverb if a slice asks, a listener other than the camera, placing a one-shot from Lua, a loop's start offset or a seeded random one so copies of a loop don't play in step (*alley P55*), a listener override for `mix` (and a camera for `render`) to audition a spot or a walk without a scratch scene (*alley P56*)): named mixer groups per source rather than loops→music and one-shots→sfx (*campsite P26*), pause/resume, real-time fades, music layering, streaming large files (*campsite P28*: a 135 s bed is ~52 MB decoded) ([ADR-0016](docs/decisions/0016-audio-playback-baseline.md)).
- [ ] Save-game system. Also finish or retire the placeholder `Recording` wiring for `engine play` ([ADR-0010](docs/decisions/0010-live-input-and-windowed-run-loop.md)).
- [ ] UI beyond screen-space text: panels, buttons, world-space text; text alignment/anchoring (centred and right-aligned, relative to the window) and glyphs beyond printable ASCII (*campsite P30*) ([ADR-0014](docs/decisions/0014-text-rendering-and-minimal-ui.md)).
- [ ] Mouse scroll (a per-tick delta like `MouseDelta`, with a line-vs-pixel unit decision), and mouse motion and scroll readable from Lua. Cursor delta, grab and buttons exist (`MouseDelta`, `Input`'s `MouseButton`s, [ADR-0063](docs/decisions/0063-mouse-buttons-in-input-and-presses-latched-to-a-tick.md)) (*campsite P13*).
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

- A lost GPU device panics the process: a frame long enough to trip the driver's timeout (the trail's 1,370-fir wood, ~0.65 s) reset the GPU, and wgpu's default error handler panicked in `Device::poll` ("Parent device is lost"). It should fail as a structured `RENDER_*` error on every surface (an error scope or `on_uncaptured_error`, and a device-lost callback), not a panic. *trail P6.*
