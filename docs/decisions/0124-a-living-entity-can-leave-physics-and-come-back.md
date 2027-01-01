# ADR-0124: A living entity can leave physics, and come back

- **Status**: accepted
- **Date**: 2027-01-01
- **Changes**: [ADR-0064](0064-components-declare-what-they-need.md)'s and [ADR-0080](0080-live-component-edits-rebuilt-in-place.md)'s rule that a registered body losing a component fails the tick

## Context

Taking the `RigidBody` and `Collider` off a living entity failed the tick with `PHYSICS_BODY_INCOMPLETE`. A wreck that should stop colliding, or a robot's arm that's scenery until it's shot off, had to be despawned and spawned again as something else, or its collider made a sensor no mask finds.

The check was there so a body isn't left out of physics by mistake. Taking a component off in code isn't that mistake.

A second case failed too. A kinematic part is placed by writing its `Transform`, after the last step. Made `dynamic` in the same tick, it failed with `PHYSICS_BODY_NOT_KINEMATIC`: its `Transform` was no longer where physics had it.

## Decision

- **A registered body whose entity has lost its `RigidBody`, its `Collider` or both leaves physics** at the next sync (the start of a tick, and again before the step). What touched it wakes. Its `Transform` is then anyone's to write.
- **What's left waits.** A lone `RigidBody` or `Collider`, and the `CharacterSettings`, of an entity that was a body are no error. When the set is whole again it's registered anew, where its `Transform` is.
- **An entity that never was a body is still checked** as before, and so is one that loses its `Transform` and keeps the other two.
- **A body made `dynamic` or `fixed` starts where its `Transform` is**, as a new one does, until the next step. It keeps the speed it was moving at, unless it's given an `InitialVelocity`.

## Alternatives considered

- **A `disabled` flag on `RigidBody`.** Rapier has one. It would be a third state to check in every query, for what taking the components off already says.
- **Only both at once.** It's stricter. But code that takes off the collider first and the body a line later in another system would fail on the order of two systems.

## Consequences

- A system that takes off one component by mistake now gets a body that's gone, rather than an error. `PHYSICS_UNKNOWN_BODY` still names it when something asks for it.
- Physics remembers which living entities have left. Two sims with the same entities can differ in that, if one never had the body.
- A body that leaves and returns has new handles and no velocity.

## Revisit when

- Something needs to leave physics and come back with its velocity or contacts.
