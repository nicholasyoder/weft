# ADR-0119: Queries that choose what they see, and bodies that start moving

- **Status**: accepted
- **Date**: 2027-01-01
- **Extends**: [ADR-0018](0018-physics-gameplay-substrate.md)'s queries and [ADR-0090](0090-a-third-person-controller-and-camera-beside-the-first-person-one.md)'s sweep

## Context

`cast_ray` and `cast_shape` could skip one entity and nothing else. A shot needs more. It starts inside the shooter's capsule and beside the gun, a trigger zone stopped a ray, and a robot's weak point sits inside the capsule that moves the robot, so no ray could reach it. Nothing answered "what's within 4 m of here", and `overlapping` is only for sensors with a body, one tick late.

The only push was `apply_force`, for one tick, before `physics`. A grenade spawned this tick has no body yet, so nothing could throw it until the next.

`AGENTS.md` said that `engine.raycast` passes through sensors. It didn't.

## Decision

**A `QueryFilter`** says what a query sees, and three queries take one: `cast_ray_filtered`, `cast_shape_filtered` and `overlap_shape`.

- `mask`: the collision groups it sees, by a collider's `membership`. The collider's own `filter` isn't asked. So a weak point is a collider with a group of its own and `filter = 0`: it touches nothing, and a shot with its group in the mask hits it.
- `membership`, if given: the query is in these groups, and a collider whose `filter` leaves them out isn't seen, as a body's contact with it would go.
- `sensors`: off by default.
- `exclude`: any number of entities. One without a body is fine, since nothing of it can be hit. So a robot's whole list of parts can be passed, its meshes included.

**`overlap_shape`** gives each entity with the point of it nearest the shape's centre and the distance there, which is what a blast's falloff and push need, in `to_bits` order.

**`cast_ray` and `cast_shape` stay**, one entity to skip and all, written over the same code for the sweep. `cast_ray` still sees sensors, as its callers may count on. The filtered ray takes a direction of any length and answers in metres.

**`engine.raycast` passes through sensors now**, as documented, and its distances are metres whatever the direction's length.

**Impulses** change a dynamic body's velocity at once, before or after `physics` in the tick, and wake it: `apply_impulse`, `apply_impulse_at_point`, `apply_torque_impulse`. One that isn't finite is `PHYSICS_INVALID_IMPULSE`.

**`InitialVelocity { linear, angular }`** is a component that physics takes up when it registers the body, before its first step, and removes. Put on a body that's already there, it replaces the velocity the same way, so it's never there without doing anything, and a script can use it.

## Alternatives considered

- **Changing `cast_ray`'s and `cast_shape`'s last argument to the filter.** One function each, but every call in the games and the engine changes, for the same answers, and the two differ in what they do with sensors.
- **rapier's own group test.** It asks both colliders' filters, so a hitbox with `filter = 0` can't be hit.
- **Velocity fields on `RigidBody`.** They'd sit in every dump looking like the body's velocity long after they weren't, and every `RigidBody { .. }` written in Rust would change.
- **A velocity component that always mirrors rapier's.** Useful to read, but it's a second writer to keep in step with physics, for every body, each tick.

## Consequences

- Groups are still raw bits. A game names its own as constants.
- Rapier sweeps a fast body against what's `fixed`, so a thrown grenade doesn't go through a wall. It can still pass through a thin thing that moves. Fire a bullet as a ray.
- Scripts have no masks: their two casts skip sensors and the caller.

## Revisit when

- A projectile that's a body has to hit thin things that move: a `RigidBody` switch for continuous collision.
- A script needs a mask or a blast.
- Scenes need group names (the roadmap's collision-layer registry).
