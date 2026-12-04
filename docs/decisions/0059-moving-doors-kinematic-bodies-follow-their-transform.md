# ADR-0059: Moving doors: kinematic bodies follow their Transform, and movers stay out of the light probes

- **Status**: accepted
- **Date**: 2026-12-04

## Context

Alley M3's errand opens the roller shutter or the iron gate: the shutter's curtain rolls up, the gate's leaves swing, and their colliders have to go with them. The first-person player must collide with them while they move, the run must stay deterministic, and the doors are big: a mover that the light probes see recaptures all eight of the alley's probes every frame it moves (~0.2 s, *alley P32*).

What there was (ADR-0018):

- `BodyType::KinematicPositionBased`, moved only through `PhysicsState`: `set_kinematic_translation` (translation only), `set_character_rotation`, and `move_character`. A game needed a Rust system that ran before `physics` to move one. Scripts had no way at all: they write components, not `PhysicsState`.
- `physics_step` copied every non-fixed body's pose into its `Transform` after stepping, so a system or script that wrote a kinematic body's `Transform` was silently overwritten next tick. A fixed body's written `Transform` moved its mesh and left its collider behind, also silently.
- Rapier's character controller (0.35) already handles kinematic bodies touching the character: at each contact it moves the character along the contact normal by the mover's velocity at that point, and carries it tangentially (platform riding). Its own depenetration only runs when the character isn't moving, but the first-person controller always is (gravity), and the contact handling covers the pushing.
- `MeshRef.in_light_probes` (ADR-0054, default `true`) keeps a mesh out of probe captures. Since ADR-0058 the capture key holds the probes, `probe_seen` (a generation replaced only when a *seen* drawable changes) and the lights, so a moving unseen mesh never recaptures.

## Decision

**A kinematic body follows its `Transform`. Writing a door's `Transform`, from a system or a script, is how it's moved, and the collider goes with it. Moving doors set `in_light_probes = false`.**

### Physics: follow the written Transform

Before each step, `physics_step` compares every registered body's `Transform` (position and rotation, bit for bit) with its rapier pose. They're equal unless someone else wrote the `Transform`, since the write-back after each step copies the pose exactly. Where they differ:

- **A kinematic body** takes the written pose (rotation normalized) as its target for this step (`set_next_kinematic_position`). Rapier moves it there over the step, with the velocity that implies, so it pushes dynamic bodies and the character controller sees it moving. The write-back then leaves the `Transform` as written.
- **A fixed or dynamic body** fails the tick with `PHYSICS_BODY_NOT_KINEMATIC`. A fixed body's collider would stay where it was, and a dynamic body's pose belongs to the solver.
- **Both** a written `Transform` and a target through `PhysicsState` (`move_character*`, `set_kinematic_translation`, `set_character_rotation`) in one tick fail with `PHYSICS_POSE_CONFLICT`. `PhysicsState` records which bodies got a target since the last step.
- A non-finite position, or a rotation that's non-finite or zero, fails with `PHYSICS_INVALID_POSE`.

All checks run before anything is applied, so a failing tick changes nothing. Scale isn't compared, because colliders don't scale (campsite P20). This matches ADR-0058: a change is found by comparing, not by marking. Nothing has to report a write, so a system, a script (its returned `Transform`) or a tool editing the world all work the same way.

Timing: a system before `physics` is picked up the same tick. A script runs after every system, so its pose is picked up by the next tick's step. The frame rendered after a script's tick shows the written pose, with the collider one tick (~17 ms) behind it.

A door is hinged by where its entity's origin is: the gate leaf's origin is its hinge, and its collider's `offset` puts the box beside it. The mesh has to have the same origin. A prefab instance's parts are separate entities (ADR-0035), so a multi-part door means writing each part's `Transform`. That's the game's job here; a parent-child transform is not part of this.

### The character against a mover

The first-person controller needed no change. Rapier's controller pushes the character out of a mover's way by the mover's own velocity at the contact point, which includes a door's rotation. It slides the character along a swinging leaf, and won't push it through a fixed wall. Tests pin all of this, so a rapier upgrade that changes it fails them. A depenetration pass of our own was written first, then removed: with rapier's contact handling the pass never fired, and the tests passed with or without it.

### Light probes: movers stay out

