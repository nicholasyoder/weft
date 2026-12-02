# ADR-0034: Translation-only collider offsets and an upright cylinder shape

- **Status**: accepted
- **Date**: 2026-12-01

## Context

A `Collider` was always centered on its entity's origin, and its shapes were `box`, `sphere` and `capsule` ([ADR-0018](0018-physics-gameplay-substrate.md)). That was fine for the sandbox's hand-placed primitives, but not for scanned props (campsite pain point P7):

- Poly Haven scans have their origin at the base. The bench, the crate, the barrel and the rocks all sit on `y = 0`, so a box collider centered on the origin was half underground, and the barrel's box had to be twice the barrel's height to stick out of the ground at all.
- The barrel and the fire pit are round. Boxes have corners where the mesh has none, so the player caught on air at the corners and could cut into the curve between them.
- Even the ground's collider was centered on the visible plane, so its top was 10 cm above it, and the player walked on air.

The fix has to be authorable in the scene text format, show up in `inspect`, keep existing scenes and goldens byte-identical, and fail loudly on bad values.

## Decision

**`Collider.offset: [f32; 3]`, default `[0, 0, 0]`: a translation from the entity's origin to the shape's center.**

```toml
[entity.components.Collider]
shape = { kind = "cylinder", half_height = 0.44, radius = 0.28 }
offset = [0.0, 0.44, 0.0]   # a base-origin barrel: lift the shape by its half-height
```

- It's in the entity's local frame: it turns with `Transform.rotation`. Like the shape's dimensions, it ignores `Transform.scale`, so everything in a `Collider` is in meters. Physics has never read `scale`, and making the offset alone scale-aware would make the table mean two different things.
- It maps to rapier's collider-relative pose (`ColliderBuilder::translation`, on the collider rather than the body), so the body, and with it the entity's `Transform`, stays at the origin. Nothing that reads `Transform` changes.
- `PhysicsState::move_character` now sweeps the character's shape from the collider's pose (body pose ∘ offset), not the body's. Without that, a character whose origin is at its feet would have its capsule swept from the feet, half inside the floor. The resulting translation is applied to the body unchanged. With a zero offset the two poses are identical, so existing characters behave exactly as before.
- The dump always includes `offset`, even when it's zero, so an agent reading `inspect` sees the field exists.

**`ColliderShape::Cylinder { half_height, radius }`, upright (Y axis).** It's rapier's `ColliderBuilder::cylinder`, with the same field names as `capsule`. No axis field, like the other shapes: a cylinder on its side is an entity rotation.

**Validation, in two places, with no silent fixes:**

- At scene load, `Collider` deserializes through a checked mirror struct (`try_from`). Shape dimensions must be finite and positive (a capsule's `half_height` may be `0`, which is a sphere), `offset` finite, and `friction`/`restitution` finite and non-negative. Unknown keys are denied on both `Collider` and the shape, so `ofset` or `raduis` fails instead of being ignored. All of these are `SCENE_COMPONENT_ERROR`, with `context.entity` and `context.component`, and a message naming the field and the value.
- At registration, `physics_step` runs the same `Collider::validate` on every new collider before it registers any, and fails the tick with the new `PHYSICS_INVALID_COLLIDER` (`engine_physics::PhysicsError`). That covers colliders built in Rust, which never pass through serde. Rapier would otherwise accept a negative radius or a NaN offset and misbehave quietly.

## Alternatives considered

- **A rotation offset as well (a full collider-relative pose).** It would allow a collider tilted relative to its mesh, such as a log lying along X under an unrotated entity. Nothing in the campsite needs it: every prop is upright, and a lying cylinder can be an entity rotated as a whole. A rotation field also asks for a choice of spelling (quaternion like `Transform`, or Euler degrees) that's easier to make with a real case in hand. It can be added later as an optional `rotation` key without breaking any scene. Rejected for now.
- **A scale-aware offset (multiplied by `Transform.scale`).** Tempting for scaled rocks, where the mesh bounds are in unscaled units. But the shape's dimensions aren't scaled either, and changing that would move every existing collider. One rule for the whole table (meters, unscaled) is easier to reason about. The campsite's rock colliders are written in scaled meters.
- **Several shapes per collider (a compound).** It's the general answer to multi-part props (the crate's body and lid), but nothing needs more than one shape yet, and the offset is the piece a compound would be built from anyway.
- **Convex hulls or trimeshes from the mesh.** The real fit for rocks. It needs mesh data in physics, which doesn't read the asset store today. That's the "mesh/convex-hull colliders" item already in the gameplay backlog.
- **Validating only in `physics_step`.** The ADR-0028 approach for materials. Here the check is cheap and the type is owned by the crate, so scene load fails early, with the entity's scene name in `context`, before any tick runs. The registration check stays for programmatic worlds.
- **Clamping bad values (a zero radius to a minimum).** A silent fix is a silent no-op by another name.

## Consequences

- The campsite's props stand on the ground: the ground's collider top is the visible plane, the bench, crate and rocks are offset up by their half-heights, and the barrel and fire pit are cylinders. All sizes come from the meshes' bounds. The player now stands 10 cm lower than before (on the plane, not above it), so the eye height matches the scene's authored camera position.
- A player walking straight at the round fire pit slides around it, where the box stopped it dead. That's the controller's wall sliding on a curved surface, and it's what round things should do.
- `Collider` now denies unknown keys, so a scene with a misspelled or newer-engine collider key fails loudly. Every scene in the repo already used only known keys.
- Rust code that builds a `Collider` literal needs the new field. `Collider::new(shape)` gives the scene-file defaults, so callers can stop spelling every field.
- Sizing colliders still means knowing each mesh's bounds, and nothing in the engine reports them (campsite P19).

## Revisit when

- A collider has to be tilted relative to its entity: add an optional `rotation`.
- A prop needs more than one shape, or rocks need to fit better than a box: compounds, then convex hulls (gameplay backlog).
- A game wants colliders that follow `Transform.scale`, for example to place one rock at many sizes. That's a natural fit with prefabs.
