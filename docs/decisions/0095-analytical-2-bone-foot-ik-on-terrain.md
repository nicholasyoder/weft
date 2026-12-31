# ADR-0095: Analytical 2-bone foot IK on terrain

- **Status**: accepted
- **Date**: 2026-12-31

## Context

On the trail's steepest ~28% slope (*hiker P5*, Hiker M2 blocker 1), a character playing flat-ground locomotion clips over a ~0.7 m stride sinks its uphill foot ~10 cm into the hillside and floats its downhill foot ~13.5 cm above the ground; the kinematic capsule's rounded bottom also holds the character ~1 cm high on a slope.

We need foot placement on terrain that:

1. Runs deterministically in headless simulation (`run`, `test`, `replay`, `render --recording`) as well as live `play`, with zero extra system wiring beyond `"physics"` + `"animation"`.
2. Lowers the pelvis smoothly to keep neither leg over-extended, propagates the lowered torso/head pose to `PosedBy` followers (`hiker/head`, `hiker/hair`) on the same tick, and settles to bit-identical `JointPalette` values when standing still (preserving ADR-0092 shadow caching).
3. Does not alter `Skeleton`'s serialized asset format (which stores joint hierarchy and inverse-bind matrices without string names), keeping all existing content-addressed skeleton hashes unchanged.

## Decision

### 1. Built-in `FootIk` component on the `Animator` entity

Add `engine_anim::FootIk` (with `FootIkLeg`), scene-authorable on the entity carrying `Animator` and `Transform` (registered in `engine-cli::registry` with `require("FootIk", &["Animator", "Transform"])` and excluded by `PosedBy` and `Scatter`):

```toml
[prefab.hiker.part.components.FootIk]
pelvis = 1
legs = [
  { hip = 3, knee = 6, ankle = 9, toe = 12 },
  { hip = 4, knee = 7, ankle = 10, toe = 13 },
]

# On the instance, exclude the carrying controller's physics capsule:
[entity.parts.body.components.FootIk]
body = "player"
```

- **Joint indices (`pelvis`, `legs[i].{hip, knee, ankle, toe?}`)**: explicit indices in the skeleton's root-first joint order, supporting 1–8 legs (bipeds, quadrupeds) and optional `toe` joints. Validated at runtime against the skeleton (`ANIMATION_INVALID_FOOT_IK`): every index in bounds, `pelvis` an ancestor of every `hip`, `parent(knee) == hip`, `parent(ankle) == knee`, `parent(toe) == ankle`, and distinct ankles.
- **Defaults**: `max_lift = 0.35`, `max_drop = 0.35`, `probe_up = 0.6`, `probe_radius = 0.03`, `max_foot_angle = π/4`, `pelvis_smooth = 0.06`. `pelvis_offset: Option<f32>` is system-written state (serialized in dumps so snapshots and `engine test` diff it).
- **`body: Option<String>`**: optional entity name (as `inspect` names it) whose physics body is excluded from ground probes (`ANIMATION_UNKNOWN_BODY` if missing, ambiguous, or lacking a body). When omitted, excludes the entity itself if it has a body.

### 2. Evaluation inside `animation_step`

`engine-anim` gains a read-only dependency on `engine-physics` (`PhysicsState`). Inside `animation_step`, after sampling model-space joint matrices (and applying `RootMotionMode::Transform`, if active) and **before** multiplying by `inverse_bind_matrix` and propagating to `PosedBy` followers:

