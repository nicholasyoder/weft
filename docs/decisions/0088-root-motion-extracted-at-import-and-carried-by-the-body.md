# ADR-0088: Root motion, extracted at import and carried by the body

- **Status**: accepted
- **Date**: 2026-12-10

## Context

Rocketbox's locomotion clips (ADR-0086) carry the body over the ground: the walk covers 1.50 m a cycle, the run 2.36 m, `walk_start` 0.61 m, `walk_stop` 1.39 m, and the turns 90° and 180° on the spot. The engine could only play a clip in place, so the asset hook took the motion out (helped by Rocketbox's `MotionExtractionHelper`, its smoothed ground track) and printed it, and the game moved the capsule at a speed it chose (*hiker P1*). Walk and run looped cleanly at a matching capsule speed, but anything that changed speed or heading slid: a start or a stop from the controller's acceleration curve, and a turn on the spot as the model spun with the idle playing. The turn clips couldn't be used at all.

The constraints:

- The character is several entities with no hierarchy: one `Animator` on the first skinned part, the others `PosedBy` it (ADR-0087). In the hiker the body the player moves is a third entity, the first-person controller's kinematic capsule (ADR-0046), which collides and climbs through rapier's character controller (`move_character_with`). Any move of it goes through one call a tick: a second is `PHYSICS_POSE_CONFLICT`.
- "animation" runs after "physics" in every scene (a system that moves a character runs before it so followers see the move), so the clock that knows the motion advances after the body has already moved that tick.
- Everything is deterministic and dumped: what a system decides from must be in the world, not a hidden resource (ADR-0061's `sampled`).
- The next item, a third-person controller in the engine, will drive speed from the clip or the clip from speed, so a controller needs to read a clip's ground motion and velocity.

## Decision

### The motion is stored in the clip, extracted at import

- **`AnimationClip.root_motion`**: a track of `[x, z, yaw]` keys, the clip's ground motion since its start, `R(t)`. The motion over any stretch is `R(a)⁻¹ · R(b)` (a `GroundMotion`, a turn about +Y then a move along x and z), and `R(end)` is one loop's.
- **Extracted from the skeleton's first root joint** (joint 0, root-first): its x and z translation, and its turn about +Y as the twist of its rotation since the clip's start (unwrapped, so a full turn is 2π), about the point under it. Height, tilt and everything else stay in the pose. Keyed at the union of the joint's translation and rotation keys.
- **The tracks are stored as authored.** The motion is taken out of the root joint at sampling time, only when it's applied (`root'(t) = R(t)⁻¹ · root(t)`), so an animator that doesn't use root motion samples exactly as before.
- **A dedicated ground joint, where the source has one.** The Rocketbox hook now adds a `root` bone at the origin as the pelvis's parent (no weights), keyed with the `MotionExtractionHelper`'s motion, and keys the pelvis relative to it: the import reads the helper's smooth ground track, and the hips' sway and turn stay in the pose. The import reproduces the hook's printed numbers (walk 1.496 m, 1.402 m/s; turns ±90°/180°). A skeleton whose root is the hips (the rat, the fixtures) gives the hips' motion, sway included; that's the source's to fix, as it is in every engine.
- **Format**: a stored clip now starts with `weftclp2` and is `bincode` after it. A clip stored before has no magic (its first four bytes are its duration) and still loads, with `root_motion: None`. Every clip imported from now on has a track, `[0, 0, 0]` keys when it doesn't move.
- **The import reports it**: each of `clips` gains `root_motion: {x, z, turn, distance, speed}` (start to end, in the skeleton's space; `null` without a joint), and the fragment's clip table says `# 1.067 s, moves 1.50 m` or `turns 90°`.

### An `Animator` opts in, and says where the motion goes

`Animator.root_motion` is one of:

- **`"off"`** (the default, not dumped): the clips as authored, the root walking away from the entity. Bit-identical to before.
- **`"transform"`**: every tick the motion moves the entity's `Transform` (`position += rotation · (scale ⊙ Δ)`, `rotation ·= Ry(Δyaw)`), before its followers take it, and the pose stays over the entity. For a character nothing collides (an NPC on a path, a cutscene).
- **`"controller"`**: the motion is left in the entity's **`RootMotion { translation, turn }`** (world translation, the entity's rotation and scale applied, and radians about its up), for a body's controller to move by **on the next tick**, and the pose is **drawn ahead of the entity by it** until then. The body moves before physics on tick N+1 by what the clock covered on tick N, and the pose sampled on tick N is offset by that same motion, so the world pose is exactly the clip's: `E(N)·R(N−1)·R(N−1)⁻¹R(N)·inplace(N) = E(0)·authored(N)`. Feet are planted to the clip's own precision; only what the body doesn't get (a wall, a step) slides.

