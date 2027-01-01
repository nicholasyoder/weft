# ADR-0108: Blended, soft and lit particles

- **Status**: accepted
- **Date**: 2027-01-01

## Context

Particles only added light ([ADR-0039](0039-additive-particles-as-a-function-of-age.md)): right for fire and sparks, useless for smoke, dust, mist, spray or blood, which cover what's behind them and are seen by the light that falls on them. Where a billboard met the ground it was cut off in a line.

## Decision

**Six more fields on `ParticleEmitter`, each off by default, drawn in the see-through pass ([ADR-0107](0107-see-through-surfaces-in-their-own-sorted-pass.md)).**

```toml
blend = "alpha"        # "additive" (the default) or "alpha": over what's behind
opacity_start = 0.3    # 0-1, at birth and at death; 1 by default
opacity_end = 0.0
fade_in = 0.15         # the share of its life it takes to appear, 0-1; 0 by default
soft_distance = 0.4    # metres over which it fades toward a surface, or the eye; 0 by default
lit = true             # color_* is what it reflects, not what it gives off; false by default
```

- **Sorted one by one**, with every see-through surface: smoke behind a pane is behind it. Neighbours of one emitter are still one instanced draw.
- **Additive particles join the pass when there is one**, so a fire behind a window is seen through it. In a scene with nothing else see-through they're drawn in the main pass exactly as before.
- **Soft**: opacity times how far the opaque scene is behind the particle, over `soft_distance`. Also how far the eye is, so walking through smoke doesn't flash.
- **Lit** at each corner of the billboard, not each pixel, as a ball facing that way would be. It takes the sun and its shadow, every other light and its shadow, the environment and light probes. Light wraps around: half the cosine, squared, as smoke scatters it. Shadows are read at the particle's center.
- A particle is still a function of its age. Nothing is simulated or kept.

A value out of range is `RENDER_INVALID_PARTICLE_EMITTER`, naming the field. Fields at their defaults are left out of the dump.

**The campsite's fire smokes**: nine puffs a second, pale by day, orange over the flames and dark against the sky at dusk, from one set of numbers.

### Cost

The campsite with its fire burning: 0.08 ms of GPU for the pass on an RTX 5000 at 1280×720.

## Alternatives considered

- **Sorting emitters, not particles.** One draw each, and wrong as soon as two overlap or a pane stands among them.
- **Lighting each pixel.** A light loop and shadow lookups per layer of smoke, for a difference the soft sprite hides.
- **Premultiplied color as the one mode.** Covers both, but authors would have to work out the premultiplying.

## Consequences

- A puff has one shadow value, so a shadow's edge doesn't cross it.
- Smoke casts no shadow and light probes don't see it.
- Sorting is on the CPU, and a scene may have 65,536 particles. Tens of thousands of blended ones would show there and in overdraw.

## Revisit when

- Spray and splashes need bursts from a place and a moment (Fluids Wave 2).
- Counts call for evaluating and sorting on the GPU.