1. **Three-point footprint ground probes**: for each leg, sweep a small sphere (`CastShape::Sphere { radius: probe_radius }`, excluding sensors and the character's own body) straight down from `origin.y + probe_up` at the ankle XZ. Sphere casts avoid zero-width heightfield triangle-edge seams; evaluating the hit tangent plane `(hit.point, hit.normal)` at the probe XZ gives exact ground height. When `toe` is present, probe under the toe and one lateral point 6 cm (half a shoe width) beside the foot midpoint to build a C0-continuous 3-point footprint plane `(g_ankle, g_toe, g_side)` — bridging heightfield ridges cleanly without single-tick lateral or pitch normal pops across triangle edges. Reject hits that started in penetration (overhangs) or nearly vertical walls (`normal.y <= 0.1`), and ignore feet hanging past `max_drop + 0.25 m` (cliff edges).
2. **Airborne detection**: if no leg hits ground or every leg's ground hit is more than `0.15 m` below `origin.y` (jumping/falling), target `pelvis_offset = 0.0` and relax smoothly back to the animated pose without coupling to controller components.
3. **Slope-compensated ankle target & pelvis lowering**: for each grounded leg, compute `delta_y = (g_ankle.y - origin.y) + anim_ankle_h * (1 / cos(tilt) - 1) * w_plant`, where `w_plant` fades smoothly from `1.0` to `0.0` across `[4 cm, 14 cm]` sole lift above rest. On any planar slope, the `1 / cos(tilt)` term places both the tilted heel and toe at their exact flat-ground clearances. Target `pelvis_offset` is `min(0, min_i(delta_y_i))`, smoothed via `ease(..., pelvis_smooth, dt)` (snapping within `1e-4` for bit-identical standing poses and initialized on tick 0 so `--ticks 1` renders settle immediately), and capped by the exact reach ceiling so smoothing lag never leaves a grounded downhill leg stretched past `0.999 * (L1 + L2)`. Translate `pelvis` and all its descendants by `pelvis_offset`.
4. **Analytical 2-bone leg IK + ankle alignment**: for each grounded leg (skipping flat-ground no-ops for bit-identity), solve `hip -> knee -> ankle` in model space using the law of cosines in the plane of `(hip -> target_ankle, knee_pole)` — preserving the animation's natural knee bend direction (falling back to the rest-pose knee bend rotated into the hip frame when straight, so knees never flip). Apply rigid model-space subtree rotations at `hip` and `knee`, then restore the ankle's animated orientation tilted by `slerp(IDENTITY, q_slope, w_plant)` and propagate to `toe` and any child joints.

## Alternatives considered

- **Separate `"foot_ik"` system after `"animation"`.** Would require every scene to add a fifth system entry, decode/reconstruct model-space poses from already-inverse-bind-multiplied `JointPalette` matrices, and re-run `PosedBy` propagation afterward. Running inside `animation_step` right before `with_inverse_binds` and `follow` is simpler, zero-overhead, and keeps `PosedBy` parts in exact lockstep.
- **Single midpoint raycast per foot.** Thin rays can slip through exact heightfield grid lines, and a single triangle normal at a convex trail ridge (e.g. a 28.8°→2.3° crease) over-tilts the shoe and lifts the toe ~4.2 cm off the crest. Sphere-cast + ankle-to-toe secant probing eliminates both artifacts.
- **Adding joint names to `Skeleton` binary format.** Would change every existing skeleton's content hash (`hiker`, `alley` rat). Explicit joint indices keep all existing assets compatible and validate strictly against the skeleton's parent links.

## Consequences

- On the trail's steepest +27.3% stretch (`seg 71->72`), planted toe sink drops from **-9.99 cm to -0.01 cm**, worst downhill planted toe float drops from **+13.53 cm to +2.79 cm** across sharp heightfield ridge creases (and **< 0.5 mm** on a planar 28% slope), and pelvis drops cleanly (`~-17 cm`) with `hiker/head` and `hiker/hair` following in lockstep.
- Standing on flat ground or slopes settles to bit-identical `JointPalette` outputs tick to tick.
- New error codes: `ANIMATION_INVALID_FOOT_IK`, `ANIMATION_UNKNOWN_BODY`.

## Revisit when

- `Skeleton` grows optional joint names (e.g. for joint attachments, *hiker P6*, M3): allow naming joints alongside indices if desired, keeping indices supported.
- Dynamic locomotion wants foot-locking (pinning planted foot XZ across turns, *hiker P21*) or toe-roll bend joints beyond the ankle.
