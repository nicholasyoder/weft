# ADR-0112: Floating, wading and ripples

- **Status**: accepted
- **Date**: 2027-01-01

## Context

Things in a lake should float, tilt and sink by what they're made of, someone should be able to walk in, and the water should show both. All of it is part of the sim, so it has to be the same every run and show in a dump.

## Decision

**`water_height_at(world, time, x, z)` is where the surface is**, from the same waves as are drawn ([ADR-0111](0111-a-lakes-surface-drawn-from-the-waves-bodies-float-on.md)). A system on tick `T` asks at `(T + 1) · dt`, the time of the frame drawn after it. It has the waves only, not the ripples. Lua has it as `engine.water_at` and `engine.water_height`.

**A `Buoyancy` body is lifted in parts.** Its collider's box is cut in two along each axis, and finer along a long one (or the component names the points). Each part is lifted by how much of it is under and dragged by how fast it moves through the water there. That's all it takes to bob, tilt on a wave, right itself and turn a log along its length. `density` is the component's, whatever the collider weighs, and the force is scaled by the fluid's over it, so 400 floats with two fifths under and 2,600 sinks. Drag can't take more than half a part's speed in a tick, so it's stable however thick the fluid.

**Characters wade.** Both controllers slow with depth, to `1 − wading` of their speed at the chest, and sink gently past it. There's no swimming, by the user's choice: the bed is walked on with the camera under water. `CharacterSettings.push` lets a character shove what it walks into, which a kinematic body otherwise stops at.

**Ripples are a wave equation on a small square**, 128 cells over 16 m by default, that goes with the camera or a named entity in whole cells. `fluids` steps it once a tick on the CPU. Bodies push it by how the water they take the place of changes: a falling thing drives a hollow, a hull moves its own, and a wader's strides pulse. The renderer uploads the heights and slopes as they are. The square is the sim's state, so it's stepped in every command. A dump shows `{center, cells, highest, disturbers, digest}`.

**What falls or wades in throws a `DropletBurst`** ([ADR-0110](0110-fluid-profiles-and-drops-traced-once.md)). Drops now end at a water surface, leaving no mark on the bed.

Forces left on a body between steps are cleared, and now so are torques: rapier keeps the two apart, and a part's lift is both.

## Alternatives considered

- **Exact submerged volume of the collider's mesh.** Smoother for a hull. Parts are enough for crates, logs and barrels, and cost nothing to check.
- **Ripples on the GPU.** Cheaper for big grids. Every tick would then need a GPU, and `test` couldn't diff them. 128² costs well under a millisecond on the CPU.
- **Ripples in `water_height_at`.** Bodies would ride their own wake and never settle.
- **Ripples over the whole lake.** 90 m at 12 cm is half a million cells for what's out of sight.

## Consequences

- Ripples exist only round what the square follows. A splash 30 m off has drops and no rings.
- Ripples pass through walls and don't reflect off the shore.
- A body with `Buoyancy` has to be `dynamic`.
- Without the `fluids` system nothing floats and there are no ripples. Waves and wading still work.

## Revisit when

- A current should carry things (Wave 4).
- Boats: a hull's own drag along and across it.
- Two players need two squares.
