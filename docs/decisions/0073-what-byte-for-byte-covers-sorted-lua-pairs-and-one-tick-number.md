# ADR-0073: What byte-for-byte covers, sorted Lua `pairs`, and one tick number

- **Status**: accepted
- **Date**: 2026-12-07

## Context

The project's first promise is "same seed, same output, byte for byte" ([ADR-0002](0002-deterministic-rng-and-hecs-iteration-order.md)). The [2026-12-05 engine review](../reviews/2026-12-05-engine-review.md#2-determinism) found three places where the promise was unclear or false:

- **2.1, Lua's `pairs` order.** Vendored Lua 5.4.8 seeds its string hash in `luai_makeseed` from `time(NULL)`, the state's heap address, a stack address and `&lua_newstate`. Which slot a string key lands in, and so the order `pairs` and `next` walk a table, differs between VMs. Reproduced before the fix: a script that folds the order of 12 string keys into a number printed five different numbers in five `engine run`s of the same scene. Any script that draws `engine.random`, plays a sound, spawns or writes something inside a `pairs` loop diverged between runs, including a walk of the component table a script receives. `engine test` only catches this by chance: its two runs are two VMs in one process, so it depends on whether their seeds differ.
- **2.2, the platform.** Rapier runs without its `enhanced-determinism` feature, and `f32::sin` and the other transcendental functions call the platform's C math library. Nothing said what "byte for byte" was promised across.
- **2.3, the tick.** `Sim::step` passes `tick` to its systems and then increments it, and scripts ran after that, so in one step systems saw `N` and scripts `N + 1`.

## Decision

**1. The sandbox's `pairs` and `next` walk keys in sorted order.** Numbers ascending, then strings by byte order, then `false`, then `true`. `HARDEN_BASE_LIBRARY` (`engine-script/src/host.rs`) replaces both at sandbox init, in Lua:

- `pairs(t)` collects `t`'s keys with the raw `next`, sorts them with `table.sort` (one sort when every key is a number or every key a string, the usual case), and returns an iterator over that list. It reads values with `rawget` and skips keys cleared during the walk, which Lua allows. A table with a `__pairs` metamethod keeps that metamethod's order; a non-table fails as Lua's own `pairs` does.
- `next(t, k)` gives the same order. `next(t, nil)` sorts the keys and remembers them, with each key's place, in a weak-keyed table, so walking with `next` is linear rather than a sort per call. `next(t)` on an empty table is the raw call.
- A key that is a table, a function, a coroutine or userdata has no order that holds between runs (Lua hashes them by address). Walking a table with one fails: `pairs/next over a table with a table key: its order differs between runs, so key the table by numbers or strings`, a `SCRIPT_RUNTIME_ERROR` at the line that called `pairs`. Indexing such a table is unaffected.

String order is `table.sort`'s `<`, which Lua implements with `strcoll`. Rust never calls `setlocale`, and scripts have no `os.setlocale`, so it is the C locale's byte order.

Cost, measured in release: a walk of a six-key table is ~2.4 µs (Lua's own is ~0.3 µs), and of a 1,000-key table ~0.4 ms. The key collection runs as Lua instructions, so it counts against a call's instruction budget ([ADR-0072](0072-backstops-for-panics-gpu-faults-and-runaway-scripts.md)).

**2. Scripts see the tick being stepped, as systems do.** In the step that turns the world dump's `tick` from `N` to `N + 1`, every system and every script is called with `N`. The first step is tick 0, and `tick * dt` is the time at the start of the step for both. A script error's `context` now has that `tick` too, as a system error's already did (`{system, tick, entity}`). So a script acting `if tick == 30` changes the world in the dump after 31 ticks.

**3. What byte for byte covers.** Every operation's output is a pure function of the seed, `--ticks`, the scene and its prefab files, the scripts it references, the store files it names by hash, and the binary. Byte for byte holds:

- **for one binary**, or the same source, `Cargo.lock`, toolchain and target;
- **on one platform**: the same OS and CPU architecture with the same system math library (`libm`, dynamically linked on Linux), between any two runs and processes, and between the CLI and MCP.

It covers `run`, `test`, `inspect` and `replay` (the world dump, the environment and audio settings included) and `mix`'s WAV. It doesn't cover:

- **across platforms.** Rapier without `enhanced-determinism`, the platform's `libm` (transcendentals aren't required to be correctly rounded, and glibc versions have changed results), and C compilers contracting `a * b + c` into a fused multiply-add on targets that have one (Lua is C, built at `-O2`; x86-64 without `-mfma` has none) can each change a low bit, and a simulation magnifies a bit.
- **`render`'s pixels**, a same-machine, same-driver property, compared with a tolerance in tests ([ADR-0004](0004-headless-rendering-backend.md)).
- **`play`**, paced by the wall clock and live input ([ADR-0010](0010-live-input-and-windowed-run-loop.md)).
- **what a script can see of addresses**: `tostring` of a table or function and `string.format("%p")` print an address, which differs between runs. A script that uses one as a key or a value diverges, and nothing stops it.

