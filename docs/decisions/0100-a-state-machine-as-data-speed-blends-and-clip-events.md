# ADR-0100: A state machine as data, speed blends, and clip events

- **Status**: accepted
- **Date**: 2026-12-31

## Context

The hiker's clips were chosen by the engine's `Locomotion` ([ADR-0090](0090-a-third-person-controller-and-camera-beside-the-first-person-one.md), [ADR-0096](0096-turning-on-the-spot-by-clips-and-about-the-planted-foot.md)): a fixed set of gaits, in Rust, with a field for each clip and number it might need. What it couldn't do showed at once (*hiker P4*, *P24*). Walk and run crossfaded, so at 2.2 m/s the figure was one or the other. Walking off sideways spun it over its planted feet, though Rocketbox has clips that turn into a walk. Nothing knew it had left the ground, so it walked through a jump, its legs stretched after the ground by `FootIk`. And nothing said when a foot came down, which footstep sounds need.

Each could be another field of `Locomotion`. A second character (an animal, someone sitting) would want none of them.

## Decision

### `StateMachine`: the states as data, beside the `Animator`

```toml
[entity.components.StateMachine]
state = "idle"
any = [{ to = "air", when = ["!grounded"], after = 0.15, fade = 0.2 }]
[entity.components.StateMachine.states.idle]
clip = "idle"
steer = "hold"
transitions = [{ to = "walk_start", when = ["moving"], fade = 0.25 }]
[entity.components.StateMachine.states.walk_start]
clip = "walk_start"
looping = false
transitions = [{ to = "move", when = ["ended"] }]
[entity.components.StateMachine.states.move]
blend = { parameter = "speed", match_speed = [0.5, 1.25], rate = 4.0, clips = [
  { clip = "walk", at = 1.4 }, { clip = "run", at = 3.07 } ] }
```

- **A state** plays one `clip`, or a `blend` of several along a parameter. `looping = false` makes it a one-shot, which holds its last frame and is `ended`. `speed` and `start` are its own; `carry = false` moves the figure at the machine's `velocity` instead of by its clips.
- **A transition** is taken when all of `when` have held for `after` seconds, the first in order winning and `any`'s before the state's own; one a tick. It crossfades over `fade`, beginning at the new state's start, at the old one's `phase`, or at its `time`.
- **A condition** is a string, `"grounded"`, `"!moving"`, `"speed > 2.2"`, checked at load. It reads the machine's `parameters`, or the state's own `ended`, `time`, `phase` and `elapsed`. A name nothing has set is an error, not false.
- **Fades overlap.** The states in the pose are a stack, each fading in over what's below it, so leaving a state that's still arriving goes on from the mix as it was. The `Animator`'s own two-way fade would have jumped.

It runs in `animation_step` before sampling, and everything after it (layers, foot IK, root motion, attachments) is as it was. The `Animator`'s `clip`, `time` and `looping` show what is mostly playing. A figure without a `StateMachine` goes through the old path, bit for bit.

### A blend is one stride

The clips either side of the parameter's value are mixed, each as far through itself as the other. So walk and run, cut to start at the same point of the stride, bring their feet down nearly together, and the root motion is mixed by the same share. `match_speed` then plays the mix at `value / its own ground speed`, within a range: at 2.2 m/s the body covers 2.2 m a second and the feet do too. `rate` limits how fast the mix follows the parameter. Without it a planted toe is swept from the walk's stance to the run's at 1.1 m/s, with 4 m/s² at 0.6, where the run's own push-off is 0.5.

### The controller says how the body goes

`ThirdPerson` writes `speed`, `vertical`, `turn`, `moving`, `running`, `blocked` and `grounded` into the machine, and `velocity`. It reads back one thing, the state's `steer`: `"free"` (it turns the figure), `"hold"` (nothing does) or `"clip"` (the clip's own turn, scaled to end the right way, as ADR-0096 did for turns on the spot). `Locomotion` stays, for figures it's enough for; the two together are a conflict.

### Clip events, once a pass

`Animator.events` names moments of clips, as shares of their length. `animation_step` writes the ones passed this tick to `AnimationEvents.fired`:

- **Once a pass.** The interval a tick plays is open at its start and closed at its end, so a moment on the boundary belongs to one tick, over a loop's wrap too.
- **From a quarter of the pose up**, so a clip nearly faded out doesn't speak.
- **Once a moment.** Mixed clips each have their own foot-down. The same name from another clip within 0.2 s of the last is the same foot, and is dropped. The nearest two steps of one foot in the hiker's clips are 0.5 s apart.

### Off the ground, the legs let go

The controller writes `FootIk.airborne`. Over `air_fade` (0.15 s) the legs go from where the ground had them to the clip's own, and back on landing. What fades is the ground as it was at take-off, kept in `left`: a leg isn't pulled after ground that's dropping away.

### The hiker

`Locomotion` is gone from `scenes/hiker.toml`; 20 states replace it. New are the walk–run blend, six turns into a walk (three clips a side, 47 KB), and `air`. There is no jump clip (*P20*), and the milestone no longer looks for one: `air` is the run's flight, slowed to 0.3, mixed with the idle when jumping on the spot.

## Alternatives considered

- **More fields on `Locomotion`.** Least work now, and the next character starts over.
- **Lua.** A script can set `Animator.clip` already. But it runs after the systems, so a tick late, and overlapping fades, blends and events have to be the engine's anyway. A script can write `parameters`.
- **A graph of nodes** (blend trees within blend trees, sub-machines). Nothing here needs more than a state with a list. The states are named, so nesting can be added.
- **Conditions as tables** (`{ parameter = "speed", above = 2.2 }`). No parser, and three times the text for a machine with 50 of them.
- **A two-dimensional blend** (speed and turn). Rocketbox has no turning walks.
- **Events found from the toes' heights at run time.** They'd work for any clip, but depend on thresholds, the slope and the IK. Measured once a clip, they're data to read and move.

## Consequences

- The scene is longer by about 200 lines: six turns into a walk with the same three transitions each. States can't share transitions yet.
- Letting go at a run plays on to the end of the stride before the run's stop, up to 0.7 s, as before.
- Landing has no clip of its own, so there's no give in the knees.
- A machine whose parameters nothing writes stays put, and fails if a condition reads one: a scene gives them their starting values.

## Revisit when

- A second character's machine repeats this one's: shared transitions, or machines in library files.
- A jump clip turns up under a licence we can ship (*hiker P20*).
- Something needs to turn at a run by clips, or strafe: a second blend axis.
