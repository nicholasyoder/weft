# ADR-0090: A third-person controller and camera beside the first-person one, with shape-casts

- **Status**: accepted
- **Date**: 2026-12-30

## Context

The engine had one controller, first person (ADR-0046). Every third-person game wrote its own: the sandbox had `player_control`, `camera_follow` and `camera_look` (~600 lines), and the hiker had `Hiker` and `OrbitCamera` built around a `FirstPerson` capsule (~550 lines). The hiker's M0 pain points came from that second copy and from what physics couldn't do:

- Shift ran only while W was held, since `FirstPerson` jogs only moving forward (P14).
- `velocity` was the push, not what got through, so walking into a trunk played the walk on the spot (P14).
- The camera was kept out of things by one ray (P11). A thin ray misses a trunk the near plane still clips, and there was no sweep in physics or Lua.
- The pull-in and let-out were instant (P18).
- A body placed a centimetre over the ground spent its first tick airborne (P19).

The gait choice (idle, walk, run, their starts and stops, by name, handed over when a clip ends) was also the hiker's own, though nothing in it is particular to the hiker.

## Decision

**Shape-casts in physics and Lua.**
- `PhysicsState::cast_shape(shape, origin, rotation, direction, max_distance, exclude)` sweeps a `CastShape` (`{kind = "sphere", radius}` or `{kind = "capsule", half_height, radius}`, upright along +Y before `rotation`). It returns the first `ShapeHit { entity, distance, point, normal }`: the distance travelled, and the contact point and normal on what it hit, in world space.
- Like `cast_ray`, it skips sensors and the `exclude` body. A shape that starts touching something hits it at distance 0.
- A bad query is the new `PHYSICS_INVALID_QUERY`: a non-positive or non-finite radius, a negative half-height, a non-finite origin, a zero or non-finite rotation or direction, or a negative or NaN distance. An unknown `exclude` is `PHYSICS_UNKNOWN_BODY`.
- Lua's `engine.shape_cast(shape, origin, direction, max_distance)` returns `{id, distance, point, normal}` or nil, with the capsule upright and the caller's own body excluded.

**Queries see a body from its first tick.** A body registered at the start of a tick is now put in the broad phase at once (`BroadPhaseBvh::set_aabb`). So is a collider whose shape or offset changed. Before this, a query couldn't see either until the next physics step. This is what P19's probe needs: a floor loaded with the scene is found on tick 0.

**The controllers share their input and steering** (`engine-controller/src/common.rs`).
- One `Controls::read(Input)` serves both controllers: the mouse, arrow turn, WASD, Shift, Space and the scroll.
- One `steer` handles acceleration, deceleration and air.
- One `ground_under` probe sweeps the body's own shape 7 cm down and counts a surface within 45° of level. Either controller uses it, before steering, when it isn't grounded and isn't rising. A body placed just over the ground stands from its first tick (P19).