Either way but `off`, `RootMotion` is written each tick and is the hook for a controller: its velocity is `translation / dt`. `engine_anim::clip_info(resources, animator, name)` gives a clip's `duration` and whole-clip `root_motion` (with `ground_speed()`), for a controller that chooses clips by speed or waits for a start to end. `engine_anim::moved_by(world, body)` gives the motion that moves a body.

### A body is moved by its clips through the character physics

- **`MovedBy { animator }`** on a body names the entity whose `Animator` moves it, as `PosedBy` names one. `FirstPerson` reads it: its move along the ground is that animator's `RootMotion` instead of `velocity · dt`, through the same `move_character_with` call (so it slides along walls, climbs steps and slopes, and is stopped by trunks), with gravity and jumps as ever. `velocity` is still steered by the keys: what the player asks for, which a game reads to choose the clip. `MovedBy` requires `FirstPerson` for now; the third-person controller will read it the same way.
- The animator and the body are separate entities, as the hiker's are: the game places the model at the capsule after physics (and applies `RootMotion.turn` to the model's facing), the animator's `Transform` gives the motion its direction, and the followers take the animator's place.

### Blending, loops, speed and switches

- **Crossfades blend the motion** as they blend the pose: each side's motion over the tick (the outgoing clip advancing at its own time), lerped by the same smoothstep weight, field by field; each side's pose is taken in place before the joints are blended.
- **Loops accumulate**: across a wrap the motion is `R(from)⁻¹ · C^n · R(to)`, `C` the clip's whole motion and `n` the wraps (in closed form, so any `speed` costs the same). A clip that doesn't loop holds at its end and moves nothing more.
- **`speed` scales the motion** with the pose. **Writing `time` never moves anything**: the motion starts from wherever the clock is.
- **`Animator.sync`** (not dumped when false): a change of `clip` starts the new clip at the old one's phase (time over length) instead of at `time`. A walk's stride carries into the run. Phase-matched switching fell out of the clock in a few lines.
- With no asset store nothing is sampled, so a `RootMotion` left from before is removed: nothing moves a body by a stale one.

### Checks

- `root_motion` other than the three: `SCENE_COMPONENT_ERROR` (serde names them); a script's: `SCRIPT_COMPONENT_ERROR`.
- `root_motion` on with a clip (playing or fading) stored before root motion: `ANIMATION_NO_ROOT_MOTION` (`context.entity`), saying to import it again.
- A `MovedBy` naming no animator, or a name two share: `ANIMATION_UNKNOWN_ANIMATOR` (`context.entity`, the body); naming one whose `root_motion` isn't `"controller"`: `ANIMATION_ROOT_MOTION_MODE`. A `MovedBy` without a `FirstPerson`: `SCENE_MISSING_COMPONENT`.
- A clip's track that isn't finite keys at finite, non-decreasing times fails its decode (`ASSET_ENCODE_ERROR`), as a joint track does.

### The hiker

