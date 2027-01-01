# ADR-0110: A fluid's look and motion as one profile, and drops traced once

- **Status**: accepted
- **Date**: 2027-01-01

## Context

Blood and water want the same things: drops in the air, marks where they land, drying. Only the numbers differ. Those numbers belong in one place, since a lake and a waterfall ([roadmap](../../ROADMAP.md#fluids)) will want the same ones.

A splash also has to be the same every run, and `render --ticks N` has to show its Nth tick without having drawn the ones before. Our particles are a function of their age ([ADR-0039](0039-additive-particles-as-a-function-of-age.md)) and know nothing of walls.

## Decision

**A `FluidProfile` is a fluid, named.** `water`, `blood`, `oil` and `mud` are built in. `[fluid.<name>]` in a scene changes one or adds another, over a built-in named by `like`. It holds optics (`ior`, absorption, color and opacity), the wet and the dry surface, and physics (`viscosity`, `density`, `surface_tension`, `drag`). Everything that is a fluid names one.

**A `DropletBurst` is thrown once, and each drop's whole flight is worked out on that tick.** The `fluids` system:

1. draws each drop's start, speed and size from the burst's seed, or the sim's;
2. follows its arc, gravity against the profile's drag in closed form, in straight steps of 1/30 s through the physics world, to the first thing it hits;
3. on something `fixed`, works out the mark: how wide it spreads from its speed and the fluid's viscosity and surface tension (Scheller and Bousfield), how ragged by Mundo's splashing number, drawn out along its way when it lands at a slant;
4. keeps it all, with the tick it ends on.

After that nothing moves. A frame draws the drops whose end tick is still to come where the formula puts them, drawn out as a shutter would, and the rest as decals ([ADR-0109](0109-lights-and-decals-in-one-set-of-clusters.md)) as old as the ticks since. So a mark appears on the very tick its drop is gone, and the picture is a function of the tick.

**From Lua**, `engine.burst{…}` and `engine.decal{…}` take the components' fields and a place. They're queued, and the next tick's `fluids` spawns them. They despawn once dried clear unless told otherwise, and past 3,072 marks of such entities the oldest go, so a script that bleeds forever doesn't end in an error.

A dump shows a fired burst as `{tick, age, airborne, marks, gone, digest}`. The digest covers every drop, so `engine test` compares them all. A scene that defines fluids has them in its dump's `fluids`; one that doesn't has no such key.

## Alternatives considered

- **A rigid body a drop.** Hundreds of bodies for a second's flight, and marks a step late.
- **Casting a ray each tick a drop flies.** It could hit moving things as they come. It costs every tick, and a dump would need every drop's state.
- **Spawning an entity a mark.** 200 entities a splash in every dump, for things nothing else refers to.
- **Profiles as files in the asset store.** They're a dozen numbers that are tuned beside the scene. Prefab libraries can't hold them yet.
- **Numbers on each component**, without profiles. Every burst, decal and lake of one fluid would repeat them and drift apart.

## Consequences

- A drop hits what was in its way when it was thrown. Something that moves into its path within its flight isn't hit, and a door that opens leaves it to end in mid-air.
- Only what `fixed` bodies show is marked, and where the collider is: a wall whose collider stands off its mesh by more than half the mark's depth gets none.
- Drops don't push anything.
- A burst needs the `physics` and `fluids` systems. Without `physics` it's `FLUID_NO_PHYSICS`. Without `fluids` a burst in a scene never fires, as an emitter without `particles` doesn't; Lua's calls fail.
- The profile's `viscosity`, `density` and `drag` are ready for buoyancy and a waterfall's spray.

## Revisit when

- Drops should run down a wall, pool, or drip.
- A game needs to know where drops landed: an event a mark, like `AnimationEvents`.
- Libraries of prefabs want to bring their own fluids.
