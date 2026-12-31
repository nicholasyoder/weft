# ADR-0096: Turning on the spot by clips, and about the planted foot

- **Status**: accepted
- **Date**: 2026-12-31

## Context

The third-person controller ([ADR-0090](0090-a-third-person-controller-and-camera-beside-the-first-person-one.md)) turned its figure one way only: about its origin, at `turn_rate`, whatever its feet were doing. Two things followed (*hiker P1, P4, P21*, the last Hiker M2 blocker):

- **Walking**, the planted foot swung round the origin with the rest. In the recorded walk's 45° turn a planted toe slid at 0.41 m/s, against 0.21 walking straight; in 89° over the same half second, 0.78.
- **Standing**, Rocketbox's turn clips (90° and 180° each way, 2.2–2.4 s) had nothing to play them. A standing figure ignored the camera, and one asked to go into a wall behind it spun in the idle.

Root motion ([ADR-0088](0088-root-motion-extracted-at-import-and-carried-by-the-body.md)) already carries a clip's own turn into the facing, and `FootIk` ([ADR-0095](0095-analytical-2-bone-foot-ik-on-terrain.md)) already says which joints are feet.

## Decision

### 1. A carried body turns about the foot it stands on

`animation_step` leaves one more thing in `RootMotion` for the controller: `pivot`, where the planted foot is drawn, over the ground from where `translation` takes the entity's origin, in world axes. It's written with `root_motion = "controller"` and a `FootIk`, and left out otherwise or with no foot down.

- A leg's contact is its toe while that's within 1–4 cm of its rest height (faded), else its ankle. Legs are weighted by how far down they are, so the pivot moves smoothly from foot to foot. It's read from the pose before IK, which moves a foot only up and down.
- `third_person` turns the facing first, then adds `RootMotion::pivoted(steered, ..)` to the body's move: what keeps that point still when the figure turns by `steered`. Only the steering counts. The clip's own turn already has its feet planted.
- It goes through `move_character` with the rest, so a wall still stops it. In the air there's no pivot.

There's nothing to configure: a scene with a `FootIk` on a carried figure gets it, and any other is unchanged.

### 2. `Locomotion` names clips to turn on the spot by

`turn_left_90`, `turn_right_90`, `turn_left_180`, `turn_right_180`, all optional, with `turn_threshold` (π/3) and `turn_delay` (0.2 s). `turn_wait` is the system's, and `gait` can now be any of the four.

- **When**: standing on the ground, facing more than the threshold from where the camera looks, or, asked to go but blocked, from there, for the delay. The delay lets one sweep of the camera be one turn, chosen by where it ends up: a 180 from 135°, a 90 under it, either filling in for a missing other (a 180 alone from 90°).
- **How far**: the clip's own turn is the turn. Each tick it's scaled by what's left to face over what the clip has left, between 0 and 2, so it lands where the camera looks *now*, spread over the clip. What the fade-in takes from the clip is made up the same way. The scaling is steering, so it goes about the planted foot.
- **After**: into the idle by `handover_fade`, or straight into another turn if it's still off. Asked to walk or run, the turn gives way at once, crossfading, and the facing is steered at `turn_rate` as before.
- **Without** turn clips, or with no asset store to play them from, a standing figure keeps its facing while the camera orbits, as before.

Turns need `root_motion = "controller"` and clips that turn the way they're named. Otherwise the tick fails with `CONTROLLER_TURN_CLIP`, naming the figure. A clip's direction is checked when it's about to play, since clips are read only then.

## Alternatives considered

- **Locking the planted foot with IK.** It would hold both feet in double support, which a rigid turn can't. But the leg has to give back what it held when the foot lifts, and a 45° turn in one stance is past what a hip turns without twisting the knee. Turning the body about the foot gets a planted toe back to the walk's own roll without touching the pose, so locking is left for when something needs it.
- **Turning only between steps.** Steering would lag by up to half a stride, which feels like a delay on the stick.
- **The turn clip at its authored angle, then steering the rest.** It ends with a visible correction in the idle, the slide this was meant to remove.
- **Turning the body from the first degree the camera moves.** The player could never look at their own character.
- **A separate `TurnInPlace` component.** The clip choice has to know the gait, and every other clip name is already in `Locomotion`.

## Consequences

- The committed 45° turn: a planted toe slides at most **0.21 m/s, from 0.41**, the same as walking straight. 89° over a second: 0.29 left and 0.21 right, from 0.41 and 0.47. 89° in half a second: 0.21 both ways, from 0.78 and 0.74.
- The body travels round its foot, so it speeds up in a turn: 1.69 m/s at most in the 45° turn (1.65 before), 1.90 in the sharpest, and up to 2.9 for a few ticks in a full reversal at `turn_rate`.
- With Rocketbox's clips, camera swings of 65° to 179° end within 0.1° of the camera and move the body 6 cm at most. Their left turns skim the stepping toe along the ground at up to 0.80 m/s as authored, and still do.
- With both feet down there's no one foot to turn about. Walking off at 90° from standing still slides a toe at ~2 m/s for a few ticks (*hiker P24*).
- With turn clips, a standing figure follows the camera past 60°, so it's no longer possible to orbit round to its face. A scene that wants that raises `turn_threshold` or leaves the clips out.
- New error code: `CONTROLLER_TURN_CLIP`. `RootMotion` gains `pivot` in the dump, only where it's written.

## Revisit when

- Starts that turn (Rocketbox has none) or a foot lock are wanted for walking off in another direction.
- The animation state machine (*hiker P4*, M3) takes over the gait's choices.