The `Animator` has `root_motion = "controller"` and the capsule `MovedBy` it. `Hiker` picks from the asked speed: from standing `walk_start` (or `run_start`), then the loop, cut, when the start ends (it ends on the loop's first frame); walk ↔ run crossfaded in step (`sync`); letting go, the stop begun **in step**: `walk_stop`'s first 0.55 s are the walk's first half-cycle (within 3.5 cm joint for joint, measured), so from that half it starts at the walk's time, and from the other half it waits for the walk to come round (at most 0.52 s); `run_stop` matches only the run's first 0.05 s. A stop ends on the idle's first frame, cut. Starts and stops play at speed 1; loops at the asked speed over their own. Measured on the trail through start, walk and stop: a planted toe moves at most ~0.43 m/s (the clip as authored rolls its toes at up to ~0.35 m/s) against 1.4 m/s walking, and the stop's last second is still to 0.03 m/s.

## Alternatives considered

- **Derive the motion at runtime from the root joint, storing nothing.** No format change and no re-import. But the extraction rule would be frozen nowhere: changing it would silently change every stored clip, the import couldn't report it, and a source whose motion isn't a joint (a helper node, a curve) would have nowhere to go. A stored track is the content-addressed way: the clip is what the import made.
- **Store the clip in place (the motion taken out of the root track).** Then `off` would have to put it back to play the clip as authored, and every existing scene's pose would change. Storing the tracks as authored keeps `off` bit-identical and costs one transform of one joint when it's on.
- **Extract from the hips when there's no ground joint, with smoothing.** Smoothing is a guess about the source and changes the pose's meaning; a source with a motion track (Rocketbox's helper) should give it, and the hook does. The rule stays "the first root joint", which is what Unreal-style rigs mean.
- **Apply the motion in `animation` before `physics`.** Every scene orders `animation` after `physics` (followers see the moved character); moving it would reorder every game, and a body moved by a separate system would still need the motion first. The one-tick hand-off with the pose drawn ahead is exact and needs no reorder.
- **Predict the tick's motion in the controller** from the animator's state before `animation` runs. It would duplicate the clock, and a game choosing the clip after physics (the hiker does) would make the prediction wrong.
- **Apply it with the pending motion lagging the pose** (the body a tick behind, no offset). Planted at a steady speed, but a start or stop slides by a tick's worth (~2 cm) and a turn pops: the offset costs one matrix.
- **The animator on the capsule's entity.** An `Animator` needs a `MeshRef`, and a prefab places the mesh, not the body; the capsule would need its origin at the feet and a collider offset, and every controller field (eye height, the orbit's pivot) would move. A link by name, like `PosedBy`'s, keeps the body and the character separate, which the third-person controller will want too.
- **A generic system that moves any `MovedBy` body.** It would be a second `move_character` call on a body its controller already moves (`PHYSICS_POSE_CONFLICT`); the motion has to go through the controller's own move.
- **A `sync` on every switch by default.** A start or stop must begin where its own clip begins, not at the loop's phase; it's the game's call, per switch.

## Consequences

- A character can be carried by its clips: starts, stops and loops plant their feet, the turn clips can turn it (M2), and a capsule carried by them still collides and climbs. The hiker's walk and run speeds come from its clips' own motion.
- Re-importing changes every clip's hash (the new format) and, for Rocketbox, the skeleton's and skins' (one more joint). Old clips in a store still load; only root motion needs them re-imported. The alley's rat, the sandbox's rig and the engine-cli fixtures are untouched.
- `RootMotion` is in the dump, so `test` diffs it and a world loaded from a dump moves the same. `root_motion` and `sync` are dumped only when set.
- The character physics delivers about 97.5% of the clips' motion on the trail (rapier's skin and the gravity pull along the ground; the velocity path loses the same), with the odd tick mostly blocked: a one-frame slip of a few centimetres, which root motion makes visible where a speed curve hid it.
- A stop from a walk carries the body on for the clip's 1.39 m (less what was walked in step): a stop is slower to come than the old 12 m/s² brake. That's the clip's look, to judge at M1's play-test.
- No events: the game knows a start or stop ended from `clip_info`'s length and the clock; state machines and events stay hiker M3.

## Revisit when

- The third-person controller lands: `MovedBy` should require it or `FirstPerson`, and it should read `clip_info` to pick clips by speed (or speed by clip) instead of the hiker's own numbers.
- A source's root motion isn't a joint (a curve on a non-joint node, an FBX's motion track): extract the track from it at import.
- A clip needs vertical root motion (a jump, a climb, stairs) or tilt carried by the body.
- The controller's lost motion (the 2.5%, and the odd blocked tick) shows as foot slip at the play-test.
- Turn-in-place from the turn clips (hiker M2), or blends of more than two clips (sync groups, M3): the motion blend generalizes to weights.
