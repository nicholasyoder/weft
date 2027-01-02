# ADR-0094: Corner-safe step-up and `CharacterSettings` on the body

- **Status**: accepted
- **Date**: 2026-12-30
- **Amended by**: [ADR-0131](0131-stairs-as-steep-as-people-build-and-terrain-rays-without-cracks.md) (the landing check, and `min_step_width`)

## Context

Two follow-ups from [ADR-0036](0036-character-settings-and-half-space-ground.md) (*campsite P24*, Hiker M2 blocker 3):

1. **Rapier's autostep fails at box corners.** `rapier3d 0.35`'s `KinematicCharacterController::handle_stairs` checks horizontal clearance only at `+max_height`, probes downward `min_width` ahead (skipping its steep-ramp guard whenever downward gravity makes `up · slope_translation < 0`), and then teleports the shape by `step + horizontal_nudge` without sweeping at the stepped height. A capsule jogging past a box's vertical corner (or a rotated 28.9 cm stone under a 25 cm step height) gets lifted up to ~11 cm and pushed into the box. Because of this, `campsite` had to leave stepping off, while `trail` and `hiker` lived with the corner lift.
2. **Character physics tuning was per-call and duplicated.** ADR-0036 kept `CharacterSettings` per-call on `PhysicsState::move_character_with` until a second controller existed. With both `FirstPerson` (ADR-0046) and `ThirdPerson` (ADR-0090) now built into the engine, each duplicated `step_height` on its own component while `max_slope_climb` and `min_slope_slide` were unreachable from scene files.

## Decision

### 1. Corner-safe step-up pass in `engine-physics`

Disable rapier's built-in `autostep` (`autostep: None`) and run a swept step-up pass (`try_step_up`) in `crates/engine-physics/src/character.rs` only when `settings.step_height > 0`, the character asks for a horizontal move (not rising in a jump), and rapier's plain move both hit an opposing steep surface (`normal1` steeper than `max_slope_climb`) and lost horizontal progress (so walking smoothly up a walkable slope never pays for step-up casts or bypasses slope projection):

1. **Lift**: sweep `shape` straight up by at most `step_height`.
2. **Slide**: move horizontally (`desired_horiz`) from the lifted pose using rapier's controller with `autostep: None`, `snap_to_ground: None`, and `max_slope_climb_angle: 0.0` (so a rounded capsule bottom cannot climb further onto an obstacle taller than `step_height`). Reject immediately unless horizontal progress along `desired_horiz` strictly exceeds the plain move — tall walls and tall box corners stop identically at the lifted pose and exit here with zero lift and zero penetration.
3. **Settle**: sweep `shape` straight down onto the surface below the shifted pose. Reject if the final pose overlaps any collider (`intersect_shape`), if net vertical rise exceeds `step_height`, or if the world contact height (`witness1.y - start_bottom`) exceeds `step_height` (catching a rounded capsule bottom touching the upper corner of a 28.9 cm stone under a 25 cm step even when the body centre has only risen partway).
4. **Verify walkable landing**: whenever the body rises or lands on a steep edge (`angle > max_slope_climb`), probe ahead from the lifted pose by `horizontal_radius + skin` and require unobstructed horizontal passage plus a walkable landing surface (`angle <= max_slope_climb`, height `<= step_height`). Real stairs, ledges, and narrow roots pass cleanly and smoothly arc up onto the ledge; tall corners and over-height stones are rejected.

### 2. `CharacterSettings` as a scene-authorable body component

`engine_physics::CharacterSettings` becomes a built-in ECS component stored on the character's kinematic body entity alongside `RigidBody` and `Collider`:

```toml
[entity.components.CharacterSettings]
step_height = 0.25         # metres; 0.0 (default) disables step-up
max_slope_climb = 0.7854   # radians in [0, π/2); default π/4 (45°)
min_slope_slide = 0.7854   # radians in [0, π/2); default π/4 (45°)
```

- **`step_height` is `f32` (`0.0` = off)** rather than `Option<f32>`, so TOML prefab overrides and Lua scripts can explicitly disable stepping (TOML has no `null`).
- **Validation**: `step_height` finite and `>= 0.0`; `max_slope_climb` and `min_slope_slide` finite and in `[0, π/2)` (strictly below `π/2` so `cos(min_slope_slide)` in `rests_on_ground` never divides by zero). Unknown keys are denied (`SCENE_COMPONENT_ERROR` / `SCRIPT_COMPONENT_ERROR`).
- **Sync and errors**: `PhysicsState::sync` (running at `physics_sync` before controllers and again at `physics_step`) validates and caches `CharacterSettings` per body without rebuilding the rapier rigid body or collider, so live edits take effect on the next tick. Missing `RigidBody`/`Collider`/`Transform` is `SCENE_MISSING_COMPONENT` at load (and `PHYSICS_BODY_INCOMPLETE` in Rust); placing `CharacterSettings` on a `fixed` or `dynamic` body is `PHYSICS_BODY_NOT_KINEMATIC`; invalid Rust-built settings are `PHYSICS_INVALID_CHARACTER`. `PosedBy` and `Scatter` exclude `CharacterSettings`.
- **Single move API**: `PhysicsState::move_character_with` is retired. `PhysicsState::move_character(entity, desired)` reads the body's synced `CharacterSettings` (defaulting to `CharacterSettings::default()` when absent). `PhysicsState::character_settings(entity)` exposes the effective settings to systems (used by `ThirdPerson`'s `way_blocked` probe lift).
- **Controllers simplified**: `FirstPerson` and `ThirdPerson` drop their duplicated `step_height` fields; `games/trail/scenes/trail.toml` and `games/hiker/scenes/hiker.toml` move `step_height = 0.25` onto `[entity.components.CharacterSettings]`.

## Alternatives considered

- **Wait for or fork rapier's `handle_stairs`.** Forking rapier adds maintenance overhead across upgrades; `try_step_up` is ~150 lines of ordinary public `QueryPipeline` casts on top of rapier's `autostep: None` path and gives full control over landing-height and walkable-normal checks.
- **Keep `step_height` on `FirstPerson`/`ThirdPerson` as a fallback alongside `CharacterSettings`.** Two sources of truth for one physics knob would invite silent divergence and extra conflict rules. Moving it cleanly to the body matches ADR-0036's revisit plan.
- **Default `step_height` to `0.25` globally.** Changing `CharacterSettings::default()` would silently alter scenes (like `sandbox` or `alley`) that expect low blocks to obstruct unless opted in. Keeping `0.0` as the default preserves backwards compatibility while scenes that want stepping declare `[entity.components.CharacterSettings] step_height = 0.25`.

## Consequences

- `campsite`'s `no_prop_can_be_walked_through_or_stepped_onto` now runs both with `step_height = 0` and with `step_height = 0.25` across all eight props (including rotated boulders and the 28.9 cm stone) with zero corner lift and zero penetration (*campsite P24* closed).
- Stairs, ledges, and narrow roots within `step_height` climb smoothly; tall corners and over-height stones block cleanly.
- `max_slope_climb` and `min_slope_slide` are now scene-authorable and live-editable on any kinematic character body, not just Rust-only.
- New error code: `PHYSICS_INVALID_CHARACTER`.

## Revisit when

- A game wants dynamic-body stepping (`include_dynamic_bodies`), configurable step minimum width, or custom `snap_to_ground` distance: add optional fields with defaults on `CharacterSettings`.
- A character needs to step up onto moving kinematic platforms whose vertical motion matters during the step pass.
