# ADR-0131: Stairs as steep as people build, and terrain rays without cracks

- **Status**: accepted
- **Date**: 2027-01-02
- **Amends**: [ADR-0094](0094-corner-safe-step-up-and-character-settings-on-the-body.md)

## Context

Apex Lost's town has porches with 0.15 m risers and 0.33 m treads. A 0.35 m capsule with `step_height = 0.3` stopped at them, and at every tread under about 0.4 m. ADR-0094's landing check put the whole capsule down a radius ahead of itself. On a real tread it came to rest on the edge of the *next* step, at too steep an angle, and the step was refused.

Two smaller faults turned up with it:

- A ray straight down a terrain's grid line could go through the ground. Parry tests each triangle on its own in `f32`, so rounding can put a ray just outside both triangles sharing an edge.
- Crossing the lip of a step, a character sometimes dropped through it onto the one below. Rapier's snap to the ground casts to its skin's width, and from inside that width the cast finds nothing.

## Decision

- **The landing is felt for where the step is.** The edge the capsule met says where the tread begins and which way it runs, whatever the angle it's walked at. Three things have to hold: the lifted capsule fits with its middle 2 cm past the edge (lifted again from the step, if the next riser is in the way); a 1 cm ball dropped there finds ground that's walkable and no higher than `step_height`; and the next riser is at least `min_step_width` from the edge.
- **`CharacterSettings.min_step_width`**, 0.2 m by default: narrower than stairs are built (0.25-0.35), wide enough that a ledge in front of a wall isn't a stair.
- **A snap that went through something is undone** (`keep_on_what_it_stands_on`): the same way is swept to touching, and the character stays on what that meets.
- **Terrain rays are weft's own** (`terrain_ray.rs`): which side of an edge a ray passes is computed from that edge alone, in `f64`, so neighbouring triangles agree (Woop, Benthin and Wald, 2013). `cast_ray` and `cast_ray_filtered` ask terrains apart from rapier's other colliders and take the nearest.

## Alternatives considered

- **Rapier's autostep**, which has a `min_width`. It's what ADR-0094 replaced, for lifting characters into box corners.
- **A shorter lookahead with the same capsule.** It still rests on the next edge at 0.3 m.
- **Casting a missed ray again a hair to the side.** It hides most holes and moves the point hit.
- **Patching parry.** A game in another repository wouldn't get the patch ([ADR-0118](0118-hecs-by-path-so-a-game-can-live-in-its-own-repository.md)).

## Consequences

- Risers of 0.15-0.18 m with treads from 0.25 m are climbed by capsules of 0.3-0.4 m radius, walking or running, with a `step_height` of 0.25 or more. A `step_height` with no margin over the riser still sticks on steep stairs.
- Treads under 0.2 m that used to be climbed now and then no longer are. Lower `min_step_width` for those.
- Only rays are without cracks. Sweeps against a terrain are parry's, and have a width to cover a seam with.
- On a ridge line, where two normals are right, a ray gives the one `TerrainGrid::normal_at` does.

## Revisit when

- A character isn't a capsule: the edge is read from where a round bottom touches it.
- Rays against triangle meshes miss along their edges too. They're still parry's.
