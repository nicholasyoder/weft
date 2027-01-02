# History

The build log for Weft: what was built, in what order, and what was learned along the way. It's a record, like `docs/decisions/`, not a place to plan work, so don't edit past entries to "fix" them in hindsight. The plan going forward is [`ROADMAP.md`](../../ROADMAP.md).

When a roadmap item is finished, record it as the next numbered phase at the end of the newest file below (start a new file when that one passes ~20 phases, and add it to this index), in the same shape as the entries below. Older entries refer to the "tiers" and `known-issues.md` of the previous roadmap structure (retired 2026-12-01). Those links point at the files' last versions in git history.

## Index

### [Phases 0–19: Foundations](phases-00-19.md)

The deterministic core, text scenes, headless rendering, assets, scripting, the agent tool surface, physics, the sandbox game, text/UI, animation, audio and PBR (2026-08-28 to 2026-09-10).

- [Phase 0 — Deterministic core loop (no rendering yet) — done (2026-08-28)](phases-00-19.md#phase-0--deterministic-core-loop-no-rendering-yet--done-2026-08-28)
- [Phase 1 — Text scene format — done (2026-08-28)](phases-00-19.md#phase-1--text-scene-format--done-2026-08-28)
- [Phase 2 — Headless-first 3D rendering — done (2026-08-28)](phases-00-19.md#phase-2--headless-first-3d-rendering--done-2026-08-28)
- [Phase 3 — Asset pipeline](phases-00-19.md#phase-3--asset-pipeline)
- [Phase 4 — Scripting & hot-reload](phases-00-19.md#phase-4--scripting--hot-reload)
- [Phase 5 — Agent tool interface (CLI polish + MCP) — done (2026-08-31)](phases-00-19.md#phase-5--agent-tool-interface-cli-polish--mcp--done-2026-08-31)
- [Phase 6 — Physics & fuller gameplay substrate — partially done (2026-08-31)](phases-00-19.md#phase-6--physics--fuller-gameplay-substrate--partially-done-2026-08-31)
- [Phase 7 — Generative content integrations — revised (2026-09-01)](phases-00-19.md#phase-7--generative-content-integrations--revised-2026-09-01)
- [Phase 8 — First test game (`games/sandbox`) — partially done (2026-09-01)](phases-00-19.md#phase-8--first-test-game-gamessandbox--partially-done-2026-09-01)
- [Phase 9 — Entity despawn — done (2026-09-01)](phases-00-19.md#phase-9--entity-despawn--done-2026-09-01)
- [Phase 10 — Expanded scripting API (RNG, despawn, entity queries) — partially done (2026-09-01)](phases-00-19.md#phase-10--expanded-scripting-api-rng-despawn-entity-queries--partially-done-2026-09-01)
- [Phase 11 — Live script input access, and a generalized `KeyCode` — done (2026-09-01)](phases-00-19.md#phase-11--live-script-input-access-and-a-generalized-keycode--done-2026-09-01)
- [Phase 12 — Text rendering and a minimal UI layer — done (2026-09-01)](phases-00-19.md#phase-12--text-rendering-and-a-minimal-ui-layer--done-2026-09-01)
- [Phase 13 — Animation data pipeline — done (2026-09-01)](phases-00-19.md#phase-13--animation-data-pipeline--done-2026-09-01)
- [Phase 14 — Audio playback baseline — done (2026-09-01)](phases-00-19.md#phase-14--audio-playback-baseline--done-2026-09-01)
- [Phase 15 — Physics gameplay substrate — done (2026-09-03)](phases-00-19.md#phase-15--physics-gameplay-substrate--done-2026-09-03)
- [Phase 16 — PBR materials, multi-light, shadow mapping, and per-frame pooling — done (2026-09-04)](phases-00-19.md#phase-16--pbr-materials-multi-light-shadow-mapping-and-per-frame-pooling--done-2026-09-04)
- [Phase 17 — `games/sandbox` expansion: bigger arena, multi-light, PBR variation, raycast-gated lever, normal-mapped obstacles — done (2026-09-04)](phases-00-19.md#phase-17--gamessandbox-expansion-bigger-arena-multi-light-pbr-variation-raycast-gated-lever-normal-mapped-obstacles--done-2026-09-04)
- [Phase 18 — Multi-mesh / multi-primitive glTF import — done (2026-09-04)](phases-00-19.md#phase-18--multi-mesh--multi-primitive-gltf-import--done-2026-09-04)
- [Phase 19 — Hemisphere ambient lighting — done, hemisphere-only (2026-09-10)](phases-00-19.md#phase-19--hemisphere-ambient-lighting--done-hemisphere-only-2026-09-10)

### [Phases 20–41: Realism and the campsite](phases-20-41.md)

HDR, IBL, mipmaps, MSAA, PCF, the campsite vertical slice and its M1-M4 blockers: prefabs, emissive, bloom, particles, packaging (2026-12-01 to 2026-12-02).

- [Phase 20 — HDR render target + tone mapping — done (2026-12-01)](phases-20-41.md#phase-20--hdr-render-target--tone-mapping--done-2026-12-01)
- [Phase 21 — HDR environment maps + skybox — done (2026-12-01)](phases-20-41.md#phase-21--hdr-environment-maps--skybox--done-2026-12-01)
- [Phase 22 — Mipmaps — done (2026-12-01)](phases-20-41.md#phase-22--mipmaps--done-2026-12-01)
- [Phase 23 — Vertical slice scaffold — done (2026-12-01)](phases-20-41.md#phase-23--vertical-slice-scaffold--done-2026-12-01)
- [Phase 24 — Material UV transform — done (2026-12-01)](phases-20-41.md#phase-24--material-uv-transform--done-2026-12-01)
- [Phase 25 — Game-registry-aware CLI/MCP — done (2026-12-01)](phases-20-41.md#phase-25--game-registry-aware-climcp--done-2026-12-01)
- [Phase 26 — Storage-buffer light list — done (2026-12-01)](phases-20-41.md#phase-26--storage-buffer-light-list--done-2026-12-01)
- [Phase 27 — Image-based lighting — done (2026-12-01)](phases-20-41.md#phase-27--image-based-lighting--done-2026-12-01)
- [Phase 28 — Anti-aliasing: MSAA — done (2026-12-01)](phases-20-41.md#phase-28--anti-aliasing-msaa--done-2026-12-01)
- [Phase 29 — Soft shadows (PCF) — done (2026-12-01)](phases-20-41.md#phase-29--soft-shadows-pcf--done-2026-12-01)
- [Phase 30 — Collider offsets and a cylinder shape — done (2026-12-01)](phases-20-41.md#phase-30--collider-offsets-and-a-cylinder-shape--done-2026-12-01)
- [Phase 31 — Prefabs — done (2026-12-01)](phases-20-41.md#phase-31--prefabs--done-2026-12-01)
- [Phase 32 — Campsite M2: walk tuning, a half-space ground, and ambience — done (2026-12-02)](phases-20-41.md#phase-32--campsite-m2-walk-tuning-a-half-space-ground-and-ambience--done-2026-12-02)
- [Phase 33 — Emissive materials — done (2026-12-02)](phases-20-41.md#phase-33--emissive-materials--done-2026-12-02)
- [Phase 34 — Bloom — done (2026-12-02)](phases-20-41.md#phase-34--bloom--done-2026-12-02)
- [Phase 35 — Additive particles — done (2026-12-02)](phases-20-41.md#phase-35--additive-particles--done-2026-12-02)
- [Phase 36 — Environment-map crossfade — done (2026-12-02)](phases-20-41.md#phase-36--environment-map-crossfade--done-2026-12-02)
- [Phase 37 — Scene settings in the world dump — done (2026-12-02)](phases-20-41.md#phase-37--scene-settings-in-the-world-dump--done-2026-12-02)
- [Phase 38 — Sun disc at the directional light — done (2026-12-02)](phases-20-41.md#phase-38--sun-disc-at-the-directional-light--done-2026-12-02)
- [Phase 39 — Occlusion maps + specular occlusion — done (2026-12-02)](phases-20-41.md#phase-39--occlusion-maps--specular-occlusion--done-2026-12-02)
- [Phase 40 — Packaging — done (2026-12-02)](phases-20-41.md#phase-40--packaging--done-2026-12-02)
- [Phase 41 — Ground-occluded lower hemisphere — done (2026-12-02)](phases-20-41.md#phase-41--ground-occluded-lower-hemisphere--done-2026-12-02)

### [Phases 42–58: The alley: looks and scale](phases-42-58.md)

The alley vertical slice, alpha cutout, spot/point shadows, cascades, light probes, culling and instancing, nested prefabs and kits (2026-12-02 to 2026-12-04).

- [Phase 42 — Second vertical slice scaffold: the alley — done (2026-12-02)](phases-42-58.md#phase-42--second-vertical-slice-scaffold-the-alley--done-2026-12-02)
- [Phase 43 — Alpha modes on import + alpha cutout — done (2026-12-03)](phases-42-58.md#phase-43--alpha-modes-on-import--alpha-cutout--done-2026-12-03)
- [Phase 44 — KHR_texture_transform on import, and double-sided materials — done (2026-12-03)](phases-42-58.md#phase-44--khr_texture_transform-on-import-and-double-sided-materials--done-2026-12-03)
- [Phase 45 — Spot lights — done (2026-12-03)](phases-42-58.md#phase-45--spot-lights--done-2026-12-03)
- [Phase 46 — Shadows from spot and point lights — done (2026-12-03)](phases-42-58.md#phase-46--shadows-from-spot-and-point-lights--done-2026-12-03)
- [Phase 47 — Cascaded shadow maps — done (2026-12-03)](phases-42-58.md#phase-47--cascaded-shadow-maps--done-2026-12-03)
- [Phase 48 — Two-sided shadows from one-sided meshes — done (2026-12-03)](phases-42-58.md#phase-48--two-sided-shadows-from-one-sided-meshes--done-2026-12-03)
- [Phase 49 — Local light probes — done (2026-12-03)](phases-42-58.md#phase-49--local-light-probes--done-2026-12-03)
- [Phase 50 — Alley night sky and the dusk-to-night fade — done (2026-12-03)](phases-42-58.md#phase-50--alley-night-sky-and-the-dusk-to-night-fade--done-2026-12-03)
- [Phase 51 — Frustum culling + instanced drawing — done (2026-12-04)](phases-42-58.md#phase-51--frustum-culling--instanced-drawing--done-2026-12-04)
- [Phase 52 — Nested prefabs (kits) and library includes — done (2026-12-04)](phases-42-58.md#phase-52--nested-prefabs-kits-and-library-includes--done-2026-12-04)
- [Phase 53 — Import names parts after their glTF nodes (kits as prefab libraries) — done (2026-12-04)](phases-42-58.md#phase-53--import-names-parts-after-their-gltf-nodes-kits-as-prefab-libraries--done-2026-12-04)
- [Phase 54 — Alley walls as a kit: module libraries, hand-written walls, gate piers and end caps — done (2026-12-04)](phases-42-58.md#phase-54--alley-walls-as-a-kit-module-libraries-hand-written-walls-gate-piers-and-end-caps--done-2026-12-04)
- [Phase 55 — Alley colliders that fit: per-module solids by composition — done (2026-12-04)](phases-42-58.md#phase-55--alley-colliders-that-fit-per-module-solids-by-composition--done-2026-12-04)
- [Phase 56 — Alley: the fire escape, gutters, downpipes and poles from their kits — done (2026-12-04)](phases-42-58.md#phase-56--alley-the-fire-escape-gutters-downpipes-and-poles-from-their-kits--done-2026-12-04)
- [Phase 57 — Alley: the mouth onto a cross street, solid corners and a yard past the gate — done (2026-12-04)](phases-42-58.md#phase-57--alley-the-mouth-onto-a-cross-street-solid-corners-and-a-yard-past-the-gate--done-2026-12-04)
- [Phase 58 — Cheaper static drawables: kept across frames — done (2026-12-04)](phases-42-58.md#phase-58--cheaper-static-drawables-kept-across-frames--done-2026-12-04)

### [Phases 59–76: The alley ships; the trail](phases-59-76.md)

Moving doors, skinned animation, spatial audio, required components, JPEG storage, the trail slice, LOD and impostors, terrain, haze (2026-12-04 to 2026-12-05).

- [Phase 59 — Moving doors: kinematic bodies follow their Transform — done (2026-12-04)](phases-59-76.md#phase-59--moving-doors-kinematic-bodies-follow-their-transform--done-2026-12-04)
- [Phase 60 — A visibility switch for drawables — done (2026-12-04)](phases-59-76.md#phase-60--a-visibility-switch-for-drawables--done-2026-12-04)
- [Phase 61 — An animated rat — done (2026-12-04)](phases-59-76.md#phase-61--an-animated-rat--done-2026-12-04)
- [Phase 62 — Spatial audio — done (2026-12-04)](phases-59-76.md#phase-62--spatial-audio--done-2026-12-04)
- [Phase 63 — Mouse buttons — done (2026-12-04)](phases-59-76.md#phase-63--mouse-buttons--done-2026-12-04)
- [Phase 64 — Alley: the errand, a key, the shutter and the gate — done (2026-12-04)](phases-59-76.md#phase-64--alley-the-errand-a-key-the-shutter-and-the-gate--done-2026-12-04)
- [Phase 65 — Alley: the rat along the west wall — done (2026-12-04)](phases-59-76.md#phase-65--alley-the-rat-along-the-west-wall--done-2026-12-04)
- [Phase 66 — Alley: the sounds placed in the space — done (2026-12-04)](phases-59-76.md#phase-66--alley-the-sounds-placed-in-the-space--done-2026-12-04)
- [Phase 67 — Components declare what they need — done (2026-12-05)](phases-59-76.md#phase-67--components-declare-what-they-need--done-2026-12-05)
- [Phase 68 — Skinned meshes that cull — done (2026-12-05)](phases-59-76.md#phase-68--skinned-meshes-that-cull--done-2026-12-05)
- [Phase 69 — Alley: the rat's shadow back on — done (2026-12-05)](phases-59-76.md#phase-69--alley-the-rats-shadow-back-on--done-2026-12-05)
- [Phase 70 — Alley: the package and its notes — done (2026-12-05)](phases-59-76.md#phase-70--alley-the-package-and-its-notes--done-2026-12-05)
- [Phase 71 — Store JPEG sources as JPEG — done (2026-12-05)](phases-59-76.md#phase-71--store-jpeg-sources-as-jpeg--done-2026-12-05)
- [Phase 72 — Third vertical slice scaffold: the trail — done (2026-12-05)](phases-59-76.md#phase-72--third-vertical-slice-scaffold-the-trail--done-2026-12-05)
- [Phase 73 — Mesh levels of detail — done (2026-12-05)](phases-59-76.md#phase-73--mesh-levels-of-detail--done-2026-12-05)
- [Phase 74 — Impostors, and the trail's full wood — done (2026-12-05)](phases-59-76.md#phase-74--impostors-and-the-trails-full-wood--done-2026-12-05)
- [Phase 75 — Heightmap terrain with blended ground layers — done (2026-12-05)](phases-59-76.md#phase-75--heightmap-terrain-with-blended-ground-layers--done-2026-12-05)
- [Phase 76 — Distance haze — done (2026-12-05)](phases-59-76.md#phase-76--distance-haze--done-2026-12-05)

### [Phases 77–96: Engine health and trail M2](phases-77-96.md)

Backstops for panics, GPU faults and runaway scripts, what byte for byte covers, and things grounded on the terrain (2026-12-07 on).

- [Phase 77 — The error contract, everywhere — done (2026-12-07)](phases-77-96.md#phase-77--the-error-contract-everywhere--done-2026-12-07)
- [Phase 78 — The determinism guarantee — done (2026-12-07)](phases-77-96.md#phase-78--the-determinism-guarantee--done-2026-12-07)
- [Phase 79 — Things that sit on the ground — done (2026-12-07)](phases-77-96.md#phase-79--things-that-sit-on-the-ground--done-2026-12-07)
- [Phase 80 — A frame-time readout — done (2026-12-07)](phases-77-96.md#phase-80--a-frame-time-readout--done-2026-12-07)
- [Phase 81 — Faster frames on the trail: the sun's cascades — done; 60 Hz not yet steady (2026-12-07)](phases-77-96.md#phase-81--faster-frames-on-the-trail-the-suns-cascades--done-60-hz-not-yet-steady-2026-12-07)
- [Phase 82 — Only sync what changed — done (2026-12-07)](phases-77-96.md#phase-82--only-sync-what-changed--done-2026-12-07)
- [Phase 83 — Instanced scatter — done (2026-12-07)](phases-77-96.md#phase-83--instanced-scatter--done-2026-12-07)
- [Phase 84 — Trail: ground cover between the ferns — done; to judge in play (2026-12-07)](phases-77-96.md#phase-84--trail-ground-cover-between-the-ferns--done-to-judge-in-play-2026-12-07)
- [Phase 85 — Uploads in bounded submissions — done (2026-12-08)](phases-77-96.md#phase-85--uploads-in-bounded-submissions--done-2026-12-08)
- [Phase 86 — Live component edits — done (2026-12-08)](phases-77-96.md#phase-86--live-component-edits--done-2026-12-08)
- [Phase 87 — One operations layer for CLI and MCP — done (2026-12-08)](phases-77-96.md#phase-87--one-operations-layer-for-cli-and-mcp--done-2026-12-08)
- [Phase 88 — Wind sway for foliage — done; to judge in play (2026-12-08)](phases-77-96.md#phase-88--wind-sway-for-foliage--done-to-judge-in-play-2026-12-08)
- [Phase 89 — Wind sway reworked: a placement's bend and its pieces' own motion — done; to judge in play (2026-12-08)](phases-77-96.md#phase-89--wind-sway-reworked-a-placements-bend-and-its-pieces-own-motion--done-to-judge-in-play-2026-12-08)
- [Phase 90 — Meshes stored quantized and compressed — done (2026-12-09)](phases-77-96.md#phase-90--meshes-stored-quantized-and-compressed--done-2026-12-09)
- [Phase 91 — GPU-driven culling and a depth prepass — done (2026-12-09)](phases-77-96.md#phase-91--gpu-driven-culling-and-a-depth-prepass--done-2026-12-09)
- [Phase 92 — Engine health, before the fourth slice: the known issues — done (2026-12-09)](phases-77-96.md#phase-92--engine-health-before-the-fourth-slice-the-known-issues--done-2026-12-09)
- [Phase 93 — Fourth vertical slice scaffold: the hiker — done (2026-12-09)](phases-77-96.md#phase-93--fourth-vertical-slice-scaffold-the-hiker--done-2026-12-09)
- [Phase 94 — One animator per skeleton, and clips by name — done (2026-12-10)](phases-77-96.md#phase-94--one-animator-per-skeleton-and-clips-by-name--done-2026-12-10)
- [Phase 95 — Root motion — done (2026-12-10)](phases-77-96.md#phase-95--root-motion--done-2026-12-10)
- [Phase 96 — Mouse scroll, and the mouse in Lua — done (2026-12-10)](phases-77-96.md#phase-96--mouse-scroll-and-the-mouse-in-lua--done-2026-12-10)

### [Phases 97–117: Hiker M1 to M4](phases-97-117.md)

The engine's third-person controller and camera, and the rest of the hiker's M1 and M2 blockers, then M3's (2026-12-30 on).

- [Phase 97 — A third-person controller and camera, with shape-casts — done (2026-12-30)](phases-97-117.md#phase-97--a-third-person-controller-and-camera-with-shape-casts--done-2026-12-30)
- [Phase 98 — Input in recordings — done (2026-12-30)](phases-97-117.md#phase-98--input-in-recordings--done-2026-12-30)
- [Phase 99 — The raised view's frame: shadow layers kept by their casters, and a detail setting — done (2026-12-30)](phases-97-117.md#phase-99--the-raised-views-frame-shadow-layers-kept-by-their-casters-and-a-detail-setting--done-2026-12-30)
- [Phase 100 — Render from another viewpoint (`--camera`) — done (2026-12-30)](phases-97-117.md#phase-100--render-from-another-viewpoint---camera--done-2026-12-30)
- [Phase 101 — Corner-safe step-up and `CharacterSettings` on the body — done (2026-12-30)](phases-97-117.md#phase-101--corner-safe-step-up-and-charactersettings-on-the-body--done-2026-12-30)
- [Phase 102 — Analytical 2-bone foot IK on terrain — done (2026-12-31)](phases-97-117.md#phase-102--analytical-2-bone-foot-ik-on-terrain--done-2026-12-31)
- [Phase 103 — Turning on the spot by clips, and about the planted foot — done (2026-12-31)](phases-97-117.md#phase-103--turning-on-the-spot-by-clips-and-about-the-planted-foot--done-2026-12-31)
- [Phase 104 — Skeletons and clips quantized, and Hiker M2 signed off — done (2026-12-31)](phases-97-117.md#phase-104--skeletons-and-clips-quantized-and-hiker-m2-signed-off--done-2026-12-31)
- [Phase 105 — Joint names, and attachment to a joint — done (2026-12-31)](phases-97-117.md#phase-105--joint-names-and-attachment-to-a-joint--done-2026-12-31)
- [Phase 106 — Animation layers, and additive clips — done (2026-12-31)](phases-97-117.md#phase-106--animation-layers-and-additive-clips--done-2026-12-31)
- [Phase 107 — A state machine, speed blends and clip events — done (2026-12-31)](phases-97-117.md#phase-107--a-state-machine-speed-blends-and-clip-events--done-2026-12-31)
- [Phase 108 — The ground underfoot, and footsteps — done (2026-12-31)](phases-97-117.md#phase-108--the-ground-underfoot-and-footsteps--done-2026-12-31)
- [Phase 109 — Skinned levels of detail — done (2026-12-31)](phases-97-117.md#phase-109--skinned-levels-of-detail--done-2026-12-31)
- [Phase 110 — A texture size cap at import — done (2026-12-31)](phases-97-117.md#phase-110--a-texture-size-cap-at-import--done-2026-12-31)
- [Phase 111 — Hair cards modelled twice — done (2026-12-31)](phases-97-117.md#phase-111--hair-cards-modelled-twice--done-2026-12-31)
- [Phase 112 — Ambient occlusion — done (2026-12-31)](phases-97-117.md#phase-112--ambient-occlusion--done-2026-12-31)
- [Phase 113 — Textures compressed to BC7 — done (2026-12-31)](phases-97-117.md#phase-113--textures-compressed-to-bc7--done-2026-12-31)
- [Phase 114 — See-through rendering (Fluids Wave 1) — done; to judge in play (2027-01-01)](phases-97-117.md#phase-114--see-through-rendering-fluids-wave-1--done-to-judge-in-play-2027-01-01)
- [Phase 115 — Spatter and wetness (Fluids Wave 2) — done; to judge in play (2027-01-01)](phases-97-117.md#phase-115--spatter-and-wetness-fluids-wave-2--done-to-judge-in-play-2027-01-01)
- [Phase 116 — A lake (Fluids Wave 3) — done; to judge in play (2027-01-01)](phases-97-117.md#phase-116--a-lake-fluids-wave-3--done-to-judge-in-play-2027-01-01)
- [Phase 117 — A stream and a waterfall (Fluids Wave 4) — done; to judge in play (2027-01-01)](phases-97-117.md#phase-117--a-stream-and-a-waterfall-fluids-wave-4--done-to-judge-in-play-2027-01-01)

### [Phases 118–132: Live water, and a game in its own repository](phases-118-132.md)

Water and other fluids simulated on the GPU, and the first Water & Fluids milestone complete; weft usable from another repository, what a first-person game of fighting robots needs of it, and what playing its first slice asked for (2027-01-01), then a town it can be played in, and gas that burns (2027-01-02).

- [Phase 118 — Live water and liquids — done (2027-01-01)](phases-118-132.md#phase-118--live-water-and-liquids--done-2027-01-01)
- [Phase 119 — A game in its own repository — done (2027-01-01)](phases-118-132.md#phase-119--a-game-in-its-own-repository--done-2027-01-01)
- [Phase 120 — Queries and pushes for combat — done (2027-01-01)](phases-118-132.md#phase-120--queries-and-pushes-for-combat--done-2027-01-01)
- [Phase 121 — Prefabs spawned at runtime — done (2027-01-01)](phases-118-132.md#phase-121--prefabs-spawned-at-runtime--done-2027-01-01)
- [Phase 122 — Triangle-mesh colliders — done (2027-01-01)](phases-118-132.md#phase-122--triangle-mesh-colliders--done-2027-01-01)
- [Phase 123 — View models — done (2027-01-01)](phases-118-132.md#phase-123--view-models--done-2027-01-01)
- [Phase 124 — A HUD for any window — done (2027-01-01)](phases-118-132.md#phase-124--a-hud-for-any-window--done-2027-01-01)
- [Phase 125 — Leaving physics and coming back — done (2027-01-01)](phases-118-132.md#phase-125--leaving-physics-and-coming-back--done-2027-01-01)
- [Phase 126 — Children on their parents — done (2027-01-01)](phases-118-132.md#phase-126--children-on-their-parents--done-2027-01-01)
- [Phase 127 — Particles that stay, and bursts — done (2027-01-01)](phases-118-132.md#phase-127--particles-that-stay-and-bursts--done-2027-01-01)
- [Phase 128 — Beams — done (2027-01-01)](phases-118-132.md#phase-128--beams--done-2027-01-01)
- [Phase 129 — A respawn in one tick — done (2027-01-01)](phases-118-132.md#phase-129--a-respawn-in-one-tick--done-2027-01-01)
- [Phase 130 — A run's frames, and text beyond ASCII — done (2027-01-01)](phases-118-132.md#phase-130--a-runs-frames-and-text-beyond-ascii--done-2027-01-01)
- [Phase 131 — A town — done (2027-01-02)](phases-118-132.md#phase-131--a-town--done-2027-01-02)
- [Phase 132 — Combustion — done (2027-01-02)](phases-118-132.md#phase-132--combustion--done-2027-01-02)
