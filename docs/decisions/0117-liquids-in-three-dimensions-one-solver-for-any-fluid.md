# ADR-0117: Liquids in three dimensions: one solver for any fluid, its surface found on screen

- **Status**: accepted
- **Date**: 2027-01-01

## Context

Water that turns over, blood that ropes and pools, mud that piles: none is a height over a ground. The foot of live water's fall ([ADR-0116](0116-live-water-shallow-water-round-the-camera-and-its-fall-in-three-dimensions.md)) needs the first, and a game wants the others from the same [fluid profiles](0110-fluid-profiles-and-drops-traced-once.md) as its decals and bursts. It has to stay stable at 60 ticks a second with few substeps, on `wgpu`'s default limits (8 storage buffers a stage, no float atomics).

## Decision

**Position-based MPM** (Lewin 2024) on a dense grid (`gpu/liquid.rs`, `liquid_sim.wgsl`). Particles carry volume and motion, the grid solves for both, and a few iterations of projecting each particle's own change of shape stand in for stiff pressure.

- **One solver, and the fluid's numbers.** Viscosity takes shear away in every iteration. `stiff` is how far it's strained before it yields: 0 flows, 0.2 is mud that piles. Nothing else differs between water, blood and mud.
- **Scattering adds whole numbers** to atomic integers, so the order particles are in never shows in what they do. A counting sort every 4 ticks keeps neighbours together in memory.
- **What the grid smooths out of a particle's motion is mostly given back** (APIC with a FLIP residual), or thin water would move like syrup. Thick fluids keep less of it.
- **Volume is measured, not summed up** step by step, so a pool stays as deep as what was poured in.
- **Films run off.** A layer thinner than a cell has no slope on the grid, so it's pushed the way shallow water would go.

**`LiquidBox`** is a box of it by itself: a fluid, a size, a cell, where it's poured and what stands in the way. It's only drawn.

**The surface is found on screen** (`gpu/liquid_draw.rs`). Particles are drawn as ellipsoids drawn out along their way, into a depth and a thickness. A narrow-range filter (Truong and Yuksel 2018) makes one surface of them, and `liquid.wgsl` shades that in the see-through pass with the fluid's own absorption, color and gloss. No mesh is made, and the cost follows the pixels.

## Alternatives considered

- **PBF or SPH.** Neighbour lists on the GPU, and fluids that differ need models that differ.
- **Explicit MLS-MPM.** Simple, but stiff water wants ten times the substeps.
- **Marching cubes.** A good mesh at 1 cm is heavy, and a coarse one flickers as drops join.
- **Float atomics.** Not on every adapter, and the sum would depend on the order.

## Consequences

- Three boxes of 1 cm cells with up to 131,072 particles each, `liquids.toml`, take about 9.7 ms a tick on an RTX 5000. That scene is a demonstration of three fluids, not a budget.
- `render --ticks N` steps every tick before it: a box has no shortcut to a later one.
- What a box holds is the same every run. Its picture can differ by a few pixels' rounding, since particles at the same depth are drawn in the order the sort left them.
- Cells of 1 cm are coarse for a tray: thin sheets of blood bead, and show small holes.
- Liquids don't touch bodies, and bodies don't touch them. A box's walls and `blocks` are all it knows.
- At most 16 boxes a scene, 262,144 particles and 120 cells a side each.

## Revisit when

- A body should be hit, filled or wetted by it.
- Blood has to hold together in strands finer than a cell: surface tension, or a finer grid where it's thin.
- Two boxes should be one larger one: a sparse grid.
