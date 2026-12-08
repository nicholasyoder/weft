# ADR-0080: Live component edits, rebuilt in place

- **Status**: accepted
- **Date**: 2026-12-08
- **Supersedes**: [ADR-0016](0016-audio-playback-baseline.md)'s "`playing` only gates the initial start"; [ADR-0006](0006-scripting-and-hot-reload.md)'s write-back replacing whole components

## Context

Several systems read a component once and never again. The [2026-12-05 review](../reviews/2026-12-05-engine-review.md) (1.1–1.3, 1.15) listed them:

- Physics built a rapier body from an entity's `RigidBody`, `Collider` and `Terrain` the tick it first saw it. A later write to any of them was ignored: a script that made a pickup a sensor did nothing, and a door retyped to kinematic still failed `PHYSICS_BODY_NOT_KINEMATIC` as fixed.
- Bodies were registered inside `physics_step`, so in a body's first tick every system before `physics` (the first-person controller among them) found nothing. `apply_force`, `set_kinematic_translation`, `set_character_rotation`, `move_character*`, `overlapping` and `cast_ray`'s `exclude` answered `false`, `None` or nothing. `FirstPerson` applied a tick of gravity without moving, and a second `move_character` in a tick silently replaced the first.
- Audio started an `AudioSource` once. Changing `playing`, `clip`, `volume` or `looping`, or removing it, did nothing, though the campsite and the alley write `playing = false`.
- A script's returned component replaced the whole component, so `{Transform = {position = ...}}` reset rotation and scale, and nothing checked the result against the registry's `require`: a script could add a `MeshRef` without a `Material`.

The roadmap item asked, for each, whether an edit is applied ("rebuilt") or refused with an error.

## Decision

**Rebuild wherever the engine can do it faithfully; refuse only what it can't; never ignore.** Every field turned out to have a faithful rebuild, so nothing is refused for being changed.

