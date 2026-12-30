# ADR-0091: Input in recordings: spans of held keys and motion by tick

- **Status**: accepted
- **Date**: 2026-12-30

## Context

A batch command (`run`, `test`, `inspect`, `replay`, `render`, `mix`) had no input. A recording held a scene or scenario, a seed and a tick count, and an `inputs` list reserved for later: any entry was `RECORDING_INVALID` ("not replayed yet"). So a walk could only be judged in `play`, by a person. The hiker's M0 walking screenshot started the body at walking speed with no acceleration or braking (hiker P15). Foot-slide and turns, M1's subject, couldn't be rendered headless, run through `test` or MCP, or pinned in a test.

Two earlier decisions made this small. ADR-0089 made one `Input` a tick the whole of a tick's input: keys and buttons held, and the mouse motion and scroll since the previous tick. ADR-0090 put every read of it inside the controller systems, with look and zoom as component state. Supplying an `Input` before each tick is all a replay needs.

The open questions were the file's form, what a tick past the last entry holds, how the recording names its scene, and how the operations take one.

## Decision

**The form: spans of ticks, in TOML.** A recording is TOML unless its name ends `.json`, with the same fields either way. Each `[[inputs]]` entry has these fields:
- `at`: its first tick.
- `for`: how many ticks it lasts, 1 by default.
- `hold`: keys, by `KeyCode` name.
- `buttons`: mouse buttons, by `MouseButton` name.
- `mouse = [dx, dy]`: counts each tick.
- `scroll`: lines each tick.

```toml
version = 1
scene = "../scenes/hiker.toml"   # against the recording's directory
seed = 1
ticks = 360

[[inputs]]
at = 0
for = 210
hold = ["W"]

[[inputs]]
at = 100
for = 30
mouse = [-22.5, 0.0]
```

**A tick's input:**
- Ticks are numbered as systems and scripts number them: the first tick stepped is 0 (ADR-0073).
- A tick's `Input` is every entry covering it together. The keys and buttons are unioned, and the motion and scroll are added up (`Input::union`, the live loop's own rule).
- `mouse` and `scroll` are each covered tick's own amount, not a total over the span. Thirty ticks of `[-22.5, 0]` move 675 counts.
- A tick that no entry covers holds nothing and moves nothing. So does every tick past the recording's end.

**Every batch tick gets its `Input`.** The one step path (`step_recorded`) inserts that tick's `Input` into `Resources`, replacing the previous tick's, and hands it to scripts, as `play` does. Motion and scroll therefore never repeat. Without a recording the `Input` is empty, which every reader already treated the same as no `Input`, so no output changes.

**The recording names its scene and seed.**
- `scene` (or `scenario`, exactly one) is resolved against the recording's own directory. It used to be resolved against the working directory, but no recording used a scene then. A committed recording beside its game (`games/hiker/recordings/walk.toml`) then works from anywhere.
- `seed` and `ticks` are the recording's defaults. A request's `seed` or `ticks`, when given, replace them. A longer run holds nothing past the recording's end, and a shorter one renders a frame partway through the walk.
- `inspect --recording` used to ignore its `seed` and `ticks` silently. It now honours them.

**The surface: `recording` on every operation that steps.**
- `run`, `test`, `render` and `mix` gain `--recording <file>` / `recording`, beside `inspect`'s and `replay`'s.
- It conflicts with `scene` (and `scenario`): `INVALID_ARGS` from clap on the CLI, `SIM_SOURCE_CONFLICT` from the operation.
- `run`, `render` and `mix` take scenes only, so a recording of a scenario there is `RECORDING_INVALID_SOURCE` (with `context.scenario`).
- Each response carries `recording` when the request ran one.
- The CLI passes the operations `None` for an argument that wasn't on the command line. It reads clap's value source, so a default isn't treated as given. The recording's own seed and ticks then apply, and a game's default scene doesn't conflict with `--recording`.
- Everything goes through the ADR-0081 requests. The parity test holds each case identical on both surfaces.

**Errors.**
- An entry that lasts no ticks, runs past the recording's last tick, does nothing, or moves by a non-finite amount is `RECORDING_INVALID` (`context.field` like `inputs[2].at`, `entry`).
- An unknown key or button name is the new `RECORDING_UNKNOWN_INPUT` (`context.field`, `entry`, `name`, `available`).
- An unknown field anywhere is `RECORDING_PARSE_ERROR`, with `context.line`. Recordings now deny unknown fields.

Key and button names moved into `engine-types` (`KeyCode::from_name`, `name`, `names`; the same for `MouseButton`). Lua's `engine.key_held` and recordings now read one table.

## Alternatives considered

- **Per-tick rows** (`[[tick]] n = 40, hold = [...]`). A three-second walk is 180 rows, and a held key has to be repeated on each one. Spans say what a person does ("hold W from 0 for 210 ticks"), and a single tick is a span with `for` left out.
- **Press and release events** with state carried between them. These are shorter for long holds, but a reader has to replay from the start to know what any tick holds, and a missing release holds a key forever. A span is self-contained, and overlapping spans compose by the same union the live loop uses.
- **`mouse` as a total spread over the span.** Spreading leaves remainders and rounding. A per-tick amount is exactly the `Input` each tick gets, matching how ADR-0089 defines the motion.
- **`--inputs <file>` beside a scene**, with only input in the file. A recording that names its scene and seed is self-contained: `replay` needs nothing else, and a test can point at one file. Overriding `seed` and `ticks` keeps it flexible.
- **Holding the last row past the end.** A recording that "keeps walking" after its end would surprise a reader who runs it longer. Nothing past the end is the same rule as a tick no entry covers.
- **Inserting an `Input` only for a recording.** Two step paths, for no difference: every reader already treats no `Input` and an empty one alike.

## Consequences

- A walk renders, tests and replays headless on both surfaces. The hiker has a committed walk (start, a 45° turn, stop), a test pinning its gaits, its turn and how fast a planted toe slides, and screenshots made from it.
- What `play` does can't be captured into a recording yet: recordings are written by hand or by a tool.
- The recording's scene path is now resolved against the recording's directory, so an old recording that relied on the working directory would need its path rewritten. None existed.
- The CLI's `Given` (explicit-argument tracking) is the pattern for any future argument that a file can supply.

## Revisit when

- Someone wants to record a `play` session: the live loop would write spans, merging equal consecutive ticks.
- A test needs input that depends on the world (steer toward a point, stop at a line). That would be a scripted driver, not a recording.
- Analog input (a gamepad's sticks) joins `Input`. Spans would then need a value per tick, or an interpolation between keys.
