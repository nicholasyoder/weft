# ADR-0128: A body put somewhere else, within a tick

- **Status**: accepted
- **Date**: 2027-01-01
- **Extends**: [ADR-0059](0059-moving-doors-kinematic-bodies-follow-their-transform.md), [ADR-0080](0080-live-component-edits-rebuilt-in-place.md), [ADR-0090](0090-a-third-person-controller-and-camera-beside-the-first-person-one.md)

## Context

A player that's shot respawns across the map. Writing its `Transform` in a tick in which its controller has run is `PHYSICS_POSE_CONFLICT`, and giving it a second target is too: both are what ADR-0080 refuses, two writers of one pose. Done before the controller, the body sweeps there over the step, pushing what's on the way. The game took the controller off for two ticks around it.

A teleport isn't a second writer that disagrees. It's a decision that replaces the move.

## Decision

- **`PhysicsState::teleport(world, entity, position, rotation)`** puts any kinematic or dynamic body somewhere at once: its body, collider, `Transform` and place in the queries' tree, at rest. It drops a target already given to it in the tick, and one given after starts from the new place. What's `ChildOf` it comes along. A fixed body is refused, as it is everywhere.
- **`engine_controller::teleport(world, resources, body, &Teleport)`** does that for a `FirstPerson` or `ThirdPerson` and sets what goes with it: the look, the speed, the model, the camera's turn and the camera's place. So a frame drawn after the tick is right wherever in the tick it was called.
- **`Teleport` is a component too**, which the controller's system takes up as it begins: a script can return one.
- **It's at rest by default.** `keep_velocity` is for portals.

## Alternatives considered

- **A last-writer-wins `Transform`.** Every real conflict would pass silently again.
- **Only the component.** A system after the controller would be a tick late, and a respawn and its camera cut would be in different frames.
- **Only `PhysicsState::teleport`.** Each game would know which fields of a controller to clear.

## Consequences

- Nothing checks that the place is free. A body put inside another is pushed out of it, or stands in it, as one spawned there.
- A body moved by clips still takes the last tick's root motion, a centimetre or two.