**Physics.** `PhysicsState` keeps what each body was built from (its `RigidBody`, `Collider` and, for a terrain collider, the `Terrain`'s heightmap, size and height range) and compares it with the entity's components at every sync. A difference is checked as a new body would be (`PHYSICS_INVALID_COLLIDER`, `PHYSICS_INVALID_BODY`, a terrain's heightmap loaded) and then applied to the same rapier body and collider in place:

| Field | Rebuilt with |
|---|---|
| `RigidBody.body_type` | `set_body_type`; a body made kinematic is held where it is |
| `linear_damping`, `angular_damping` | `set_linear_damping`, `set_angular_damping` |
| `Collider.shape` (and a terrain's heightmap, size, height range) | `set_shape`; a dynamic body's mass follows |
| `offset`, `friction`, `restitution`, `sensor`, `membership`, `filter` | `set_translation_wrt_parent`, `set_friction`, `set_restitution`, `set_sensor`, `set_collision_groups` |

The handles stay the same, so queries keep resolving the entity. Dynamic bodies touching a changed collider are woken, so a floor turned into a sensor drops what sleeps on it. What stays refused is what was refused at registration: a half-space or terrain on a body that isn't fixed, a terrain collider whose entity lost its `Terrain` or was scaled (`PHYSICS_INVALID_COLLIDER`), a body that lost a component (`PHYSICS_BODY_INCOMPLETE`). The `PHYSICS_COMPONENT_CHANGED` the roadmap anticipated isn't needed.

**Registration before the first tick.** Syncing (evicting the despawned, checking complete bodies, applying changes, registering new bodies) is one function, `engine_physics::physics_sync`. It runs at the start of every tick, before any system, as a tick-start hook: `Scheduler::add_tick_start`, which a scene's scheduler gets through `SystemRegistry::tick_start("physics", physics_sync)` when it lists `physics`. `physics_step` runs it again first, for bodies spawned earlier in the same tick and for sims built in Rust without the hook. A body registered but not yet stepped takes a written `Transform` as its starting pose, whatever its type, so writing a new body's pose in its first tick works as it did when registration came later.

What can still miss is a body spawned during a tick, before `physics`, by an earlier system. Every call that names an entity goes through one `PhysicsState::body(entity)`, and an entity without a body is **`PHYSICS_UNKNOWN_BODY`**. The calls that only make sense on one kind of body say so: `set_kinematic_translation`, `set_character_rotation` and `move_character*` on a body that isn't `kinematic_position_based` are `PHYSICS_BODY_NOT_KINEMATIC`, and `apply_force` on one that isn't dynamic **`PHYSICS_BODY_NOT_DYNAMIC`** (rapier ignored both). A second translation target (or a second rotation target) for one body in a tick is `PHYSICS_POSE_CONFLICT`. These methods return `Result`; the first-person controller and the script host pass the error on, the controller with the entity's scene name. `engine.raycast` excludes the calling entity only if it is a body, as before; `engine.overlapping` and `engine.raycast` with no physics in the scene are script errors.

**Audio.** A started source remembers its clip, whether it's placed, and the volume it plays at (its `volume` times the `[audio]` groups). Every tick, `audio_step` compares:

- `playing = false`, or the `AudioSource` removed: the voice stops and is forgotten, and `AudioHeard` goes. Setting `playing` back starts it again from the beginning. It's a stop, not a pause.
- `clip` changed, or `AudioSpatial` added or removed: the voice stops and the new one starts from the beginning (a placed voice plays a mono mixdown of the clip, so it can't be switched in place).
- `volume`, or `[audio]` `master`/`music`, changed: the playing voice's volume changes, ramped over the tick in `mix` as in `play`.
- `looping` changed: the playing voice's loop is turned on or off, so turning it off lets the current pass finish.

A non-looping source that has finished stays finished while nothing changes, in every command: batch commands don't decode clips and can't know when one ends. To play it again, set `playing = false` for a tick and back.

**Script write-back merges.** A component a script returns is merged over the entity's current one a field at a time, the rule a prefab instance's overrides already follow ([ADR-0035](0035-load-time-prefabs.md)): each returned field replaces that field whole, the others keep their values, and a component the entity lacks is added as returned. A component whose dump isn't what its loader reads is replaced whole instead, declared with `ComponentRegistry::written_whole` (`Scatter`, which dumps a summary). The entity's resulting set of components is then checked against `require` and `exclude` before anything is written: **`SCRIPT_MISSING_COMPONENT`** and **`SCRIPT_COMPONENT_CONFLICT`**, which name the component and what it lacks or conflicts with.

## Alternatives considered

- **Refuse every edit after the first tick (`PHYSICS_COMPONENT_CHANGED`).** Simple and honest, but it makes the obvious gameplay (a door unlocked into a kinematic body, a pickup turned into a sensor, a lamp's hum switched off) impossible without despawning and respawning, which loses identity and costs the same rebuild. Rapier has an in-place setter for every field, so there was nothing to refuse.
- **Rebuild by removing the body and inserting a new one.** One code path for registration and change, but new handles, lost contacts and lost velocity, and a body that moved one step's worth of solver state. The setters keep all three.
- **Pausing a source on `playing = false`.** Kira can pause; the mixdown would need to. A stop that restarts from the beginning is what both games want (a fire's crackle, a lamp's buzz), and one rule is easier to state for `mix` and `play` alike. Revisit with a real need to resume mid-clip.
- **Restarting a source on any change.** Simpler, but a script fading music by its `volume` would restart it every tick.
- **Deep-merging script results.** Merging nested tables would mix a returned `shape = {kind = "sphere", radius = 1}` with the old box's `half_extents`. One level matches prefab overrides, and a nested value is replaced whole.
- **Registering bodies lazily from the calls themselves.** They'd need the world and the asset store, and the queries would still miss every body not yet named. A hook that runs before every system covers all of them in one place.

## Consequences

- In the games, the first-person body moves in its first tick instead of only falling. A standing player now rests 0.1 mm lower after the first ticks, and on the trail's slope a few micrometres along it (the campsite, the alley, the trail and the `first_person` fixture: the player's and camera's height, and in the alley what the camera hears), and every other fixture scene's dump is byte-identical. The alley test that pushes the player into a round bin was already within 0.4 mm of its 4 cm tolerance after 120 ticks of sliding round it; it now stops at 80 ticks, after arriving, with 4.5 cm.
- The campsite's fire and the alley's lamps only switch their sounds on, which already worked; switching one off now works too.
- `PhysicsState`'s entity methods return `Result<_, PhysicsError>`: `apply_force` and `set_kinematic_translation` (were `bool`), `set_character_rotation` (was `()`), `move_character*` (were `Option`), `overlapping` (was `Vec`) and `cast_ray` (was `Option<RaycastHit>`, now `Result<Option<_>, _>`).
- A sync runs twice a tick: one query over the bodies, comparing two small structs each, and a count of the entities with a `RigidBody` or `Collider` against the complete ones (the id-ordered walk for `PHYSICS_BODY_INCOMPLETE` only runs when they differ). On the trail's 2,130 bodies a release tick went from 0.347 to 0.369 ms. A first version that sorted and looked up every body went to 0.87 ms.
- A script that relied on a write resetting the fields it left out now keeps them. None in the repository did.
- A game's own component whose dump its loader can't read back has to be declared `written_whole`, or a script writing part of it fails to deserialize.

## Revisit when

- A game needs an `AudioSource` to resume where it paused.
- A system needs to call the physics API on a body spawned earlier in the same tick: register on spawn through a command buffer, rather than at the next sync.
- A component's rebuild can't be faithful (joints, say, or a collider that depends on a mesh): that's where `PHYSICS_COMPONENT_CHANGED` would come in.