**`ThirdPerson`** goes on a kinematic capsule. The `third_person` system runs before `physics`.
- It reads the look and zoom for every `ThirdPersonCamera`. WASD then asks to go relative to the yaw of the lowest-id camera.
- Shift runs in any direction (P14).
- The facing turns toward the asked direction at `turn_rate`, and takes the clip's own `RootMotion.turn` under `root_motion = "controller"`.
- It moves through the same character physics as `FirstPerson`: `step_height`, slopes, jumps and gravity.
- With a `MovedBy`, the clips carry it (ADR-0088). Without one, it moves at its steered speed.
- `velocity` is what got through (the translation over dt), so a wall leaves it at zero (P14).
- It carries an optional `model`, an entity named like `PosedBy`'s. The model is placed at the body plus `model_offset` and turned to face the body's way. `model_forward` is `"+z"` (glTF's forward) or `"-z"`.
- A name that matches no entity, or names the body itself, is `CONTROLLER_UNKNOWN_MODEL`.

**`Locomotion`** goes on the entity with the `Animator`. It is the gait choice, moved into the engine.
- It names the idle, walk and run clips (those names by default), plus optional starts and stops. The `*_stop_in_step` windows let a stop begin at the loop's own time.
- It has three fades: `fade` 0.25 s, `step_fade` 0.1 s, and `handover_fade` 0, which cuts.
- The body's system picks the clip each tick from what is asked: stand, walk, run, or blocked.
  - A start or stop plays once and hands over when it ends, measured by `clip_info`'s duration.
  - Walk ↔ run switch in step (`sync`).
  - Loops play at the asked speed over the gait's, clamped to 0.5–1.25 for the walk and 0.7–1.25 for the run.
- "Blocked" is a short probe: the body's shape is lifted over the ground's bumps (or by `step_height`) and swept 12 cm along the asked direction. Steep geometry within ~37° of head-on counts, and the gait goes to the idle rather than treading into the wall (P14).
- A clip name that isn't in the `Animator`'s set is `ANIMATION_UNKNOWN_CLIP`.

**`ThirdPersonCamera`** goes on the `Camera`.
- Yaw and pitch turn with the mouse and the arrows, and pitch is clamped to `min_pitch`..`max_pitch`.
- The wheel zooms `distance` by `zoom_per_line` a line, within `min_distance`..`max_distance`.
- `third_person_camera` runs after `physics`. It eases the shown distance toward the asked one (`zoom_time`). It sweeps a sphere of `radius` from the pivot (`pivot` metres over the body) along the boom (`shoulder` to the right, back by the distance), excluding the body.
- When the boom is blocked, the camera is pulled in at once and let back out eased over `let_out` (P18, P11).
- Easing is exponential with the given time constant and snaps when within 10⁻⁴, so a still camera comes to rest exactly and writes nothing.
- Look and zoom state live on the component, so they are in the world dump.

**Registration.**
- `ThirdPerson` needs `Transform`, `RigidBody` and `Collider`, and excludes `FirstPerson`.
- `ThirdPersonCamera` needs `Transform` and `Camera`, and excludes `FirstPersonCamera`.
- `Locomotion` needs `Animator`.
- `Scatter` excludes both new components.
- `MovedBy` now needs `FirstPerson|ThirdPerson`. `ComponentRegistry::require` gains alternatives: a need written `"A|B"` is met by either.

The sandbox's three systems and the hiker's two are deleted, and both games run on these components.

## Alternatives considered

- **Generalize `FirstPerson`** with a mode flag. Its yaw is the view's and its jog is forward-only. Third person moves relative to another entity's view and faces its travel, so most fields would mean different things in each mode. Two components with shared helpers keep each one's doc truthful.
- **Leave the gait choice to games.** Every character game needs the same idle/walk/run with starts and stops, and the hiker's copy was already generic apart from its clip names. Clips by name (ADR-0087) made it data.
- **A ray plus a near-plane margin for the camera.** It still misses thin trunks beside the ray. A sphere the size of the near plane's corners is what actually keeps the view out.
- **Ease the pull-in too.** An eased pull-in lets the camera sit inside a trunk for frames. Snapping in and easing out is the usual compromise, and is what P18 asks for.
- **Fix P19 by starting `grounded = true`.** That's wrong for a body placed in the air. The probe answers the question with the body's own shape.

## Consequences

- Third-person games get a controller, a gait and a camera from scene data. The hiker's game crate is now just the trail's registry.
- The camera reads the scroll and mouse in `third_person`, the one system that reads input for both. Input in recordings (next) only has to supply `Input` per tick.
- The broad-phase change makes a body's first tick see its floor. The root-motion test that measured a start's travel now loses ~7% to the capsule beginning inside its skin, and its tolerance moved from 0.94 to 0.92.
- New codes: `PHYSICS_INVALID_QUERY` and `CONTROLLER_UNKNOWN_MODEL`.
- Feel values (turn rate, let-out time, zoom time, probe reach and angle, fades) are defaults judged only in play.

## Revisit when

- A game wants strafing (facing the camera rather than the travel) or a lock-on camera. That would be a `ThirdPerson` facing mode.
- Turn-in-place clips (hiker M2) need the gait to choose turns. `Locomotion` gains turn clips then.
- The blocked probe misjudges real geometry in play, for example stopping on a low rock that the step should take.
- A camera collides with something a sphere sweep can't resolve, such as a thin wall between the pivot and the body.
