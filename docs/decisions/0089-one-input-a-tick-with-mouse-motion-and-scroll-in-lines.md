# ADR-0089: One `Input` a tick, with the mouse's motion and scroll in lines

- **Status**: accepted
- **Date**: 2026-12-10

## Context

The hiker's orbit camera has a fixed distance (*hiker P12*): the engine had no mouse scroll. The backlog had carried scroll since *campsite P13*, deferred by ADR-0063 for two reasons: winit reports scroll in lines on some devices and in pixels on others, so it needs a unit; and Lua couldn't read the mouse's motion either, so scroll would want a delta API that didn't exist.

What there was:

- **`Input`** (ADR-0010/0013/0063): the keys and mouse buttons held, in `Resources` for systems and handed to scripts through `DispatchCtx`. The live loop builds one per tick from what's down now plus what was pressed since the last tick.
- **`MouseDelta`**: a second resource, the raw mouse motion since the last tick, handed whole to the next tick (campsite P22). Read by the first-person controller and the sandbox's mouse look. Scripts never saw it.
- **The next Hiker M1 item is input in recordings**: a headless run fed held keys, mouse motion and scroll by tick. Whatever shape a tick's input takes here is what a recording will store.

## Decision

**A tick's input is one value: `Input` holds the keys and buttons held, and the mouse motion and scroll since the previous tick. `MouseDelta` is no longer a resource, only the type of `Input::mouse_delta()`. Scroll is vertical, in lines, positive away from the player; a touchpad's pixels become lines at 20 logical pixels a line. Lua reads both with `engine.mouse_delta()` (two numbers) and `engine.scroll()`.**

- **In `Input`, not a third resource.** ADR-0063 put buttons in `Input` for the same reason: one value to fetch, already handed to scripts, so Lua gets the deltas for two closures and no dispatch change. Moving the motion in too makes `Input` the whole of a tick's input, which is what a recording stores per tick: one value replaced each tick, not two or three resources that must be kept in step. Batch commands have no `Input`, so no motion or scroll; nothing about determinism changes. Rust: `input.mouse_delta()`, `input.scroll()`, with setters for tests and (next) recordings.
- **Deltas handed to one tick, as P22's motion is.** The live loop gathers presses, motion and scroll since the last tick into one pending `Input` and takes `held ∪ pending` per tick, so a frame that runs no tick keeps them and a frame that runs several gives them to the first. `Input::union` adds the deltas.
- **Lines, because a wheel's notch is the unit games tune for.** winit gives `LineDelta` for most wheels (a notch is 1.0) and `PixelDelta` for touchpads and precise wheels (macOS especially). A zoom wants "one notch does this much"; pixels would make a notch's effect depend on the platform's pixels-per-notch guess. Pixels are divided by the window's scale factor (so a HiDPI touchpad scrolls as far as a normal one) and by 20, about a browser's line, so a two-finger flick of a few hundred pixels is a few notches. The constant is `engine_core::SCROLL_PIXELS_PER_LINE`.
- **Sign is winit's**: positive moves content down, as a wheel turned away from the player does (and as the OS's natural-scrolling setting has already decided for touchpads). A game picks what that means; the hiker zooms in.
- **Vertical only.** Nothing asks for horizontal scroll (a tilt wheel, a sideways swipe); it's dropped. Adding it is one more field, and a recording that stored the vertical alone would read the same.
- **No quantizing.** The per-tick value is whatever `f32` the events summed to. A recording stores that value, so replay is exact without the engine rounding live input.

## Alternatives considered

- **Scroll on `MouseDelta`, which stays a resource.** Smaller today, but leaves a tick's input split over two resources for recordings to keep in step and scripts to receive, and `DispatchCtx` would need `Resources` lookups to reach it.
- **Pixels as the unit.** Rejected above: a notch's size would vary by platform.
- **Both axes as a vector.** Nothing uses the horizontal; `engine.scroll()` returning one number is the common case.

## Consequences

- A system reads `args.resources.get::<Input>()` for everything, including the motion (the first-person controller and the sandbox's look were moved over); a test sets motion or scroll on the `Input` it inserts. A test that inserts one `Input` and steps several ticks applies its deltas every tick, as inserting a `MouseDelta` did.
- Scripts can now read the mouse, so a camera can be scripted (the other half of hiker P12).
- The hiker zooms its orbit by 15% a line between `min_distance` and `max_distance` (1.5–8 m by default), the distance kept on `OrbitCamera` and so in the dump.

## Revisit when

- A game wants horizontal scroll: add `scroll_x`, or make scroll a vector.
- Players find touchpad zoom too fast or slow against a wheel: tune `SCROLL_PIXELS_PER_LINE` (it doesn't touch recorded input, which stores lines).
- Gamepads arrive: their sticks are state, like keys, and would join `Input` the same way.
