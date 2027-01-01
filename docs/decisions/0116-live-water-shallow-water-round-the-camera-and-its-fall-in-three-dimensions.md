# ADR-0116: Live water: shallow water round the camera, and its fall in three dimensions

- **Status**: accepted
- **Date**: 2027-01-01

## Context

The lake's stream ([ADR-0113](0113-streams-run-down-a-path-and-patterns-are-carried-in-two-phases.md)) is a strip with a moving pattern on it: it doesn't part round a stone, surge, or answer what's in its way, and its fall is a flat sheet with spray in front. Nicholas asked for water that behaves like water, close up, and for an architecture that scales: a river costs what's near the camera, not what there is of it.

No one method does all of it. A river is wide and shallow; a fall leaves the ground; a plunge pool turns over. Each has a model that suits it, so the work is in joining them.

## Decision

**`LiveWater` beside a `FluidVolume` has its water, and what runs into it, move by themselves on the GPU.** It's only drawn. Bodies, waders, sounds and Lua still read the `FluidVolume` and the `Stream`s, which the CPU has every tick and every command. So no world dump changes, and nothing is read back.

**Four parts, each where it's good:**

1. **Shallow water on up to four grids nested round the camera** (`gpu/rivers.rs`, `river_sim.wgsl`). Each is 512² cells, twice as coarse and as wide as the one in it: 6.25 cm over 32 m out to 50 cm over 256 m. They step the coarsest first. Each takes its rim from the one round it and gives back what it found. Depths and speeds are staggered, momentum is kept as it's carried (Stelling and Duinmeijer 2003), and a cliff's face is a weir that water leaves the grid by. The bed is the scene's `Terrain` with the meshes named in `solids` laid on it.
2. **Parcels off the lip.** What crosses a lip leaves the grid as 24 ml parcels, at the speed and depth it had. They fall, take in air, tear, strike the rock and throw up spray. Drops also fly where the stream strikes a stone.
3. **A box of liquid at the foot** (64 × 24 × 56 cells of 12.5 cm), stepped by the solver of [ADR-0117](0117-liquids-in-three-dimensions-one-solver-for-any-fluid.md). It takes the parcels, trades water with the lake across its open sides so its level follows the lake's, and pushes back on the grids, where waves run out from it. Past 40 m from the camera it's dropped, and parcels land on the lake itself.
4. **One surface** (`river.wgsl`, and the splats of ADR-0117). The grids are drawn in tiles by the lake's own shader, so stream, lake and plunge pool reflect, refract and foam alike. The pool has no surface of its own: its particles raise the lake's, and only its drops are drawn. The falling water is splatted into the same see-through pass.

`falls` picks how much of that there is: `"sheet"` (the `Stream`'s own), `"parcels"`, or `"volume"`, the default.

**A frame is a function of the scene, the camera and the tick.** Headless, the water starts settled (2,400 ticks on a 25 cm grid, once per scene, about 1.5 s on an RTX 5000), then runs 240 ticks on the grids round this frame's camera. A window runs on from its last frame. Scattering adds whole numbers and every random choice hangs on a place and a tick, so the order the GPU works in doesn't show.

**A CPU adapter settles 40 ticks and runs 4**, or a test would take minutes. Its pictures are coarser in time, not in kind.

## Alternatives considered

- **Shallow water everywhere, at one resolution.** 6 cm cells over a 192 m square are 9.4 million; the four grids are 1 million.
- **Three dimensions everywhere.** At 12.5 cm the lake alone would be 1.5 million cells of water, most of it still.
- **A heightfield fall, or a better sheet.** Tried first. It can't tear, and nothing it does reaches the pool.
- **The pool's particles drawn as its surface.** Also tried. Up close it's a heap of white balls, and there's a seam where it meets the lake. The lake's shader over the pool's heights has neither.
- **One ring of parcels for the fall and the stones' drops.** Drops off stones overwrote water still in the air, and the fall stopped in the middle. They have a ring each, and an assertion keeps the fall's longer than any fall here takes.
- **Reading the grids back so bodies float on them.** A frame or two late, different in every command, and a GPU needed by `inspect`. Left for when a game needs logs to stop at a live eddy.

## Consequences

- On the lake at 1280×720 on an RTX 5000: 1.1 ms for the grids, 0.7–1.4 for their surface, 1.3 for the foot's box, 0.8–1 for finding the falling water's surface. Frames with the fall in view take 8.8–9.3 ms.
- The first frame waits for the water to settle.
- The stream's `Stream` stays, for what floats; its own surface isn't drawn where the water is live.
- Logs and waders don't push live water, and a log can ride some centimetres off it.
- It reaches 192 m square round the volume's middle. One `LiveWater` a scene.
- A scene without one runs none of it and draws the same bytes as before.

## Revisit when

- The first frame's wait is felt: bake the settled water beside the scene's assets.
- A game needs bodies to push the water, or to float on the live surface.
- A river is longer than 192 m: settle it in pieces, and let the bed follow the camera too.
- A fall is higher than parcels last (the ring is good for about 100 ticks, some 13 m).
