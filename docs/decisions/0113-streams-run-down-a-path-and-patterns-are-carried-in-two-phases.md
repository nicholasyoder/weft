# ADR-0113: Streams run down a path, and patterns are carried in two phases

- **Status**: accepted
- **Date**: 2027-01-01

## Context

Water that goes somewhere: a brook down a hill, a fall off a ledge, the current where it meets a lake. A `FluidVolume` ([ADR-0111](0111-a-lakes-surface-drawn-from-the-waves-bodies-float-on.md)) is level and still. Logs should ride the stream, go over the ledge and come up in the pool, so the sim has to know the same water as is drawn.

## Decision

**A `Stream` is a path of `[x, y, z, width]` points**, downstream, with a centripetal Catmull-Rom curve through them. Brook, rapids and waterfall are one component: what's steep enough is a fall. From `speed` on the level, the course works out how fast the water is at each place: it gains what falling gains, and a bed holds it back. Where it's faster it's thinner. Those speeds carry what floats, draw out the pattern and decide how white it is.

**Where it ends within 1.5 m of a volume's surface it's a mouth**, and runs on there as a jet that widens and dies down. `FluidVolume.current` is a steady current for the whole volume. `Water::flow` on the CPU and `water_flow` in the shader are the same sum, and a test holds them together on the GPU.

**What a flow carries is drawn in two phases.** A pattern slid by the flow forever is stretched without end where the flow differs from place to place. So it's drawn twice, each slid for 2.4 s from its own start, half a turn apart. Each fades in and out so that it starts again only while it can't be seen, and each turn starts at another place in the pattern. Both phases are functions of the sim's time. On a stream the path gives the flow, and time stretches with speed, so streaks lengthen down a fall without any phase having to.

**No flow texture.** The flow is an analytic function of the stream's course and the volume's mouths. Nothing is painted or baked, and physics reads it without the GPU.

**Streams are drawn first in the see-through pass**, and write depth. They share one copy of the scene's color. The lake then reflects and refracts them, and mist draws over them.

**Buoyancy, wading and queries read both.** `Waters` holds volumes and streams. Drag is against the water's own velocity, and lift fades down a fall. A wader is pushed along by up to 0.6 of the current. `engine.water_at` also gives `flow`.

## Alternatives considered

- **A painted flow map.** Needed for a river that parts round an island. It needs an asset and a tool, and the CPU would have to sample it. The path is enough for a stream.
- **A tilted `FluidVolume`.** Waves, ripples, the view from under and the level box all assume a level surface.
- **Particles for the fall.** Thousands of blended cards to hide one sheet, and nothing for a log to ride.

## Consequences

- Two streams don't show through each other, and a see-through thing behind a fall is hidden by it.
- A stream has no ripples and no view from under. Where it meets a lake, the lake has both.
- It doesn't carve the ground. The terrain under it is the scene's to shape.
- It isn't counted in `render`'s `stats`, like a volume.

## Revisit when

- A river should part round something, or an eddy be placed by hand: a flow texture, added to the same sum.
- A stream is deep enough to go under.
