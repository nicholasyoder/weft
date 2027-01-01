# ADR-0127: Beams, from one point to another

- **Status**: accepted
- **Date**: 2027-01-01
- **Answers**: [ADR-0114](0114-ribbons-laid-by-the-tick-in-world-space.md)'s revisit: a strip between two points, not along one's path

## Context

A shot's tracer, a laser sight and a turret's ray go from one point to another at once. A `Ribbon` only draws where its entity has been, so a game drew its tracers by writing the points of a `RibbonTrail`, which is the `ribbons` system's.

## Decision

- **A `Beam` has a `start` and an `end`**, in the world, a `width`, a `color` and an `opacity`. It has no `Transform`: two points say all of where it is, and the entity it comes from usually isn't where its muzzle is.
- **It's drawn as a ribbon's strip is**: turned to the eye, brightest along the middle, in the see-through pass, hidden by what's in front. `color` is light, and over 1 it glows.
- **It's never thinner than two pixels.** A tracer 2 cm wide is a tenth of a pixel at 100 m, and would be a row of dots.
- **With a `duration` the system `beams` ages it**, and it fades over the last `fade` share of that. `despawn` takes the entity too. `Beam::tracer(start, end, seconds)` is the whole of a shot. Without a `duration` it's the game's: write its ends each tick.

## Alternatives considered

- **Letting a game write `RibbonTrail`'s points.** It would be two owners for one component, and a strip's ends fade.
- **Ends that follow named entities.** A muzzle seen through a view model's own lens isn't at any entity ([ADR-0122](0122-view-models-in-the-cameras-space-over-the-finished-world.md)), and the far end is a ray's hit. The game has both as points.

## Consequences

- It's sorted as one thing, by its middle, like a ribbon.
- It lights nothing. Put a `Light` at its end for that.

## Revisit when

- A beam should have a picture running along it.
