# ADR-0115: Water heard, and everything muffled under it

- **Status**: accepted
- **Date**: 2027-01-01

## Context

The lake was silent. A waterfall is heard before it's seen, a stone should plop, and with one's head under everything should go dull. Muffling is useful past water: behind a door, or stunned.

## Decision

**`AudioSettings.muffled`, 0 to 1, is a low-pass over everything heard.** At 1 it takes away what's above `muffled_cutoff` (480 Hz) and multiplies the volume by `muffled_volume` (0.6). Between, the cutoff moves by octaves, since that's how it's heard. All three are in `[audio]`, and any system or a dump can use them. They're dumped only when they aren't at their defaults.

**The `fluids` system writes `muffled`** in a scene with water, easing over about 0.12 s as the scene's camera goes under or comes up. In a scene without water it leaves it alone.

**`mix` and `play` use one filter**: the state-variable low-pass kira has, on its main track, and the same one written out in `Mixdown`. At 0 the mixdown skips it, so the file is byte for byte what it was.

**`WaterSounds` beside a `FluidVolume` or a `Stream`** names clips for a `splash`, a `plop` and a `wade`. `fluids` queues one where something falls in, by its size, or at each stride. Volume follows how hard it fell, pitch its size, and the sim's seed picks the clip and how far its pitch strays.

**A waterfall's roar needs nothing new**: a looping `AudioSource` with an `AudioSpatial`.

## Alternatives considered

- **A filter per sound.** Right for a wall between two rooms, and needed once something above water should be dull while something under it isn't. One for everything is what being under sounds like, and costs one filter.
- **Muffling in the audio system, from the camera.** It would have to know about water. Now it only knows a number.
- **Roar made from the stream's own speed and drop.** No clip to place, but no say in it either.

## Consequences

- Music is muffled too.
- A scene with water owns `muffled`: what else writes it is overwritten.
- Without the `audio` system queued sounds aren't played.

## Revisit when

- Something needs a filter of its own, or reverb.
