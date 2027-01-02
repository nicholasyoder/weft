# ADR-0130: Combustion, one gas solver for every fire

- **Status**: accepted
- **Date**: 2027-01-02

## Context

Fire, smoke, muzzle flashes and explosions are `ParticleEmitter`s: round sprites. They don't lick, curl, swell or hide each other, and each effect is its own set of sprites. All four are one thing, hot gas that burns, at different sizes and speeds.

## Decision

- **A `Combustion` is a box of gas on the GPU.** Its `fuel` says how it burns and looks, and its `sources` where fuel, heat or smoke comes in. A candle, a campfire, a muzzle flash and a 5 m fireball differ only in those and in the box's size. There are no sprites but the sparks, which are streaks.
- **Low-Mach flow.** Burning makes the gas swell by ΔT/T, and the pressure solve is given that growth instead of zero. So a blast pushes, without the cost of following sound.
- **Each step**: MacCormack advection held to its neighbours, viscosity that grows with heat (a candle is smooth and a campfire tears by the same rule), burning, cooling by T⁴, buoyancy, vorticity confinement, and red-black relaxation of the pressure.
- **What adds swirl may turn the flow but not speed it up**, and what comes in at an open side comes in at the wind's speed. Without the first, a blast reached 2,300 m/s. Without the second, old drafts fed themselves.
- **A jet's source is as long as its gas goes in a step.** At 80 m/s it crosses a dozen cells in one.
- **Color is Planck's law**, by temperature. Its brightness is compressed (to the power 0.55), since the real range from a red edge to a white core is over 10,000 to 1. Fuel that must find its own air glows blue at its foot until soot forms.
- **Drawn by one march** through the box in the see-through pass, begun by blue noise and ended at the scene's depth. The smoke is shadowed from the sun and lit by the fire within it.
- **It lights the scene with one point light**, written on the GPU from what the gas gives off, so it flickers with the flames and is never read back.
- **The sim keeps its clock, and the GPU its gas.** The system `combustion` writes a `CombustionTrack`: when it was lit and fired, where it has been since, and what's solid near it. The renderer steps the gas by that, a tick at a time up to the one drawn. So a picture is a function of the tick, like live water's ([ADR-0116](0116-live-water-shallow-water-round-the-camera-and-its-fall-in-three-dimensions.md)), whether the ticks before it were drawn or not, and nothing is read back into the sim.
- **The box is along the world's axes and only the sources turn.** A box that turned with a gun would take its smoke along. As it moves, the gas is moved over by whole cells and stays where it was in the world.
- **Firing adds a time to the track** and clears nothing: every source with a `duration` is measured from the latest firing.
- **When it's over is decided by time, not by measuring.** After its last source ends, its gas is thinned to nothing over `linger` seconds, and then it sleeps: no compute, no march, no light. Measuring what's left would be a read-back, frames late and different from run to run, and `despawn` is the sim's to do.
- **What's solid is a mask on the box's grid**, filled on the CPU from the physics' fixed colliders, and only when the box moves by a cell or a fixed body changes. A shape is at least a cell thick, since a thinner one leaks. The solver lets nothing through a solid cell's sides, and a source reaches no further than the first one in its way. A shape that a source starts inside of is left out, or a gun held into a wall wouldn't flash.
- **A held gun's flash is its own march after the view models**, against their depth. Near the muzzle it ignores the world's, since the gun itself is drawn through walls; further on walls hide it as usual.
- **Guns and explosions by name are functions that return a `Combustion`**, not another component: everything about one can be changed.

## Alternatives considered

- **Flipbooks or better sprites.** Cheaper, but each is one effect from one side, and none takes the wind, a moving muzzle or the scene's light.
- **Compressible flow for blasts.** It would give shock waves, which are hardly seen, for steps a hundred times shorter.
- **A solid mask made on the GPU** from the scene's meshes. It would include what moves, but what a player can walk through or not is the colliders', and they're few.

## Consequences

- On a Quadro RTX 5000 a 64³ flash of 6 steps a tick costs 2.6 to 2.8 ms to step and up to 0.7 to draw, 3.3 to 4.2 ms with the whole of a small scene's frame at 960×540. An explosion of 80³ and 2 steps is the same. The campfire (4.9 ms) and the demo muzzle (15.7) were made to be looked at, not to fight among.
- Awake fires add up, and nothing limits them but 32 in all. A game picks fewer cells and steps for those far off.
- A flash keeps its box for the 1.8 s its smoke lasts, whether that's in view or not.
- A frame at tick N steps every tick since it was lit, up to a minute's.
- What moves isn't solid to gas: doors that swing, crates, characters.
- Sorted as one thing with what's see-through.

## Revisit when

- Liquid fuel burns. The next phase is a Molotov: petrol from the liquid solver ([ADR-0117](0117-liquids-in-three-dimensions-one-solver-for-any-fluid.md)) that runs, and gives off the fuel this burns.
- Several fires at once need a budget shared among them, or smoke should go round what moves.
