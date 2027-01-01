# ADR-0122: View models, in the camera's space, over the finished world

- **Status**: accepted
- **Date**: 2027-01-01
- **Extends**: [ADR-0107](0107-see-through-surfaces-in-their-own-sorted-pass.md)'s order of passes

## Context

A first-person game holds a weapon up to the camera. As an ordinary mesh it goes into every wall the player stands against, stretches when the player widens the field of view, and lays its shadow and ambient occlusion on a world it isn't really in. A game can't put that right from outside the renderer.

## Decision

**`ViewModel {}`** on a mesh's entity. Its `Transform` is then in the camera's space: +x right, +y up, −z ahead. Nothing has to move it as the player looks around, so it can't lag a tick behind.

- **A pass of its own**, after ambient occlusion and everything see-through, before bloom and the tone map, with the depth buffer cleared. Nothing in the world is in front of it, and its parts still hide each other. It's antialiased like the rest: when something is held, the earlier passes keep their samples for it.
- **`Camera.view_model_fov_y_degrees`**, the vertical field of view it's drawn with. Without one it's the camera's. Its near plane is 1 cm, or the camera's if that's nearer.
- **Lit where it is in the world.** The pass uses the scene's lights, sun shadows, environment and light probes, by each pixel's world position. A muzzle flash lights it, and it darkens under a roof.
- **The world doesn't know it's there.** It's in no shadow view, light probe or ambient occlusion, takes no decals, and every pixel around it is the one drawn without it.
- **`Camera::view_model_point`** gives the world point seen where a point of a view model is. The two fields of view differ, so a flash or tracer put at the muzzle's own position would be seen beside it.
- **Only for whoever holds it.** `render --camera` from a position leaves it out. From the scene's camera, by default or by name, it's there.
- Skinned meshes work. Levels of detail aren't used, and it isn't culled: it's always close and in view.
- A `"blend"` material is refused, and so are the components that would act on its `Transform` as a place in the world (bodies, lights, terrain and the like), each with an error.

A frame without one is byte-identical to one rendered before.

**A list that went stale.** A context that's reused keeps its tables while only values change. A see-through mesh without a shadow is in no table but the list of see-through ones, so one hidden and then shown stayed out of it and wasn't drawn. View models would have had the same fault. The lists are now checked too.

## Alternatives considered

- **Squeezing its depth toward the camera** in the main pass. It needs no pass, but it's in the ambient occlusion and the see-through pass's copies, and its precision is what's left over.
- **A second camera entity.** More general, but every scene has exactly one `Camera`, which the listener, the controllers and the ripples rely on.
- **A place in the world, moved by the game each tick.** Then it's a tick behind the camera, and the game does arithmetic the renderer can do exactly.
- **Casting the player's shadow from it.** Two floating arms make a wrong one. A body of its own can cast it.

## Consequences

- A weapon reaching through a wall is in the shadow of that wall where it's past it, since that's where it is in the world.
- A weapon of several meshes is moved part by part, or by one skeleton with `PosedBy`.
- It costs its own draws, and a resolve of the samples when there's antialiasing.

## Revisit when

- A scope needs glass: see-through view models, sorted in their own pass.
- A weapon of many loose parts is a nuisance to move: a parent's `Transform`.
