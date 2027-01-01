# ADR-0114: Ribbons, laid by the tick in world space

- **Status**: accepted
- **Date**: 2027-01-01

## Context

Wakes behind a wader and a drifting log want a strip that stays where it was laid, widens and fades. So do a flare's trail, a thrown thing's and a blade's. Particles are a function of age and can't remember where their emitter was ([ADR-0039](0039-additive-particles-as-a-function-of-age.md)).

## Decision

**A `Ribbon` is what to lay; its `RibbonTrail` is what's been laid**, by the system `ribbons`, listed after whatever moves the entity. A point is kept every `spacing` metres, with its place, its up and its age, and goes after `lifetime`. The newest one follows the entity. At most 1,024 are kept.

**The trail is the sim's state**, so it's the same whatever drew the frames between. Its dump is `{points, length, digest}`, `digest` covering every point.

**The renderer makes the strip**, turned to the eye (`facing = "camera"`) or lying on the surface (`"flat"`), with width, color and opacity by age. It's sorted in the see-through list with everything else there, alpha or additive, lit or not. Four patterns are computed rather than textured: smooth, streaks, foam, and a wake, which is foam at both edges.

**`on_water` lays it on the water the entity is in.** Its points keep to the surface and drift with the current. `min_speed` is then against the water: a log going with the stream leaves nothing, and someone standing in it does.

**An entity put elsewhere starts another strip.** A jump of more than it could have moved isn't joined up.

## Alternatives considered

- **Built in the renderer from past frames.** `render --ticks N` draws one frame and would have no past.
- **Foam painted into the ripple square.** It would only be where the square is, and only for water.
- **A texture per ribbon.** Nothing needs one yet. The pattern is one branch in one shader.

## Consequences

- A strip is sorted as one thing, by its middle.
- It bends sharply where its entity turns in less than its own width.
- Without the `ribbons` system nothing is laid.

## Revisit when

- A trail should have a picture on it.
- Blades: a strip between two points of a thing, not along one's path.
