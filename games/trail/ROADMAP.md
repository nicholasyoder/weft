# Trail — vertical slice roadmap

A footpath up a wooded hillside on a bright, partly cloudy day, walked in first person: about 550 m long, climbing about 50 m through a fir wood, in four switchbacks across the steep middle of the hill, between ferns, fir saplings, mossy rocks and fallen trunks. Built from Poly Haven's CC0 "pine_forest" collection on a generated hill. The third vertical slice ([ADR-0067](../../docs/decisions/0067-the-trail-as-the-third-vertical-slice.md)): where the [campsite](../campsite/ROADMAP.md) was one clearing and the [alley](../alley/ROADMAP.md) an enclosed street, both ~40 m across, the trail is open terrain, foliage by the thousand and long views, which is the engine work it exists to drive: terrain, level of detail, many static bodies, distance.

```
cargo build --release -p engine-cli --bin engine
python3 tools/asset-fetch/polyhaven.py games/trail/assets-src/polyhaven.toml --assets-dir games/trail/assets --engine target/release/engine   # needs Pillow (the firs' twig alpha); also writes the kit libraries scenes/kit/*.toml
python3 games/trail/assets-src/hillside.py             # needs numpy: the terrain and tread meshes into the store, scenes/hillside.toml, assets-src/trail.json
cargo run --release -p trail                           # play: mouse or arrows look, WASD walks, Shift jogs, Space jumps, Esc quits (slow: P5)
cargo run --release -p trail -- render --to shot.png   # one headless frame, 1280x720
cargo run -p trail -- inspect --format json            # any `engine` subcommand, over the game's registry (32 MB of JSON: P9)
cargo run -p trail -- mcp                              # the MCP tools over stdio, same registry
cargo nextest run --release -p trail --run-ignored only --test walk   # the whole trail, bottom to top
```

## How this roadmap relates to the engine's

The same loop as the other slices' ([`games/README.md`](../README.md), [ADR-0027](../../docs/decisions/0027-vertical-slice-and-pain-point-loop.md)): this file holds the game's milestones and a pain-point log; [`/ROADMAP.md`](../../ROADMAP.md) is the only plan for engine work. A pain point that needs engine work becomes an item there tagged *trail P\<n\>*, and the milestone it blocks lists it under "Unblocked when". A milestone is done when its screenshot or behavior is reviewed, not when its code compiles.

## Milestones

**Now:** M0 is done (2026-12-05). M1's engine blockers are in [`/ROADMAP.md`](../../ROADMAP.md)'s Now section, under "Trail M1 blockers", in the order below.

### M0 — Scaffold ✅

