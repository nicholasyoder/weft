# ADR-0063: Mouse buttons in `Input`, and presses latched to the next tick

- **Status**: accepted
- **Date**: 2026-12-04

## Context

Alley M3's errand picks up a key and opens the gate or shutter with a **left click** (the user's call). The engine had keys (`Input`/`KeyCode`, ADR-0010/0013) and raw mouse motion (`MouseDelta`, a per-tick delta handed to exactly one tick, campsite P22), but no buttons (*campsite P13*).

What there was to fit:

- **Keys are held-only.** `Input` is the set of keys down; there are no pressed/released-this-tick edges in the engine. Systems that want an edge keep the previous tick's state themselves (the controller's jump, the campsite's firewood E).
- **One `Input` reaches both consumers**: native systems read it from `Resources`, scripts through `engine.key_held(name)` (`DispatchCtx.input`). Batch commands (`run`/`test`/`inspect`/`replay`/`render`/`mix`) have no input: no `Input` resource, and scripts get an empty default. Tests inject an `Input` directly; there's no recorded or scripted input stream.
- **The live loop sampled input per frame.** `about_to_wait` inserted the current `Input` once a frame, and every tick that frame saw it. A key pressed and released between two ticks was never seen. For keys that's rare. For clicks it isn't: a touchpad tap is a press and release delivered back to back, and a quick click can fall between two 60 Hz ticks.

## Decision

**Mouse buttons are part of `Input`: `MouseButton { Left, Right, Middle, Back, Forward }`, `Input::is_button_held`/`set_button_held`, and `engine.mouse_held("Left")` in Lua. Held-only, like keys. The live loop builds each tick's `Input` itself, from what's down now plus anything pressed since the last tick, so a tap reaches exactly one tick.**

- **In `Input`, not a new resource.** A system already reading `Input` for keys reads buttons from the same value; scripts already get `Input` through `DispatchCtx`, so `engine.mouse_held` is one more closure beside `key_held` and nothing else in the dispatch path changes. Batch commands still have no input and see nothing held, so determinism is untouched. Tests set buttons the way they set keys.
- **Held-only, same shape as keys.** Edges stay game-side, as they are for keys today. Adding pressed/released edges for buttons alone would make the two halves of `Input` disagree, and adding them for both is a separate change nobody has asked for.
- **Names** match the variants exactly (`"Left"`, `"Right"`, ...), like key names; an unknown name is a Lua runtime error that lists the valid ones. winit's `Other(n)` buttons are ignored, the way unmapped keys are.
- **Presses latched to the next tick (`LiveInput`).** `engine_cli::live` keeps what's held now, the keys and buttons pressed since the last tick, and the pending `MouseDelta`. `run_due_ticks` takes one tick's worth per tick: held ∪ pressed, then clears the presses and the motion. That tick's `Input` goes into `Resources` and is handed to script dispatch, so both consumers see the same value. A press and release inside one frame is held for the next tick and gone on the one after. This is the same idea as P22's motion fix, applied to presses, and it applies to keys too: a key tap shorter than a tick now reaches a tick instead of vanishing.

**Mouse scroll is left out.** Nothing asks for it, and it isn't free: winit reports lines on some devices and pixels on others, so it needs a unit decision, and Lua has no access to `MouseDelta` either, so scroll would want a delta API that doesn't exist yet. It stays in the gameplay backlog.

## Alternatives considered

- **A separate `MouseButtons` resource.** Rejected: a second thing for every input reader to fetch, and a second field on `DispatchCtx`, for no gain.
- **Pressed/released edges in `Input`.** Rejected for now: keys don't have them, and the latch already guarantees a click is seen by at least one tick, which is what a game's own edge detection needs.
- **Leave sampling per frame.** Rejected: touchpad taps would sometimes do nothing, which reads as a broken game.

## Consequences

- A left click is one line for a system (`input.is_button_held(MouseButton::Left)`) or a script (`engine.mouse_held("Left")`), with edge detection on top as for E today.
- `Input` is now inserted per tick, not per frame; a frame that runs no tick leaves the previous tick's `Input` in `Resources`, which nothing reads between ticks.
- A key or button held for less than a tick reads as held for exactly one tick, even across a frame that ran no tick.

## Revisit when

- A game wants scroll (a zoom, an inventory wheel): add a per-tick `MouseDelta`-style scroll value and choose its unit, and give Lua the deltas. Done for the hiker's zoom: [ADR-0089](0089-one-input-a-tick-with-mouse-motion-and-scroll-in-lines.md).
- Several games hand-roll the same edge tracking for keys and buttons: add `pressed`/`released` edges to `Input` for both.
- Gamepads arrive: decide whether they join `Input` or get their own resource.
