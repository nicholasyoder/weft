# ADR-0125: Children placed on their parents, after every system

- **Status**: accepted
- **Date**: 2027-01-01
- **Extends**: [ADR-0098](0098-joint-names-and-attachment-to-a-joint.md)'s `AttachedTo`, and prefab placements ([ADR-0056](0056-nested-prefabs-and-library-includes.md), [ADR-0120](0120-prefabs-spawned-while-the-sim-runs-from-a-list-the-scene-gives.md))

## Context

A quadcopter is a chassis, four ducts, four sets of blades, an eye and a weak point: ten entities. Nothing kept them together, so its game worked out nine `Transform`s a tick by hand, in the right system at the right time. `AttachedTo` does this for a skeleton's joint, and only after `animation`.

Every `Transform` in weft is in the world. Rendering, audio, physics, particles, water and every game's own code read it so.

## Decision

- **`ChildOf { parent, offset }`** is a component on the child. `parent` is a name, as `PosedBy`'s and `AttachedTo`'s are. `offset` is a `Transform` in the parent's space.
- **The child's `Transform` stays in the world.** `place_children` writes it from the parent's. Nothing that reads a `Transform` changed.
- **The scheduler runs it at the start of every tick and after every system**, and the command line after scripts, scene loading, settling and spawning. So no system sees a child left behind, and there's no system to list in the right place. It writes only what has moved, and a world without a `ChildOf` pays one empty query.
- **Without an `offset` the child keeps its place.** It's worked out when the two are first placed, from where each stands. A prefab's parts are written where they are, as ever, and one line more keeps them there.
- **In a prefab, `parent` is a part of that prefab**, and the expansion writes its whole name. `ChildOf` belongs to a placement: on a part that places a module, it holds what the module leaves free, and the module's own parts stay on each other. The innermost wins. Written among the prefab's shared components it puts every part on the one it names, except that one.
- **Taking it off detaches.** The `Transform` is where the child was.
- **A despawned parent's children go with it**, and theirs. `orphan = "detach"` leaves one where it was instead, without its `ChildOf`: a wreck's smoke.
- **A parent is looked up by name once.** After that it's that entity, so one that's gone is told from one that never was (`HIERARCHY_UNKNOWN_PARENT`), and a new one by its name doesn't inherit its children.
- **Scale is inherited**, as in a prefab, and refused where it would shear (`HIERARCHY_INVALID_OFFSET`). `inherit_scale = false` takes the parent's place and turn only. A box is often a scaled cube, and what's on it shouldn't be squashed like it.
- **A kinematic child's body** goes where its parent's will be. A parent moved by `move_character` is only there after the step, but where is known before it, so physics sends the children's bodies along in the same step. A dynamic parent's isn't known: its children's bodies follow a tick behind, and their `Transform`s don't. A dynamic body can't be a child (`PHYSICS_BODY_NOT_KINEMATIC`).

- **What an entity carries is part of it for its own queries.** `move_character` passes through its children's colliders, and a query that excludes an entity excludes them. A robot is otherwise stopped by its own weak point.

## Alternatives considered

- **A local and a global transform**, as most engines have. Every reader would have to be told which it means, and every scene and dump would change, for what `offset` says already.
- **`ChildOf(Entity)`.** An entity id is no use in a scene file, a dump or a script. `ChildOf::of(world, entity)` takes one in Rust, named or not.
- **A `hierarchy` system to list.** It would be right for the systems after it and wrong for those before it.
- **Detaching by default when the parent goes.** A destroyed drone would leave nine parts hanging in the air.

## Consequences

- What's written to a child's `Transform` is replaced. Write its `offset`.
- A fixed body can be a child only of what stays where it is.
- `Camera.target` is a point in the world, so a camera that's a child keeps looking at it.
- A view model can be the child of another, both being in the camera's space. Of something in the world, it's nonsense that isn't caught.

## Revisit when

- Thousands of children make the pass after every system show.
- Something needs joints that give: a hinge, a spring.
