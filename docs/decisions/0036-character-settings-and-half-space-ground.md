# ADR-0036: Per-call character-controller settings and a half-space collider

- **Status**: accepted
- **Date**: 2026-12-02

## Context

Campsite M2 ("feels right to walk") tuned the first-person controller at real scale: 1.4 m/s walking, 3.5 m/s jogging, 9.81 m/s² gravity, a 0.4 m jump. Testing those numbers headlessly turned up two engine gaps:

- **No controller tuning.** `PhysicsState::move_character` ran rapier's `KinematicCharacterController::default()`: no autostep, 45° slope limits, no way to change them. A game that wants to step onto a log or a kerb without jumping couldn't ask for it. The gameplay backlog already listed "scene-authorable character-controller tuning".
- **The ground made the player bob (campsite P23).** The campsite's ground collider was a box 400 m across, so it reached the plane's visible edge. A capsule walking on it rose and fell by up to 2.4 cm and lost speed for a tick every second or so. A half-space ground, measured the same way, held the capsule's height within 0.1 mm and never lost a tick. The cause is precision: the controller's shape casts run GJK against the box's support points, which are hundreds of metres from the contact, and the error grows with the box. A 40 m box was much better but not clean, and a smaller box leaves the player able to walk off the world's edge. A 2 cm bob at eye height moves the ground a pixel or two near the feet at 720p, and shows as a shimmer while walking.

## Decision

**`PhysicsState::move_character_with(entity, desired, &CharacterSettings)`**, with `move_character` now meaning `move_character_with(.., &CharacterSettings::default())`.

```rust
pub struct CharacterSettings {
    pub step_height: Option<f32>, // metres; None = no autostep (default)
    pub max_slope_climb: f32,     // radians; default π/4
    pub min_slope_slide: f32,     // radians; default π/4
}
```

- It's in engine terms (metres, radians), not rapier's `CharacterLength`, and its `Default` is exactly rapier's default controller, so every existing caller behaves as before (a unit test pins this).
- `step_height` becomes rapier's `CharacterAutostep { max_height: Absolute(h), ..default }`.
- It's per call, not stored on the body, because the caller (a game system) already owns the character's tuning, and the campsite keeps it on its `FirstPerson` component. That is also the scene-authorable path, since the game's own component is scene-authored. An engine-owned "character" component can come when a second game wants the same fields.

**`ColliderShape::HalfSpace {}`** (`shape = { kind = "half_space" }`): everything below the entity's local XZ plane, with the entity's +Y as its outward normal. The plane passes through the collider's position, so `offset` and `Transform.rotation` place and tilt it like any other shape. It maps to rapier's `SharedShape::halfspace`.

- It has no dimensions, so there's nothing to validate at scene load beyond unknown keys.
- It's infinite, so it only fits a `Fixed` body. `physics_step` rejects one on a dynamic or kinematic body with `PHYSICS_INVALID_COLLIDER` on the first tick, before registering anything, the same path ADR-0034's Rust-side validation takes. Scene loading can't check it, because a `Collider` is parsed without its entity's `RigidBody`.
- `ColliderShape::is_infinite()` lets code that measures shapes (bounds, footprints) skip it.

**The campsite uses the half-space and turns stepping off.** Its ground is now `kind = "half_space"`, and the walking tests pin the smoothness (`a_character_walks_smoothly_on_a_half_space` in engine-physics, exact 1.4 and 3.5 m/s speeds in the campsite). Rapier's autostep works on a straight ledge (the engine test walks onto a 20 cm ledge with a 25 cm step and is stopped by a 40 cm one), but in the campsite a capsule jogging past a box rock's corner was lifted up to 11 cm and pushed a few centimetres into the box. Nothing in the clearing is low enough to step onto anyway (the lowest stone is 29 cm), so `FirstPerson.step_height` defaults to 0 and stays off until the step-up is reliable at corners (campsite P24).

## Alternatives considered

- **A smaller ground box.** 40 m was mostly clean, but still stuttered now and then, and it puts an invisible cliff 20 m from the fire. Shrinking a shape to dodge a precision problem would also leave the next large flat collider with the same bug.
- **Tiling the ground with many small boxes.** Precise, but a capsule crossing the seams between coplanar boxes catches on their internal edges, a well-known character-controller problem.
- **Heightmap terrain.** The real fix for the campsite's ground (P11), and still on the large-worlds backlog. It's much bigger than this, and a half-space is the right shape for any flat floor anyway.
- **A full `KinematicCharacterController` mirror** (offset, snap-to-ground, autostep width, dynamic-body stepping, normal nudge). Nothing needs those yet; the struct can grow a field when something does, and `Default` keeps callers unchanged.
- **Storing the settings on a component the engine reads.** That would make the engine own a character component's shape before a second game has said what it needs (campsite P14 already accepts each game writing its own controller).

## Consequences

- `ColliderShape` has a fifth variant, so exhaustive matches on it outside the engine need an arm (the campsite's tests had two).
- A scene can now hold an infinite collider. Raycasts and overlap queries against it work as rapier defines them; nothing in the engine computes collider bounds today, so nothing breaks, but anything that starts to should check `is_infinite()`.
- Autostep is available but documented as unreliable at box corners. A game that turns it on should test walking past its props.

## Revisit when

- The campsite needs a step-up (M3's firewood logs are the likely first): fix the corner lift, either by a rapier upgrade, a controller-side guard (reject a step whose landing isn't level), or a custom step pass.
- Heightmap terrain lands: the campsite's ground moves to it, and the half-space stays for flat floors.
- A second game wants a character controller: move the tuning onto an engine-owned component, scene-authorable without game code.