Within the engine, the rules that make this hold are ADR-0002's (a fixed `ChaCha8Rng`, nothing order-sensitive iterates hecs or a `HashMap` without sorting by entity id; physics and audio sort before every such walk, and animation's maps are only looked up), this ADR's sorted `pairs`, and serde_json's sorted maps (its `preserve_order` feature is off).

## Alternatives considered

- **A fixed `luai_makeseed`.** `lua-src` exposes no defines, so it would take `CFLAGS="-Dluai_makeseed(L)=..."` in `.cargo/config.toml` or a patched `lua-src`. The first is lost without a word by a game crate built from elsewhere, or by a `CFLAGS` already set; the second is a fork to keep up. And it still leaves table and function keys, which hash by address, walking in a different order every run. Sorting is slower but holds however the binary is built.
- **Sorting in Rust.** A native `sorted_keys` built on mlua's `Table::pairs` and `create_sequence_from` was slower than the Lua version on small tables (mlua's per-value overhead), and its work wouldn't count against the instruction budget.
- **Ordering table and function keys by first sight**, or leaving them in Lua's order. The first needs a hook on every table write; the second silently breaks the promise on exactly the scripts that would be hardest to debug. Failing names the line and the fix.
- **`engine.sorted_pairs` beside Lua's `pairs`**, or only documenting the trap. The trap stays the default, and a script author who doesn't read the docs falls into it.
- **Turning on rapier's `enhanced-determinism`** for cross-platform results. Alone it isn't enough (our own math, glam's and Lua's still call the platform's `libm`), and it costs physics speed with no second platform to check it on.
- **Scripts and systems both seeing `N + 1`** (numbering a step by the dump it produces). The games' systems that read `tick` (the campsite's fire and birdsong, the sandbox's platform, the day cycle and nightfall, which already add one) and every system error's context would change; the script fixtures were the smaller change.

## Consequences

- A scene's scripts give the same output in every process, which the new `a_script_walking_pairs_matches_across_processes` test pins: a script drawing `engine.random` inside `pairs` over string keys, run in four processes. It failed before the fix.
- `pairs` over the component table walks components alphabetically, the order `inspect` prints them in.
- `pairs` and `next` are slower, and a table keyed by tables can be looked up but not walked.
- Scripts that acted at a given tick act one step later than before. The fixtures kept their numbers (`if tick == 30`); their tests read one tick later, and `mix_demo.golden.wav` was regenerated (its one-shot starts 1/60 s later).

## Revisit when

- Recordings or test expectations are shared between machines of different platforms (CI on another architecture, Windows or macOS builds, players exchanging replays), or lockstep networking needs peers to agree: that is when cross-platform determinism (rapier's `enhanced-determinism`, `libm` for every transcendental the simulation reaches, Lua built with `-ffp-contract=off`) is worth its cost.
- A script's `pairs` shows in a profile, or a game needs to walk tables keyed by tables: then a native ordered table type for scripts, or an insertion-ordered map in `engine.*`.
- Lua is upgraded past 5.4 (5.5 moves `luai_makeseed` to `lauxlib.c`; the replacement in `HARDEN_BASE_LIBRARY` doesn't depend on it, but the reasoning above does).
