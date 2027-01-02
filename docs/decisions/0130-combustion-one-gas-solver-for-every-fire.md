# ADR-0130: Combustion, one gas solver for every fire

- **Status**: proposed (prototype on `exp/combustion-rnd`)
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
- **It's a function of the tick**, like live water ([ADR-0116](0116-live-water-shallow-water-round-the-camera-and-its-fall-in-three-dimensions.md)): only drawn, and not in a dump beyond its fields.

## Alternatives considered

- **Flipbooks or better sprites.** Cheaper, but each is one effect from one side, and none takes the wind, a moving muzzle or the scene's light.
- **Compressible flow for blasts.** It would give shock waves, which are hardly seen, for steps a hundred times shorter.

## Consequences

- At 1080p on a Quadro RTX 5000 a 64³ box that fills much of the view costs 2.1 to 2.7 ms, and a 96³ one 3.7 to 5.6 ms.
- A frame at tick N steps every tick since it was lit.
- Gas goes through walls: nothing in the scene is solid to it yet.
- Sorted as one thing with what's see-through.

## Revisit when

- Liquid fuel burns (a Molotov), flames should go round walls, or several fires burn at once and need a budget.