A door, a curtain or a car that moves sets `MeshRef.in_light_probes = false`. The probes then see the scene without it, open or closed, and moving it never recaptures. It's still lit by the probes, and it casts and receives shadows as any mesh does, the shadow layers that see it redrawing as it moves (ADR-0058).

Measured on the alley (radv, RX 9060 XT, 1280×720, a reused context, offscreen with readback, release, medians of 15 frames), with the shutter's mesh moving 2 cm a frame:

| shutter | still | moving |
|---|---|---|
| `in_light_probes = false` | 8.5 ms | 10.7 ms |
| `in_light_probes = true` | 8.5 ms | 185 ms (a recapture every frame) |

Why not recapture incrementally:

- **A time-sliced capture** (a probe, or a face, a frame) would make a frame depend on which frames came before it. A reused context's frame must equal a fresh context's (ADR-0054, ADR-0058); that rule is what keeps the caches honest and `render` reproducible.
- **Only the probes that see the mover** is most of them. Each probe sees down the street, the second pass's bounce couples them, and the shutter is in view of all eight.
- **Recapture when it stops** (in the probes only while still) costs a 0.2 s hitch at each end of every move, and the game can already do it by toggling the flag. The probes would then hold the open or closed door exactly, when the difference is a 1 × 2.2 m opening in a 42 m street, or a gate of 7 cm bars at its end.

What the probes miss is small. Without the shutter, they see a 1 × 2.2 m hole in the factory wall with nothing drawn behind it (its back is only a collider), so a little sky shows through it: about 1% of the view of the nearest probe, 3.7 m away. The gate's bars let light through already. If a stand-in is ever needed, a static closed door that only the probes see would do it. That needs a mesh the camera doesn't draw, which the next M3 item (a visibility switch) could give.

## Alternatives considered

- **A new body type (`kinematic`) or a `follow_transform` flag** for following the `Transform`, leaving `kinematic_position_based` overwritten as before. The overwrite was never something anyone relied on (a test that relied on it would have failed); it was a trap, documented as one on `set_character_rotation`. Following is what the `Transform` already means everywhere else.
- **A script API** (`engine.set_pose(id, ...)`) staging targets on `PhysicsState`. Scripts already write components, and a system would still need a second path. One mechanism covers both.
- **Teleporting fixed bodies** (`set_position` when their `Transform` moves). A fixed body that moves is a kinematic body without the velocity, so it neither pushes dynamic bodies nor carries the character. Better to say so.
- **The `PhysicsState` target winning over a written `Transform`** (or the reverse). Either one silently drops a write, and two writers for one pose is a bug in the game.
- **Our own depenetration** before the character's sweep: written and removed, see above.
- **Recapturing the probes incrementally**, or once when a mover stops: see above.

## Consequences

- `crates/engine-cli/tests/fixtures/scenes/moving_doors.toml`: a gate leaf swung 90° and a shutter's curtain rolled up 2.2 m by two Lua scripts, through where a first-person player stands. `engine test` passes on it, and `tests/moving_doors.rs` checks that the player is swept round in front of the leaf, not through it.
- `engine-physics` tests: a written pose moves the body and turns its collider's offset with it, and a body nothing writes stays put. A door written open pushes a dynamic ball. The character is pushed ahead of a slab, held against a wall by it rather than pushed through, stopped at the face of a slab moving toward or away from it, and swept aside by a swinging door. Plus the three errors, and determinism.
- Every existing test and scene passes unchanged: nothing wrote a body's `Transform` after its first step.
- New codes: `PHYSICS_BODY_NOT_KINEMATIC`, `PHYSICS_POSE_CONFLICT`, `PHYSICS_INVALID_POSE`, each with the tick and the system (`physics`).
- A moving mesh with `in_light_probes = true` still recaptures every frame. It shows as `stats.probes` on every frame, but nothing stops it.

## Revisit when

- A door is made of several parts that must move together, or a door with a child (a handle, a padlock): a parent-child `Transform`.
- The character should ride a platform moving sideways and keep its momentum when it jumps off: velocity-based kinematics (ADR-0018's revisit).
- A big mover's absence from the probes shows (a closed door's opening glowing with sky in a reflection): a probe-only stand-in, once a visibility switch exists.
- Lights move every frame with probes in the scene: ADR-0054's revisit, unchanged by this.