The crate (`trail`, the shared CLI and MCP server over its registry, the engine's first-person controller), manifest-driven CC0 assets, a generated hill with its trail, colliders and woodland, a baseline screenshot set, and the first pain-point pass.

- **The hill** (`assets-src/hillside.py`, P1, P2): 320 m (x) by 400 m (z), rising ~50 m toward −Z: 6% at both ends and ~28% in the middle, plus a spur and a gully across the slope and four octaves of value noise (4 m down to 0.12 m). The trail is a Catmull-Rom curve through 22 points, ~555 m from (0, 0.6, 187) at the bottom to (6, 51.1, −185) at the top, straight-ish where the hill is gentle and in four switchbacks across the steep middle, at most 27% (the hairpin at 345–370 m). Its height is the natural ground's smoothed along it (σ 6 m), and the ground is cut flat across it out to 1.4 m (a bench), blending back to the slope by 5 m.
- **Meshes**: the terrain is one 1 m-grid mesh (128,721 vertices, 256,000 triangles), forest_leaves_04 repeating every 1.5 m; the tread is a 1.6 m ribbon 3 cm over the bench, forest_ground_04 every 3.15 m, casting no shadow. The generator writes both as glTFs with the fetched textures as their materials and imports them, so the store holds them like any asset (tangents included).
- **Collision** (P2, P4): 10,497 fixed boxes, each tilted so its top is the plane that best fits the ground over a 4 m cell, split to 2 m and 1 m where that plane misses by more than 8 cm (6,345, 2,776 and 1,376 of them), to 9.5 cm at worst; invisible walls 10 m inside the terrain's edges. The player has `step_height = 0.25`, which the seams need on the steep slopes (P4).
- **The wood** (P5): 732 firs (`fir_tree_01`'s three, 12–19 m, scaled 0.85–1.15), one every 6.5 m or more within 20 m of the trail and a tenth of that density beyond, each with a 3 m cylinder at its trunk; 1,095 fir saplings (1–2.5 m); 3,309 ferns in clumps and along the trail; 489 mossy rocks with box colliders, 148 fallen trunks lying along the contour and 137 stumps, each with a collider. All scattered by `random.Random(72).random()` and placed by their origins, sunk by a slope-dependent amount (P8). 21,213 entities.
- **Lighting**: `kloofendal_48d_partly_cloudy_puresky` (a partly cloudy midday) as the sky and IBL, with `ground_albedo` the forest floor's mean albedo; one shadow-casting sun at the map's sun (47.9° up, azimuth 34.2°, measured from its brightest texels, P15), behind and to the right walking up; exposure −0.5.
- **Assets**: 10 Poly Haven assets (7 models, 2 textures, the 2K sky), ~537 MB downloaded, almost all of it `fir_tree_01` (488 MB); the store is 792 MB (P14), gitignored like the other games'. The generator's two meshes add 7 MB. Credits in [`NOTES.md`](NOTES.md).
- **Tests** (no GPU or store needed): `tests/cli.rs` (inspect, the sun, the generated prefabs over the kits and their colliders, `run`/`test` determinism, errors, `trail mcp`, every fetched asset credited) and `tests/walk.rs` (the start on the tread; the steepest hairpin at a jog; jogging up and down the open slope over the boxes' seams without sinking or falling; a fir's trunk and the edge's wall stop the player). The whole trail at a jog is `#[ignore]`d: ~25 s in release, minutes in debug (P7).
- **Screenshots** (1280×720, at tick 60): [`baseline`](screenshots/2026-12-05-baseline.jpg) (`trail render`, the start, looking up the trail), [`baseline-switchback`](screenshots/2026-12-05-baseline-switchback.jpg) (along the second switchback, 215 m in, the slope rising on the left), [`baseline-down`](screenshots/2026-12-05-baseline-down.jpg) (300 m in, back down the hill across the switchbacks), [`baseline-top`](screenshots/2026-12-05-baseline-top.jpg) (near the top, looking back along the trail), [`baseline-tread`](screenshots/2026-12-05-baseline-tread.jpg) (down at the tread's edge, 120 m in).

They read as a daylight fir wood on a hill with a path up it, but an open, recently thinned one: the trees were cut to what a frame can afford (P5), so the canopy is sparse and the floor sunlit everywhere. What's wrong in them, logged below: every fir costs ~0.45 ms of GPU a frame wherever it is, so a frame takes ~0.35–0.4 s (P5) and a denser wood once hung the GPU (P6); the path is a paved-looking strip laid on the ground, with hard edges (P3); the far slopes are as crisp and saturated as the near ones, with no haze (P10), and the floor's 1.5 m tile shows as bands on them (P11); a fir variant's trunk is a flat dark grey (P12).

### M1 — Looks right in daylight

A woodland, not a plantation: a canopy dense enough to dapple the light and shade the floor, the path worn into the forest floor rather than laid on it, the far hill fading into the haze, no tile repeating across a slope. And it has to be judged live, walking, which at ~3 frames a second it can't be. Judge a new screenshot set side by side with M0's, then play-test it.

Unblocked when (engine, in `/ROADMAP.md` Now order, under "Trail M1 blockers"):
- [ ] **Mesh LOD and impostors** (P5): distant firs drawn with a fraction of their triangles, the furthest as impostors, so the wood can be dense and still draw in a few milliseconds
- [ ] **Heightmap terrain with blended ground materials** (P1, P3, P11; campsite P11): the hill as terrain, painted with several ground materials blended by weight, the path among them
- [ ] **Distance haze** (P10): aerial perspective, so the far slopes recede

Game-side for M1: move the hill and the path onto the terrain (the generator writes a heightmap and a weight map instead of meshes), thicken the wood back to its full density (1,370 firs at 6.5 m, or more), retune the sun and exposure under a denser canopy, look at fir c's trunk (P12), and find ground cover between the ferns (P19).

### M2 — Walkable and scaled

Walking the trail in a window at a steady 60 Hz (the frame, the physics tick and the controller), collision from the terrain itself instead of ten thousand boxes, things sitting on the slope rather than floating or buried on their downhill side, and the whole hill wooded.

Unblocked when (engine, provisional; to be pulled into Now when M1 is done):
- [ ] **A heightfield collider** for the terrain (P2, P4, P7): one collider for the ground; the tick stops paying for 10,000 boxes
- [ ] Physics with many fixed bodies (P7, alley P42): the step's per-collider cost profiled before the wood's trunks and rocks reach the thousands
- [ ] A height-and-normal query on the terrain for placement (P8)
- [ ] A frame-time readout (P16), to judge "steady" with something better than a temporary bench

### M3 — A bit of life

Wind in the firs and the ferns, birdsong and a breeze placed in the wood (the campsite's birdsong, and spatial audio, [ADR-0062](../../docs/decisions/0062-spatial-audio-one-placement-function-for-mix-and-play.md)), and something at the top worth the climb: a view out over the hill, a bench, a marker to reach.

Unblocked when (engine, provisional):
- [ ] Wind sway for foliage (P17)

### M4 — Ship it

A standalone build someone else can run, at a size someone would download (P14: 800 MB today, nearly all of it one fir file's meshes). The list is decided when M3 is done.

## Pain-point log

Severity: **high** blocks a milestone or badly hurts the look; **med** is real friction with a workaround; **low** is a papercut.

| ID | Found | Pain point | Sev | Triage |
|---|---|---|---|---|
| P1 | M0 | There's no terrain. The hill is a generated mesh: a Python script (`assets-src/hillside.py`) evaluates a height function on a 1 m grid, writes a glTF with the ground textures as its material, and imports it as an ordinary 128,721-vertex, 256,000-triangle mesh (7 MB in the store). One material for the whole hill, one draw for it however little is in view, no LOD, and changing the ground means re-running the script. | high | engine → "Heightmap terrain with blended ground materials" (Now, trail M1), from the large-worlds backlog (campsite P11). Game: the generator |
| P2 | M0 | There's no heightfield or mesh collider. The ground's collision is 10,497 fixed boxes, each tilted to the plane that best fits the ground over a 4 m cell, split to 2 m and 1 m where it misses by more than 8 cm (6,345 / 2,776 / 1,376), fitting the mesh to 9.5 cm at worst. They're a third of the scene's lines (`scenes/hillside.toml`, 4.7 MB) and nearly all its physics cost (P7). A finer fit is more boxes: 5 cm needs 19,116. | high | engine → a heightfield collider with the terrain (trail M2). Game: the generator's box fit |
| P3 | M0 | No blended ground materials. The path is a separate ribbon mesh 3 cm above the cut ground, so it reads as a paved strip laid on the forest floor, with hard straight edges, and nothing can be worn into the floor or vary across it (moss under the trees, needles, bare earth on the steep bits). | high | engine → "Heightmap terrain with blended ground materials" (Now, trail M1) |
| P4 | M0 | The boxes' seams stop the capsule on a steep slope: where two tilted boxes meet a few centimetres apart in height, a 30° slope turns the step into a wall, and the player stalls at the seam (found walking up the open slope 10 m off the trail, at a 4 m cell boundary). Fixed with `FirstPerson.step_height = 0.25`, accepting campsite P24's lift at box corners. | med | game (fixed: `step_height`); goes away with P2 |
| P5 | M0 | The firs are film assets and there's no LOD. `fir_tree_01`'s three trees are 4.2, 2.3 and 0.5 million triangles (every needle cluster is geometry), 478 MB of glTF buffers, ~500 MB in the store, and every copy draws all of them however far away it is. Measured on radv (RX 9060 XT), 1280×720, medians on a reused context: firs on a flat plane cost 64 ms a frame for 100, 148 ms for 300, 459 ms for 1,000. In the trail, the start view is 353 ms (402 ms walking, when the shadow cascades redraw, up to 627 ms), 31.6 ms without the firs, 11.8 ms without them and the understorey (1,095 saplings at ~145,000 triangles each, ~20 ms). It's the main pass's vertex work: 351 ms at 320×180, 361 ms without MSAA, 352 ms walking without the sun's shadows. The wood was thinned to 732 firs (from 1,370 at a uniform 6.5 m, 654 ms) to keep frames under half a second (P6), so it reads as a thinned plantation with a sunlit floor. Culling and batching aren't the problem: 7,385 instances in 38 main draws, 1,818 culled. | high | engine → "Mesh LOD and impostors" (Now, trail M1), from the large-worlds backlog |
| P6 | M0 | A frame of the 1,370-fir wood hung the GPU once: the kernel logged `ring gfx_0.0.0 timeout` and reset the ring ("device wedged"), and wgpu's default error handler panicked in `Device::poll` with "Parent device is lost". The same scene had rendered at 654 ms a frame a minute earlier. A lost device panics the process instead of failing with a structured error. | high | engine → Known issues (a lost device is a structured error, not a panic). The hang itself is P5's cost: the scene now stays under ~0.65 s a frame |
| P7 | M0 | Many fixed bodies cost every tick. The scene's 12,007 fixed colliders (10,497 ground boxes, 732 trunks, 489 rocks, 148 logs, 137 stumps, 4 walls) make a tick 2.3–2.8 ms in release, ~0.2 µs a collider (alley P42 measured 0.35), ~15% of a 60 Hz frame for geometry that never moves. In a debug build a tick is 13–27 ms, so each of the CI walk tests takes ~45 s, and the whole-trail walk (~9,000 ticks) is release-only. | med | engine → physics backlog's "profile the step with many fixed bodies" (alley P42), trail M2; P2's heightfield removes most of them |
| P8 | M0 | Placing things on a slope is guesswork. Each tree, rock and log is placed by its origin at the ground's height under it, sunk by `0.5 · tan(slope)` so its downhill side doesn't float; the firs' root flares are flat discs that hang over the downhill side or bury the uphill one, and nothing can ask the ground its height or normal at a point (the generator knows, the scene doesn't). | med | engine → a height-and-normal query with the terrain (trail M2). Game: the generator's sink |
| P9 | M0 | Foliage as entities. The wood is 21,213 entities in a 17,982-line generated library; a fir is five (four meshes and a collider) named like `firs/fir0123/twig`. Loading is 0.38 s in release; `inspect` dumps 32 MB of JSON (1.6 s in debug). | low | accepted for M0: it works, and an instanced scatter (placements without an entity each) waits until a milestone needs more than this |
| P10 | M0 | No distance haze. The far slopes and trees 200 m away are as crisp and saturated as the ones at 20 m, so the hill has no depth and the wood ends against the sky like a cardboard cut-out. | high | engine → "Distance haze" (Now, trail M1), new in the rendering backlog |
| P11 | M0 | The forest floor's 1.5 m tile repeats across 320 × 400 m, and on the far slopes it shows as regular bands (the `down` view). Nothing breaks the repetition at a larger scale. | med | engine → with "Heightmap terrain with blended ground materials" (Now, trail M1): blending several materials and a macro variation |
| P12 | M0 | Fir c's trunk renders as a flat, dark grey: it uses the bark texture through a texture transform (scale 1.4, offset −0.4), and the result shows none of the bark. Not investigated. | low | to check at M1 (the asset's UVs or the transform's handling) |
| P13 | M0 | The kit libraries' generated header says "a wall module's origin is its bottom-right corner seen from the front" for every kit, firs and ferns included: the fetch tool's comment is the alley's. | low | tooling: fix the comment in `tools/asset-fetch/polyhaven.py` when it's next touched |
| P14 | M0 | The store is 792 MB from 537 MB of downloads, and a package would be about the same: meshes are stored as plain `f32` positions, normals and UVs plus separate tangents (48 bytes a vertex), and the firs are 8.3 million vertices. Textures are a few MB here (1K, kept as JPEG, ADR-0066); GPU-compressed textures wouldn't help. | med | engine → assets backlog (mesh quantization and compression), trail M4; LOD (P5) makes it worse unless the levels are generated at load |
| P15 | M0 | The sun is measured by hand from the HDRI's brightest texels again (47.9° up, azimuth 34.2°), as for the campsite (campsite P12). | low | accepted (campsite P12's reasons: the stored sun is clipped) |
| P16 | M0 | Nothing in the engine reports frame time. `render --format json` gives draws and culls but not milliseconds, and `play` has no readout; every number in this log came from a temporary bench rendering on a reused context, as the alley's did. | med | engine → a frame-time readout (trail M2) |
| P17 | M0 | Everything is still: no wind in the needles or the ferns. | low | engine → wind sway for foliage (trail M3) |
| P18 | M0 | `fir_tree_01`'s twigs are `BLEND` in its glTF, which the engine draws as an opaque stand-in (ADR-0048), so the manifest makes them cutouts at 0.5. They read well in stills; how the needles alias in motion isn't judged yet. | low | game (the manifest); judge in motion at M1 |
| P19 | M0 | Between the ferns the floor is bare texture. Poly Haven's grass (`grass_medium_01`) is 1.6 million triangles a clump. | low | game, at M1, once P5 makes dense small plants affordable |
