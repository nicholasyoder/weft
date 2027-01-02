# ADR-0121: Triangle-mesh colliders, from the store, for fixed geometry

- **Status**: accepted
- **Date**: 2027-01-01
- **Extends**: [ADR-0034](0034-collider-offset-and-cylinder-shape.md)'s collider shapes and [ADR-0070](0070-heightmap-terrain-with-blended-ground-layers.md)'s terrain collider

## Context

A collider was a box, a ball, a capsule, a cylinder, a half-space or a terrain. A map for a first-person game has ramps, stairs, arches and wrecks to walk through. Made of boxes, each is a day's fitting that shots then hit in the wrong place.

## Decision

**`shape = { kind = "mesh", mesh = "<hash>" }`**: the triangles of a stored mesh, by the hash `engine import` gives and a `MeshRef` uses. It needs no `MeshRef` beside it, so an invisible hull or one of a mesh's coarser levels can be what's hit.

- **It's where the mesh is drawn.** The `Transform`'s scale applies, unlike to any other shape, whose size is written in metres. A mirroring scale is fine: its triangles are turned back to face out. `offset` is in metres, as ever. A new scale, hash or offset on a live body is applied in place.
- **Only on a `fixed` body**, as with a terrain. It's a surface with no inside, so it has no mass, and two surfaces don't push each other apart.
- **Bodies are stopped from the side a triangle faces**, the one that's drawn, and go through it from behind. That's what rapier's `FIX_INTERNAL_EDGES` does, and without it a crate slid over a floor trips on the seams between triangles. Rays, sweeps and characters meet both sides.
- **Checked when it's registered.** Triangles with no area are left out. A mesh with no others, at that scale, is `PHYSICS_INVALID_COLLIDER`, as is one whose indices aren't triangles of its vertices. One that's missing or isn't a mesh is the store's own error. All name the entity.
- The hash is an `AssetHash`, 32 bytes that read and write as 64 digits, so `Collider` stays `Copy` and a malformed one fails at load. It's in the dump like any hash, so a package carries the mesh with nothing added.
- Entities with one mesh at one scale, registered in one tick, share its shape.

**A walk no longer stops on the flat.** Rapier's character controller drops the rest of a move along level ground when the ground's normal is a rounding short of unit length, which a triangle's often is and a box's never. The character stood still for a tick about once a second. `move_character` now sees that and makes the rest of the move. Terrain is triangles too and had the same fault.

## Alternatives considered

- **Taking the entity's `MeshRef`.** One hash less to write, but the collider would change with what's drawn, and a hull needs another mesh.
- **Triangles written in the scene file.** Nobody writes them by hand, and every dump would hold them. Tests put a mesh in a store.
- **Convex pieces made at import.** They'd work on moving bodies, but they only approximate, and they need a tool and its settings.
- **Both sides solid**, by leaving the flag out or adding each triangle again turned round. The first trips bodies on seams. The second cancels the normals that the flag works from.

## Consequences

- A wall that's a single sheet stops a grenade from one side only. Give it thickness, or a box.
- Steps are the character's to climb, as with boxes: `step_height` gets it up 0.2 m risers with 0.4 m treads, and not with treads of 0.35 m or less, whose next riser is in the way of the landing it checks for. Put an invisible ramp over a steeper stair. (Since [ADR-0131](0131-stairs-as-steep-as-people-build-and-terrain-rays-without-cracks.md), treads down to 0.2 m are climbed.)
- A detailed mesh costs memory and time at registration. Import with `--lod` and name a coarser level.

## Revisit when

- A moving thing needs its own shape: convex hulls and compounds (the roadmap's backlog).
- A map's stairs have real treads: the step-up's landing check.
- Writing each collider by hand is the slow part: an import option that writes them.
