# ADR-0126: Particles that stay where they're born, and bursts

- **Status**: accepted
- **Date**: 2027-01-01
- **Extends**: [ADR-0039](0039-additive-particles-as-a-function-of-age.md), [ADR-0108](0108-blended-soft-and-lit-particles.md)

## Context

An emitter's particles were all placed from where it is now, so smoke behind a rocket moved along with the rocket. And an emitter could only pour: a game made a flash by switching one on for two ticks at a huge `rate`, hoping the count came out, and cleaned the entity up itself.

Particles are a function of their emitter's fields and `age`, which is why `render` at a tick is reproducible and a dump shows one emitter. That had to stay.

## Decision

- **`space = "world"`** leaves each particle where the emitter was when it was born. `"local"`, the default, is as before.
- **The system `particles` keeps where the emitter has been**, in an `EmitterTrack` beside it: a point a tick, for as long as a particle lives, and two for one that stands still. A particle's birthplace is read off it at the moment it was born, between two ticks if it was between them, so a fast emitter leaves an even line and not a clump a tick. Particles are still a function of components. The dump shows the track as `{points, digest}`.
- **An emitter that's put somewhere** (over 500 m/s) leaves nothing on the way. That's faster than a ribbon's limit, for the sake of shells.
- **`burst`** is how many are born at once as a run begins, besides `rate`'s. Each has its own random numbers, so adding a burst doesn't change the steady ones.
- **A burst without a `rate` is over** when `lifetime` is, and its clock rests. `despawn = true` then takes its entity away, as `DropletBurst`'s and `Decal`'s do. It does so for a switched-off emitter too. `restart()`, or writing `age = 0`, fires it again.

## Alternatives considered

- **Particles kept as state.** They'd be in every dump or hidden from it, and the emitter's `age` couldn't be authored.
- **`mode = "burst"`.** A hit is often both: a flash, then a second of smoke.
- **A queue of bursts to fire**, as `engine.burst` has. `spawn_prefab` already places one of anything.

## Consequences

- An authored `age` has no past: those born before the first tick are where the emitter starts.
- Firing again ends what was alive of the last burst. For shots that overlap, spawn one each.
- `Transform.rotation` still doesn't turn a `velocity`.

## Revisit when

- Particles should take some of their emitter's own speed.
