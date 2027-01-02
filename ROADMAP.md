# Roadmap

The plan for Weft, as a checklist. Each item is one line plus a link to wherever its details live: a design doc in [`docs/design/`](docs/design/), an ADR in [`docs/decisions/`](docs/decisions/), or the code itself. What's already been built is in [`docs/history/`](docs/history/README.md).

**This is a living document.** Reorder, add, cut, or rewrite items whenever real implementation shows a better path. Don't build something just because it's written here.

## Direction

**Goal: realistic, high-fidelity 3D games, built and operated by AI agents.** Phases 0–19 built the foundations: a deterministic ECS core, a text scene format, a headless-first `wgpu` renderer with basic PBR and shadows, asset import, Lua scripting, physics, animation, audio, and a CLI/MCP surface over all of it. The next stretch is driven by two things:

1. **Realistic vertical slices.** Each is a small, playable, photoreal-looking environment built from real scanned assets, living in `games/`: the concrete consumer that decides what the engine needs next. Four are finished and kept as regression scenes: [`games/campsite`](games/campsite/ROADMAP.md) (a sunlit clearing), [`games/alley`](games/alley/ROADMAP.md) (a back alley from dusk into night: many lights, modular architecture, [ADR-0047](docs/decisions/0047-the-alley-as-the-second-vertical-slice.md)), [`games/trail`](games/trail/ROADMAP.md) (a few-hundred-metre wooded hillside in daylight: terrain, dense foliage, long views, [ADR-0067](docs/decisions/0067-the-trail-as-the-third-vertical-slice.md)) and [`games/hiker`](games/hiker/ROADMAP.md) (a realistic character walked in third person on the trail's hillside, [ADR-0086](docs/decisions/0086-the-hiker-as-the-fourth-vertical-slice.md)). The next isn't chosen; water is the likely one, and [`games/lake`](games/lake/ROADMAP.md) is its start. Each keeps its own milestones and pain-point log, and pain points that need engine work become checklist items here, tagged with their ID (e.g. *campsite P2*, *alley P1*). The loop is in [`games/README.md`](games/README.md).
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
- When it's done: check it off here, add a numbered phase entry to [`docs/history/`](docs/history/README.md), and write an ADR for any decision worth remembering *why*. When a section's items are all done, trim them to a one-line summary so this file stays short.
- A design doc in `docs/design/` describes the *current* plan for an area and gets edited freely. ADRs and `history/` are records and don't get rewritten in hindsight.

---

## Now

In order. Items are grouped by the game milestone they unblock ([campsite](games/campsite/ROADMAP.md), then [alley](games/alley/ROADMAP.md), then [trail](games/trail/ROADMAP.md), then [hiker](games/hiker/ROADMAP.md)), so it's always clear which engine work a game is waiting on. When a group is done, that milestone is unblocked. Pull the next milestone's blockers into Now at that point. Engine-health groups (from a whole-engine review) sit between milestones, where the code they touch is next worked on.

Done so far (details in each ADR and [history](docs/history/README.md)):

- [x] **Renderer groundwork and the campsite scaffold** (phases 20–23): HDR target and tone mapping, HDR environment maps and skybox, mipmaps, `games/campsite`. → ADR [0024](docs/decisions/0024-hdr-target-and-tone-mapping.md)–[0027](docs/decisions/0027-vertical-slice-and-pain-point-loop.md)
- [x] **Campsite M1–M4 blockers** (signed off 2026-12-01/02; phases 24–41): UV transform, storage-buffer lights, IBL, MSAA, PCF shadows; collider offsets, prefabs, character settings; emissive, bloom, particles, environment crossfade, settings in the dump; sun disc, occlusion maps, ground-occluded hemisphere, packaging. → ADR [0028](docs/decisions/0028-material-uv-transform.md)–[0045](docs/decisions/0045-ground-occluded-lower-hemisphere.md)
- [x] **Alley scaffold and M1–M4 blockers** (signed off 2026-12-04/05; phases 42–70): built-in first-person controller; alpha cutouts, double-sided materials, spot lights, local-light shadows, cascades, light probes; culling and instancing, nested prefabs, named import parts, kept drawables; kinematic doors, visibility, an animated rat, spatial audio, mouse buttons; components declaring what they need, skinned culling. → ADR [0046](docs/decisions/0046-shared-first-person-controller.md)–[0065](docs/decisions/0065-skinned-meshes-cull-by-their-posed-joint-boxes.md)
- [x] **JPEG textures stored as JPEG and the trail scaffold** (phases 71–72). → ADR [0066](docs/decisions/0066-jpeg-textures-stored-as-jpeg.md), [0067](docs/decisions/0067-the-trail-as-the-third-vertical-slice.md)
- [x] **Trail M1 blockers** (signed off 2026-12-05; phases 73–76): mesh LOD and impostors, heightmap terrain with blended layers and its collider, distance haze. → ADR [0068](docs/decisions/0068-mesh-lod-generated-at-import-and-chosen-by-screen-size.md)–[0071](docs/decisions/0071-distance-haze-as-analytic-height-fog-per-fragment.md)
- [x] **Engine health, before trail M2** (done 2026-12-07; phases 77–78): `gpu.rs` split, the error contract everywhere, the determinism guarantee pinned down. → ADR [0072](docs/decisions/0072-backstops-for-panics-gpu-faults-and-runaway-scripts.md), [0073](docs/decisions/0073-what-byte-for-byte-covers-sorted-lua-pairs-and-one-tick-number.md)
- [x] **Trail M2 blockers** (signed off 2026-12-07; phases 79–84): `Grounded`, frame-time readout, cascades casting what they resolve, ECS change stamps, instanced `Scatter`. → ADR [0074](docs/decisions/0074-grounded-placements-settled-on-the-terrain-at-load.md)–[0078](docs/decisions/0078-instanced-scatter-placements-without-entities-culled-by-cell.md)
- [x] **Engine health, after trail M2** (done 2026-12-08; phases 85–87): uploads in bounded submissions, live component edits, one operations layer for CLI and MCP. → ADR [0079](docs/decisions/0079-uploads-paced-in-bounded-submissions.md)–[0081](docs/decisions/0081-one-operations-layer-for-cli-and-mcp.md)
- [x] **Trail M3 blockers** (signed off 2026-12-08; phases 88–89): wind sway, reworked after its play-test. → ADR [0082](docs/decisions/0082-wind-sway-bent-in-the-vertex-shader-by-the-sims-time.md), [0083](docs/decisions/0083-wind-sway-a-placement-bend-and-per-piece-detail.md)
- [x] **Trail M4 blockers** (signed off 2026-12-09; phases 90–91): meshes quantized and compressed, GPU-driven culling with indirect draws and a depth prepass. → ADR [0084](docs/decisions/0084-meshes-stored-quantized-and-compressed.md), [0085](docs/decisions/0085-gpu-driven-culling-indirect-draws-and-a-depth-prepass.md)
- [x] **Engine health, before the fourth slice** (done 2026-12-09; phase 92): the Known issues — skinned shading at the weighted position, heightmaps past the texture size, the environment round trip, no zero UVs under textures, the first-person capsule at rest.

- [x] **Fourth vertical slice scaffold: the hiker** (M0 signed off 2026-12-10; phase 93): a Rocketbox character (MIT) walked in third person on the trail's hillside, reused by link; a thin game-side controller around `FirstPerson`; 20 pain points. → ADR [0086](docs/decisions/0086-the-hiker-as-the-fourth-vertical-slice.md)

- [x] **Hiker M1 blockers** (signed off 2026-12-30; phases 94–99): one animator per skeleton and clips by name, root motion, mouse scroll, the engine's third-person controller and camera with shape-casts, input in recordings, the raised view's frame (shadow layers kept by their casters, a detail setting). → ADR [0087](docs/decisions/0087-one-animator-per-skeleton-and-clips-by-name.md)–[0092](docs/decisions/0092-a-detail-setting-for-levels-of-detail-and-shadow-layers-kept-by-their-casters.md)

- [x] **Hiker M2 blockers** (signed off 2026-12-31; phases 100–104): a render from another viewpoint, a corner-safe step-up and character settings on the body, foot IK on terrain, turning on the spot by clips and about the planted foot, skeletons and clips quantized with hashes that survive a re-import. → ADR [0093](docs/decisions/0093-render-from-another-viewpoint.md)–[0097](docs/decisions/0097-skeletons-and-clips-quantized-and-kept-across-reimports.md)

- [x] **Hiker M3 blockers** (signed off 2026-12-31; phases 105–108; engine capabilities only, by the user's choice): joint names and attachment to a joint, animation layers and additive clips, a state machine as data with speed blends and clip events, the ground underfoot read on the CPU and footsteps by it. → ADR [0098](docs/decisions/0098-joint-names-and-attachment-to-a-joint.md)–[0101](docs/decisions/0101-the-ground-underfoot-read-on-the-cpu-and-footsteps-by-clip-event.md)

- [x] **Hiker M4 blockers** (signed off 2027-01-01; phases 109–113): skinned levels of detail, a texture size cap at import, one side kept of a card modelled twice, screen-space ambient occlusion, block-compressed textures (BC7), the package checked. → ADR [0102](docs/decisions/0102-skinned-levels-of-detail.md)–[0106](docs/decisions/0106-textures-compressed-to-bc7-at-import.md)

### A game in its own repository

The next game, a first-person one of fighting robots on a small map, lives outside this repository. What it needs of the engine before its first slice:

- [x] **Weft as a dependency** (phase 119): hecs by path instead of a patch only this workspace saw, and a game outside the workspace that CI builds. → [ADR-0118](docs/decisions/0118-hecs-by-path-so-a-game-can-live-in-its-own-repository.md)
- [x] **Queries and pushes for combat** (phase 120): rays and sweeps filtered by collision group, sensors and any number of entities; what's within a shape, for a blast; impulses, and a velocity to start with. → [ADR-0119](docs/decisions/0119-queries-that-choose-what-they-see-and-bodies-that-start-moving.md)
- [x] **Prefabs spawned at runtime** (phase 121), by name and place, with their parts found by name and the same checks as at load. The scene lists which (`spawnable`), and a package has everything they use. → [ADR-0120](docs/decisions/0120-prefabs-spawned-while-the-sim-runs-from-a-list-the-scene-gives.md)
- [x] **Triangle-mesh colliders** (phase 122) for a map's fixed geometry, from the store, scaled as they're drawn. → [ADR-0121](docs/decisions/0121-triangle-mesh-colliders-from-the-store-for-fixed-geometry.md)
- [x] **View models** (phase 123): a weapon in the camera's space with its own field of view, lit by the scene, that no wall cuts into. → [ADR-0122](docs/decisions/0122-view-models-in-the-cameras-space-over-the-finished-world.md)
- [x] **A HUD for any window** (phase 124): text and flat quads hung from nine anchors, the picture's size for systems to read, and the game's own window title. → [ADR-0123](docs/decisions/0123-hud-anchors-flat-quads-and-the-viewports-size.md)

What playing its first slice (Apex Lost) asked for:

- [x] **Leaving physics and coming back** (phase 125): `RigidBody` and `Collider` taken off a living entity and put back, and a kinematic part let go of to fall. → [ADR-0124](docs/decisions/0124-a-living-entity-can-leave-physics-and-come-back.md)
- [x] **Children on their parents** (phase 126): `ChildOf`, by name or by prefab part, placed after every system, that go with a despawned parent or are let go. → [ADR-0125](docs/decisions/0125-children-placed-on-their-parents-after-every-system.md)
- [x] **Particles that stay, and bursts** (phase 127): `space = "world"` leaves each where it was born; `burst` and `despawn` make a one-shot. → [ADR-0126](docs/decisions/0126-particles-that-stay-where-theyre-born-and-bursts.md)
- [x] **Beams** (phase 128): `Beam`, a strip of light between two points, that fades and despawns by itself or is the game's to hold. → [ADR-0127](docs/decisions/0127-beams-from-one-point-to-another.md)
- [x] **A respawn in one tick** (phase 129): `teleport`, or a `Teleport` on the body, puts a player somewhere at rest and looking its way, camera and all; `PhysicsState::teleport` any body. → [ADR-0128](docs/decisions/0128-a-body-put-somewhere-else-within-a-tick.md)
- [x] **A run's frames, and text beyond ASCII** (phase 130): `render --every` draws a run to numbered PNGs or an `.mp4` in one go, and HUD text has any character its font, or the engine's, has. → [ADR-0129](docs/decisions/0129-a-runs-frames-in-one-render-and-text-beyond-ascii.md)
- [x] **A town** (phase 131): stairs and porches with real treads climbed, terrain rays without cracks, mesh and texture caches that grow with the scene, and thousands of fixed bodies for next to no tick time. → ADR [0131](docs/decisions/0131-stairs-as-steep-as-people-build-and-terrain-rays-without-cracks.md), [0132](docs/decisions/0132-a-tick-and-a-frame-that-dont-pay-for-what-stands-still.md)
- [x] **Combustion** (phase 132): `Combustion`, one gas solver for muzzle flashes, explosions and fires. Aimed and fired again into its own smoke, over a held gun, round walls and floors, asleep when it's out; guns and explosions by name. → [ADR-0130](docs/decisions/0130-combustion-one-gas-solver-for-every-fire.md)

### Combustion

The first phase is done (phase 132, above). Next:

- [ ] **Liquid fuel: a Molotov.** Petrol from the liquid solver (position-based MPM, [ADR-0117](docs/decisions/0117-liquids-in-three-dimensions-one-solver-for-any-fluid.md)) that splashes, runs and pools, and gives off the fuel a `Combustion` burns where it lies; the fire uses it up.

Later, each when a game asks for it:

- [ ] A budget shared by all the fires awake: fewer cells and steps for those far off or out of view.
- [ ] Smoke that goes round what moves: characters, doors, crates.
- [ ] Fire that does something: scorch marks, things that catch, harm to who stands in it.

### Fluids

Water, spray, blood and smoke, as layers that share a few pieces rather than one simulation. Four waves, in this order (agreed 2027-01-01), each useful without the next:

- [x] **Wave 1: see-through rendering** (phase 114): sorted blending after ambient occlusion, copies of the scene's depth and color, refraction, absorption, blended, soft and lit particles. Shown on the alley's windows and the campsite's smoke; to judge in play. → ADR [0107](docs/decisions/0107-see-through-surfaces-in-their-own-sorted-pass.md), [0108](docs/decisions/0108-blended-soft-and-lit-particles.md)
- [x] **Wave 2: spatter and wetness** (phase 115): lights and decals sorted into clusters by one compute pass, decals that wet a surface and dry, a fluid's look as a named profile, one-shot bursts whose drops are traced to where they land, and Lua calls for both. Shown on a fixture scene, `spatter.toml`: one burst on a wall and floor, as blood and as water; to judge in play. → ADR [0109](docs/decisions/0109-lights-and-decals-in-one-set-of-clusters.md), [0110](docs/decisions/0110-fluid-profiles-and-drops-traced-once.md)
- [x] **Wave 3: a lake** (phase 116): a water surface whose waves physics and rendering share, reflections of what's on screen, shore foam and a wet band, the view from under water, floating and sinking bodies, wading, ripples and splashes. Shown in a new slice, [`games/lake`](games/lake/ROADMAP.md); to judge in play. No swimming, by choice. → ADR [0111](docs/decisions/0111-a-lakes-surface-drawn-from-the-waves-bodies-float-on.md), [0112](docs/decisions/0112-floating-wading-and-ripples.md)
- [x] **Wave 4: a stream and a waterfall** (phase 117): water running down a path and falling off it, currents that carry what floats, foam and ripples carried in two phases, ribbons for wakes and trails, sounds of water, everything muffled under it. Shown in [`games/lake`](games/lake/ROADMAP.md), continued uphill; to judge in play. → ADR [0113](docs/decisions/0113-streams-run-down-a-path-and-patterns-are-carried-in-two-phases.md), [0114](docs/decisions/0114-ribbons-laid-by-the-tick-in-world-space.md), [0115](docs/decisions/0115-water-heard-and-everything-muffled-under-it.md)
- [x] **Live water and liquids** (phase 118, approved 2027-01-01): a stream and lake stepped by the shallow-water equations on four grids nested round the camera, a fall that leaves its lip as parcels, a plunge pool in three dimensions (position-based MPM) coupled both ways with the lake, all drawn as one surface, and the same solver for a box of water, blood or mud. Shown in [`games/lake`](games/lake/ROADMAP.md) (`lake.toml`, `liquids.toml`). **With it the first Water & Fluids milestone is complete.** → ADR [0116](docs/decisions/0116-live-water-shallow-water-round-the-camera-and-its-fall-in-three-dimensions.md), [0117](docs/decisions/0117-liquids-in-three-dimensions-one-solver-for-any-fluid.md)

Later, each when a game asks for it:

- [ ] Bodies and liquids that feel each other: logs, crates and waders that push live water and the plunge pool, float on the live surface rather than the `Stream`'s, and are hit by a `LiquidBox`.
- [ ] A plume of bubbles under the fall, seen from under water. Air shows only through the surface today.
- [ ] The settled water baked beside the scene's assets, so the first frame doesn't wait for it (about 1.5–1.8 s on an RTX 5000).
- [ ] Blood that holds together finer than a cell: surface tension or a finer grid where it's thin. 1 cm cells bead at the edges and leave small holes in thin sheets.
- [ ] Live tuning: `LiveWater`'s, `LiquidBox`'s and a fluid's numbers changed while it runs, without settling or pouring again.
- [ ] Ripples from what moves ([ADR-0112](docs/decisions/0112-floating-wading-and-ripples.md)) stepped by the live grids instead of a CPU square laid over them.
- [ ] Budget: 8.8–9.3 ms a frame with the fall in view on an RTX 5000 at 1280×720, about 4 of it the water's. The pool's box could step less often far from the camera.

### Not blocking a game milestone

- [x] **Game-registry-aware CLI/MCP** (phase 25). → [ADR-0029](docs/decisions/0029-game-registry-aware-cli-mcp.md)
- [x] **Clustered light culling** (phase 115). → [ADR-0109](docs/decisions/0109-lights-and-decals-in-one-set-of-clusters.md)

## Rendering backlog

→ [docs/design/rendering.md](docs/design/rendering.md)

- [ ] Sphere point lights: a source `radius` on point lights, so a light a few centimetres from a surface (a fire's light among its logs and stones) softens instead of hitting inverse-square's near-field spike. *campsite P34.* With it, shadows whose penumbra follows the source's size (PCSS), so a lantern's frame can cast again without throwing hard wedges across the street (*alley P28*; [ADR-0051](docs/decisions/0051-shadows-from-spot-and-point-lights.md)).
- [x] Sorted alpha blending (glass, smoke), with refraction and absorption (phase 114). → [ADR-0107](docs/decisions/0107-see-through-surfaces-in-their-own-sorted-pass.md)
- [ ] Frosted glass: roughness that blurs what's seen through a surface, from a mip chain of the scene's copy ([ADR-0107](docs/decisions/0107-see-through-surfaces-in-their-own-sorted-pass.md)). With it, `KHR_materials_transmission`, `_volume` and `_ior` on import.
- [ ] Light through thin cards (hair, leaves): a material option that lights a double-sided card's underside like its top, or lets some of the far side's light through, with ambient occlusion weakened on it. Today an underside is lit as a solid sheet's, which is right by glTF and too dark for hair, and occlusion takes it to black. Tried on the hiker in a scratch build: undersides at 8.5 of 255 went to 57 (the scalp beside them is 95), but the cards' edges still showed, so that hair is hidden instead. Worth doing with better cards, or for foliage. *hiker P8.*
- [ ] Hair shading: a highlight along the strands. The hiker's dark bands were the mesh's ([ADR-0104](docs/decisions/0104-one-side-of-a-card-modelled-twice.md)), not this. Cutouts already have alpha-to-coverage ([ADR-0048](docs/decisions/0048-alpha-modes-cutout-and-a-blend-stand-in.md)).
- [x] Screen-space ambient occlusion (GTAO), multiplied with material occlusion maps (phase 112). → [ADR-0105](docs/decisions/0105-screen-space-ambient-occlusion.md). Off unless a scene asks; *campsite P15* and *alley P1* can now have it.
- [ ] Bent normals from it, for reflections that know which way the sky is (GTSO).
- [ ] Color grading.
- [ ] Specular anti-aliasing: Toksvig-style roughness from normal-map variance, baked into the mip chain, so bumpy glossy surfaces don't crawl. *campsite P16.*
- [ ] Temporal anti-aliasing (TAA), later upscaling. Also addresses shading aliasing MSAA can't (*campsite P16*).
- [ ] Screen-space reflections for materials; water has them (phase 116, [ADR-0111](docs/decisions/0111-a-lakes-surface-drawn-from-the-waves-bodies-float-on.md)) (reflection probes done as local light probes, [ADR-0054](docs/decisions/0054-local-light-probes.md)).
- [ ] Light probes that keep up with moving lights: a sun moving every tick or a flickering lamp recaptures every probe each frame it changes (~0.2 s on the alley). Time-sliced recapture (a probe or a face a frame), GPU prefiltering, or a relit layer per directional light, like the sky's. *alley P32.* → [ADR-0054](docs/decisions/0054-local-light-probes.md)
- [ ] An option to draw `ground_albedo`'s ground below the horizon in the visible sky, not only in the lighting ([ADR-0045](docs/decisions/0045-ground-occluded-lower-hemisphere.md)), for pure skies seen past a scene's edge. *alley P9.*
- [x] Blended, soft and lit particles (phase 114). → [ADR-0108](docs/decisions/0108-blended-soft-and-lit-particles.md)
- [ ] Particles that interact with the world (collisions, wind), and evaluated on the GPU for large counts.
- [ ] Cables: a thin tube (or camera-facing ribbon) along a sagging curve between two points, for overhead wires, hanging cables and ropes, so they're round close up and follow their anchors when one moves. The alley's line is 70 stretched cubes written by a script today. *alley P44.*
- [x] Decals: projected boxes of a fluid, wet and drying (phase 115). → [ADR-0109](docs/decisions/0109-lights-and-decals-in-one-set-of-clusters.md)
- [ ] Decals with textures (posters, cracks, drawn stains), and marks on things that move: characters, doors.
- [ ] Volumetric fog / light shafts.
- [ ] Global illumination beyond IBL (baked lightmaps/probes, then possibly real-time).
- [ ] Built-in mesh UVs are vertically flipped: the built-in cube and plane put UV `(0, 0)` at a face's bottom-left while texture row 0 is the image's top, so textures appear upside down compared with glTF assets. Fixing it moves every built-in-mesh golden (noted in [history](docs/history/README.md), Phase 24).
- [ ] Exploit per-frame buffer pooling in the one-shot render paths (`render_scene`/`render_scene_with_context`).
- [ ] The asset caches: more than 256 distinct meshes or textures thrash the LRUs, and an eviction forces every drawable to be prepared again, every frame (plausible with `--lod` kits, five levels a part). Size them to the frame's live keys, or compare draw keys by asset. Also the draw buffers, copied from the tables and uploaded whole every frame (~0.2 ms on the trail): the model table is kept and uploaded only when it changes since phase 83 (0.18 → 0.06 ms standing); the rest are small, and a changed range could still be uploaded alone. [Review](docs/reviews/2026-12-05-engine-review.md#4-performance-on-the-per-frame-and-per-tick-paths) 4.1, 4.2.

## Large worlds backlog

→ [docs/design/large-worlds.md](docs/design/large-worlds.md)

- [ ] Occlusion culling.
- [ ] Camera-relative rendering / origin rebasing. `Transform.position` is `f32`, which jitters at kilometer scale.
- [ ] `Grounded` beyond terrain: grounding on meshes and colliders by ray-casting, and feet suggested at import ([ADR-0074](docs/decisions/0074-grounded-placements-settled-on-the-terrain-at-load.md)). *trail P8.*
- [ ] Terrain beyond a few hundred metres: triplanar layers for cliffs, virtual layer textures (the trail's terrain holds ~105 MB of GPU textures; importing its layers and masks with `compress_textures`, [ADR-0106](docs/decisions/0106-textures-compressed-to-bc7-at-import.md), would leave ~47), clipmaps or a quadtree once a world streams ([ADR-0070](docs/decisions/0070-heightmap-terrain-with-blended-ground-layers.md)'s revisit list). *trail P23.*
- [ ] Terrain chunk levels built when a view first needs them, and evicted: every chunk's every level is built and kept up front today (~270 MB of buffers at 2,049², gigabytes at 8,193²). [Review](docs/reviews/2026-12-05-engine-review.md#4-performance-on-the-per-frame-and-per-tick-paths) 4.3.
- [ ] Scatter follow-ups: colliders on placements, and a changed cell patched in place ([ADR-0078](docs/decisions/0078-instanced-scatter-placements-without-entities-culled-by-cell.md)). *trail P9, P19.*
- [ ] Ground cover's colour past its draw distance: the trail's grass and moss stop drawing at 30–45 m, and the floor beyond reads as bare brown texture where it should read green. The far field needs the cover's colour without its geometry: a coverage map from the scatter's placements tinting the terrain (blended in toward the draw distance), a terrain layer painted where the cover is, or cheap far cards. To decide by trying them on the trail. *trail P29.*
- [ ] World streaming (chunked load/unload of entities and assets).
- [ ] GPU-driven culling follow-ups, if measured: Hi-Z occlusion from the prepass's depth, a compact GPU vertex, light-probe captures culled on the GPU ([ADR-0085](docs/decisions/0085-gpu-driven-culling-indirect-draws-and-a-depth-prepass.md)). *trail P22.*

## Assets backlog

→ [docs/design/assets.md](docs/design/assets.md)

- [ ] A finest level for needle cards and leaves that simplifies each card instead of dropping cards, so a near fir needn't draw its 4M-triangle twig (an import ceiling that pruned to 1M drew the needles twice as long up close and was reverted, [ADR-0092](docs/decisions/0092-a-detail-setting-for-levels-of-detail-and-shadow-layers-kept-by-their-casters.md)). *hiker P16.*
- [x] GPU-compressed textures (BC7), opt-in at import (phase 113). → [ADR-0106](docs/decisions/0106-textures-compressed-to-bc7-at-import.md). Left for when something needs them: BC5 normals, BC6H for HDR, ASTC.
- [ ] Skin data (joints and weights) stored quantized and compressed like meshes ([ADR-0084](docs/decisions/0084-meshes-stored-quantized-and-compressed.md)). Skeletons and clips are ([ADR-0097](docs/decisions/0097-skeletons-and-clips-quantized-and-kept-across-reimports.md), *hiker P13*).
- [ ] FBX/OBJ → glTF conversion: `tools/asset-fetch/blender_convert.py` exists and converted the alley's rat from its .blend ([ADR-0061](docs/decisions/0061-an-animated-rat-rig-from-skin-weights-and-clip-crossfades.md)). Left: a real FBX rig and an OBJ through it, and a way to run it outside the Poly Haven fetch's manifest.
- [ ] glTF instancing: a mesh referenced by several nodes. This is a structured error today, even with `--kit`, where it's exactly the case of identical copies stored once ([review](docs/reviews/2026-12-05-engine-review.md#1-the-error-contract-panics-and-silent-no-ops) 1.11).
- [ ] glTF import coverage: flat normals for a primitive without `NORMAL` (rejected today), a guard against node cycles in a malformed file (unbounded recursion), keyframe times checked at import, and clip/skeleton validation moved from engine-anim into engine-assets so the renderer's skinning shares it. [Review](docs/reviews/2026-12-05-engine-review.md#1-the-error-contract-panics-and-silent-no-ops) 1.11, 1.12.
- [ ] Parent/child transform hierarchy. Multi-part assets import as flat siblings today, each node's placement baked into its mesh (or, with `--kit`, dropped: a prefab per node, [ADR-0057](docs/decisions/0057-import-names-parts-after-gltf-nodes.md)). No asset needs it yet.
- [x] Multi-part skinned characters: one animator per skeleton (*hiker P2*, phase 94), skinned levels of detail and textures resized at import (*hiker P7*, phases 109–110).
- [ ] Texture/mesh hot-reload under `--watch`. Scenes and Lua already hot-reload.
- [ ] Import `KHR_lights_punctual` spot and point lights as `Light` entities (a light's node gives its position, and its −Z its direction). Not done with spot lights ([ADR-0050](docs/decisions/0050-spot-lights.md)): no asset in either game has one, the engine's light units aren't physical (*alley P13*), and glTF's range is optional. Until then a file's lights are dropped without a word, which should at least be reported.
- [ ] CC0 fetch tooling, beyond what the slice needed: search from the CLI, ambientCG, and texture sets assembled into a `Material` fragment. `tools/asset-fetch/polyhaven.py` covers manifest-driven Poly Haven fetch + import, and `tools/asset-fetch/direct.py` URL-pinned files (the slices' CC0 Freesound audio) with an optional seamless-loop cut. → [sources](docs/design/assets.md#sources)

## Scene format backlog

- [ ] Runtime checks for what a component needs, beyond physics: the renderer, audio and controller skip a Rust-built entity missing part of its set (a `MeshRef` without a `Material`) without a word; scene files fail at load ([ADR-0064](docs/decisions/0064-components-declare-what-they-need.md)). The registry's `require` table, checked once per tick, would cover them all, once a game builds such entities at runtime.
- [ ] Removing a prefab's component from one instance ([ADR-0035](docs/decisions/0035-load-time-prefabs.md)), or a nested prefab's part from one placement.
- [ ] Overriding a component on every leaf of a multi-part prefab instance at once (an instance's `components` are rejected on a prefab with parts, so turning off `casts_shadow` for a whole building means one override per leaf). *alley P47.*
- [ ] A repeat/array construct for kits (a row of windows, a gutter run), so a wall isn't one part per module placement, if a converted kit shows it's needed ([ADR-0056](docs/decisions/0056-nested-prefabs-and-library-includes.md)). The alley's converted walls didn't: with bay prefabs they're one line per bay, 134 in all (phase 54).
- [ ] Prefab namespaces, or a name prefix on `engine import --kit`: prefab names are one namespace across every library, and two kits from one publisher share module names, so the alley's fetch prefixes each kit's prefabs itself. *alley P36.*

## Gameplay & engine backlog

- [ ] Animation beyond the hiker's needs: turning while walking (a two-axis blend of speed and turn rate, a procedural lean into the turn; *hiker P27*), shared transitions, machines in library files (state machines, blends and events done in phase 107, layers in phase 106; [ADR-0015](docs/decisions/0015-animation-data-pipeline.md); *hiker P4*; root motion and phase-matched switching done in phase 95, foot IK on terrain done in phase 102). A crossfade between two clips exists (`Animator.fade`, [ADR-0061](docs/decisions/0061-an-animated-rat-rig-from-skin-weights-and-clip-crossfades.md)). An opt-in way to step a scene without its animation assets (`animation` reads clips from the store every tick, so headless commands fail without it; the alley's CI tests carry a fixture store for the rat, *alley P53*).
- [ ] Physics: velocity-based kinematic bodies; a named collision-layer registry; convex-hull and compound colliders, plus a collider rotation offset (*campsite P18, alley P40, P41*: compound colliders are for a moving body of several shapes, convex hulls for rounded props); profile the step with many fixed bodies, which costs ~0.35 µs per static collider a tick (*alley P42, trail P7*); an opt-in collider that scales with `Transform.scale`, so one prefab's collider fits every placement size (*campsite P20, alley P11*; a mesh collider does); a step-up that climbs stairs with treads under 0.4 m ([ADR-0121](docs/decisions/0121-triangle-mesh-colliders-from-the-store-for-fixed-geometry.md)); an import option that writes a part's mesh collider; joints/constraints ([ADR-0018](docs/decisions/0018-physics-gameplay-substrate.md)).
- [ ] Per-tick costs: `physics_step` makes ~5 O(n) passes over every body a tick, sorting three times; animation sampling is O(joints × tracks) per entity, with a linear keyframe scan. [Review](docs/reviews/2026-12-05-engine-review.md#4-performance-on-the-per-frame-and-per-tick-paths) 4.7.
- [ ] A proper capsule render mesh. The sandbox player is a scaled sphere.
- [ ] Audio (spatial audio done, [ADR-0062](docs/decisions/0062-spatial-audio-one-placement-function-for-mix-and-play.md); next: occlusion and reverb if a slice asks, a listener other than the camera, placing a one-shot from Lua, a loop's start offset or a seeded random one so copies of a loop don't play in step (*alley P55*), a listener override for `mix` (and a camera for `render`) to audition a spot or a walk without a scratch scene (*alley P56*)): named mixer groups per source rather than loops→music and one-shots→sfx (*campsite P26*), pause/resume, real-time fades, music layering, streaming large files (*campsite P28*: a 135 s bed is ~52 MB decoded) ([ADR-0016](docs/decisions/0016-audio-playback-baseline.md)).
- [ ] Save-game system. Also finish or retire the placeholder `Recording` wiring for `engine play` ([ADR-0010](docs/decisions/0010-live-input-and-windowed-run-loop.md)).
- [ ] UI beyond anchored text and flat quads: images, rotated quads, see-through text, buttons, world-space text, and shaped text (right-to-left, joined accents) ([ADR-0014](docs/decisions/0014-text-rendering-and-minimal-ui.md), [ADR-0123](docs/decisions/0123-hud-anchors-flat-quads-and-the-viewports-size.md)).
- [ ] See-through view models (a scope's glass) ([ADR-0122](docs/decisions/0122-view-models-in-the-cameras-space-over-the-finished-world.md)).
- [ ] Gamepad input.

## Code health backlog

→ [the 2026-12-05 engine review](docs/reviews/2026-12-05-engine-review.md)

- [ ] The engine-cli test suite: one shared `tests/support` (`scratch_dir` is written 28 times, `render` ~30), a few test binaries instead of 44 that each link the whole engine, and renderer-feature tests calling `render_scene` in-process instead of a subprocess per frame, keeping a handful for the CLI contract. [Review §6.1](docs/reviews/2026-12-05-engine-review.md#6-tests).
- [ ] Test gaps by crate: the first-person controller is pinned only by a campsite test; animation loop wrap, negative speed and a switch mid-fade; audio resampling and the loop seam (a loop's last frame interpolates toward itself); terrain at the maximum size; kept drawables whose component set changes. [Review §6.2](docs/reviews/2026-12-05-engine-review.md#6-tests).
- [ ] Module splits beyond `gpu.rs`: `drawables.rs`, `terrain.rs` and `ibl.rs` in render; `gltf_import.rs`, plus one generic blob encode/decode for its five asset kinds; physics' `system.rs` and its hand-written test bodies; engine-scene's three copies of the environment settings; a component registered twice as an error. [Review §5.2, 5.4–5.6](docs/reviews/2026-12-05-engine-review.md#5-architecture-and-file-sizes).
- [ ] The crate graph: engine-types used directly or its decoupling claim dropped; engine-script's rapier dependency behind a query trait in engine-core; `KeyCode::from_name` beside the enum; one `asset_error_to_system_error`; `particles_step` out of the render crate and `winit` behind a feature; fewer duplicate dependency versions (glam ×4). [Review §5.2, 5.7](docs/reviews/2026-12-05-engine-review.md#5-architecture-and-file-sizes).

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

- [ ] **A fall's picture isn't the same every run on an NVIDIA GPU.** `engine-render`'s `a_fall_and_its_spray_are_the_same_every_run` fails on most runs on an RTX 5000 ("the picture differs", or its measured water does, in the last bit), since phase 118. It passes on lavapipe, so CI doesn't see it.
- [ ] **A walking character ignores collision groups.** `PhysicsState::move_character` stops at any solid collider but its own children's, so another entity's weak point with `{ membership = 8, filter = 0 }` stops a player, though AGENTS.md says nothing touches it ([ADR-0119](docs/decisions/0119-queries-that-choose-what-they-see-and-bodies-that-start-moving.md)).
