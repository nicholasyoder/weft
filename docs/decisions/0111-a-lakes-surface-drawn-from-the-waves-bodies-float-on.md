# ADR-0111: A lake's surface, drawn from the waves bodies float on

- **Status**: accepted
- **Date**: 2027-01-01

## Context

A lake has to look like one from its shore, from the middle and from under the surface, and a crate has to ride the crest it's drawn on. The see-through pass ([ADR-0107](0107-see-through-surfaces-in-their-own-sorted-pass.md)) already bends and tints what's behind a pool, but a pool is a flat mesh that mirrors only the sky. There's no temporal anti-aliasing to average noise away, and a frame has to be the same every run.

## Decision

**A `FluidVolume` is a level box of a named fluid** ([ADR-0110](0110-fluid-profiles-and-drops-traced-once.md)), its `Transform` the middle of its surface. Its waves are eight Stokes waves summed, worked out from `height`, `length` and `direction` once on the CPU as wavevector, amplitude and phase. The shader is given those rows and repeats one line of arithmetic, `a (cos θ + ½ k a cos 2θ)`. Phases are wrapped in `f64`, so a day's waves are as exact as a second's. Twelve smaller waves (`chop`) are only in the normals, and nothing floats on them.

**It's one item in the see-through list.** What's across the surface from the camera is drawn before it, and the rest after. The surface is a grid round the camera, finest near it and snapped to the world so that vertices don't swim. Waves too short for the grid, and normals too fine for a pixel, are left out and roughen the surface instead. That's what keeps it quiet without TAA.

**Reflections are marched through the frame** at fixed steps, the same for a pixel every time, then refined by halving. Where nothing is found, toward the frame's edge, or looking back at the camera, it fades to the sky and light probes. A ray that leaves the frame behind distant ground takes that ground, since the alternative is a speckle of sky in a mirrored hillside.

**Foam, the wet shore and caustics come from depth and the waves.** Foam lies where the water thins to nothing, on the steepest crests, and where ripples are steep. The wet band is a special decal ([ADR-0109](0109-lights-and-decals-in-one-set-of-clusters.md)), so whatever stands in the water darkens and shines just over the waterline. Caustics are how the surface's curvature gathers the sun at that depth.

**Under water is the same surface seen from below, and a pass over the view.** Each pixel asks whether the lens is under there, on the near plane, so the waterline crosses the frame where the waves put it and nothing pops. Under it the view is absorbed and scattered by distance, the sun falls off with depth, and the surface shows the sky through Snell's window and the bed mirrored outside it.

A frame with no `FluidVolume` takes none of this and is byte-identical to one before it.

## Alternatives considered

- **An FFT ocean.** Better open sea. The CPU would need the same field for buoyancy, and a lake has no use for its scale.
- **Gerstner waves.** They move points sideways, so the height at a place needs a search. Stokes waves give sharp crests and a height in one step.
- **Drawing the scene again, mirrored.** Exact for one flat plane, for the cost of the main pass again. It can't follow waves.
- **Jittered marching, denoised over frames.** The usual way, and it needs TAA.
- **A full-screen blue filter under water.** It pops as the camera crosses.

## Consequences

- Reflections show only what's on screen. A light probe over the lake holds the hills for the rest.
- A volume can't be turned or scaled, and is a rectangle. Ground hides its edges.
- Two volumes that overlap in view are drawn in order of distance, and the nearer shows the other only as the frame's copy has it.
- The surface isn't in `stats`' draws. Its GPU time is in `gpu_ms.see_through`: about 0.9 to 1.3 ms at 1280×720 on an RTX 5000.
- Water casts no shadow, and light probes don't see it.

## Revisit when

- Water flows: a stream's surface follows its bed (Wave 4).
- TAA exists: rougher reflections can be sampled.
- A scene has sea to the horizon.
