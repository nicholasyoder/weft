# ADR-0081: One operations layer for the CLI and MCP

- **Status**: accepted
- **Date**: 2026-12-08

## Context

[ADR-0007](0007-cli-mcp-code-sharing.md) gave each operation one core function, and [ADR-0029](0029-game-registry-aware-cli-mcp.md) made those `Game` methods. The core was shared, but everything around it wasn't. Each CLI command and each MCP tool applied its own defaults, checked `ticks == 0` itself (six copies in the CLI, five in MCP), resolved `scenario`/`scene`/`recording` itself, loaded a recording itself and built its success JSON with its own `json!`. The 2026-12-05 review fixed two drifts between them and found a third standing: `campsite render --to x.png` used the game's default scene, but `weft_render` required `scene` (review 1.7, 1.8).

Two more problems sat next to it. `engine run --watch` built its watch set from a successful run only: a reload that failed kept the old set, so a library or script the edit newly referenced wasn't watched, and a scene broken at startup ended the process (1.10). And `engine play` built its `Sim` with its own `engine_scene::load` and script host rather than through `SimSource`, so batch and live builds could drift (§5.3). `engine-cli/src/lib.rs` (1,001 lines) mixed sim building, the operations and import result shaping, and called up into `commands::import` for the fragment builders.

## Decision

**Each of the seven operations is a `Game` method taking a request and giving a response**: `run_op(RunRequest) -> Result<RunResponse, CliError>`, and `test_op`, `inspect_op`, `replay_op`, `render_op`, `mix_op`, `import_op` likewise (`crates/engine-cli/src/ops.rs`). The operation owns everything between the arguments and the answer:

- **A request holds what the caller gave.** Every optional argument is an `Option`, `None` when omitted. The operation applies the defaults: the engine's (`DEFAULT_SEED`, `DEFAULT_TICKS`, `DEFAULT_SAMPLE_RATE`, `DEFAULT_FRAMES`, which clap's `default_value_t` now also uses) and the game's (default scene, assets dir, render size).
- **The operation checks the arguments**, in one order for both surfaces: the source (`SIM_SOURCE_CONFLICT`, a recording's errors, a missing `scene` with no default), then `ticks`, then the rest (`INVALID_FRAMES`, `INVALID_SAMPLE_RATE`).
- **A response builds the JSON** through the `Response` trait: `into_json` is what `--format json` prints and what the MCP tool returns, and `passed` is false only for a `test` that found nondeterminism, which is an answer and not an error (stdout and an MCP success, but a non-zero exit).

The CLI parses arguments into a request, calls the operation and prints: `commands::finish` prints the JSON or the command's human lines and picks the exit code. The requests derive `Deserialize` and `schemars::JsonSchema`, so they are the MCP tools' parameter types, field docs included, and each tool is one line: `self.blocking(move |s| reply(s.game.run_op(r))).await`. `engine-cli` gains a `schemars` dependency for this; it's the same crate and version `rmcp` re-exports.

**`ticks = 0` is a request rule, not a building-block rule.** The operations reject it with `INVALID_TICKS`. The `Game` methods they run on (`run_and_dump`, `render_scene_timed`, `mix_scene`, ...) take every argument explicitly, apply no defaults, and accept 0 ticks: a dump of the loaded world before its first tick is meaningful, `package` uses one, and so do tests. Checks that belong to an operation's mechanics stay with the building block (`INVALID_FRAMES` in `render_scene_timed`, `INVALID_SAMPLE_RATE` in `mix_scene`, `INVALID_DUMP_EVERY` in `run_and_dump_snapshots`), so a Rust caller gets them too.

**MCP's `scene` is optional on `weft_run`, `weft_render` and `weft_mix`**, falling back to the game's default scene as the CLI's positional `scene` does. With no default, leaving it out is `INVALID_PARAMS`, its message naming `scene`, as the schema rejection was before. The CLI can't reach that error: clap still requires the argument when there's no default.

**`--watch` watches what each run reached, failed runs included.** `engine_scene::load_reaching` adds every prefab file the load reached to a caller's list even when it fails, the one that failed to read or parse included (it's recorded before it's read). `SimSource::build_reaching` adds the scripts the world references before loading them. A failed reload replaces the watch set with what it reached, and a scene broken at startup is reported and watched instead of ending the process. A path that doesn't exist is compared by its canonical directory and its name, so creating it triggers a rerun; a directory that doesn't exist yet is skipped until a rerun reaches it again, except the scene's own, which still fails with `WATCH_INIT_ERROR`. A bad argument (`--ticks 0`) still ends the process: no edit fixes it.

**`play` builds through `SimSource::build_with_scripts`**, as every batch command does, then adds its live audio backend. `live::play` takes the `&Game` instead of registries and a script root.

**`lib.rs` is split** into `sim.rs` (`SimSource`, the script host, step and dispatch), `ops.rs` (the requests, responses and `Game` operations) and `import/` (the import operation, with the fragment builders moved out of `commands/import.rs` into `import/fragment.rs`). `lib.rs` is the module list and re-exports, so every existing `engine_cli::` path still works.

**A table-driven parity test** (`crates/engine-cli/tests/parity.rs`) runs 27 tool calls, every operation with a success and its errors, through an in-process MCP server and, as the command line derived from the same arguments by name, through the `engine-testbed` binary. The JSON must be identical, but for `render`'s measured `stats.timing` and the CLI's `import` `out`. `engine-cli` dev-depends on `engine-mcp` for it; that cycle is fine for integration tests, which link the one non-test build of the library.

## Alternatives considered

- **Keep separate MCP parameter structs and convert them into requests.** It keeps `schemars` out of `engine-cli`, but every parameter, its doc and its default would be written twice again, which is the drift this removes.
- **Requests with concrete fields and serde defaults.** It reads better from Rust, but the game-dependent defaults (scene, assets dir, size) have to be `Option` anyway, and the MCP schema would change from optional-nullable to defaulted fields. Uniform `Option`s keep the schema as it was.
- **`ticks = 0` as a building-block error.** That would break the tick-0 dump `package` relies on, for no gain to the surfaces, which both go through the operations.
- **Union the old watch set with what a failed reload reached.** It would keep watching files the broken scene no longer reaches, and rerun on their edits only to report the same error.
- **Capture the CLI's stdout in process for the parity test.** It would need the commands to write to an injected writer, which is churn for a test; the binary is already built for the other integration tests.

## Consequences

- An argument's default, its check and its JSON live in one place for both surfaces, and the parity test fails on any drift between them, including in a parameter's name.
- MCP behaviour changes in two deliberate ways: `scene` is optional on `weft_run`/`weft_render`/`weft_mix` for a game with a default scene, and an engine-only server's missing `scene` is reported by the operation (still `INVALID_PARAMS`). The tools' input schemas list `scene` as optional.
- `run --watch` no longer exits when the scene is broken at startup; it reports the error as its `run` event and watches.
- `engine_cli::live::play`'s signature changed (`&Game` first); `games/sandbox` builds a `Game` for it.

## Revisit when

- An operation needs a CLI-only or MCP-only argument beyond `--out`, `--watch` and `--format`. Then the request needs a surface-specific part, or the difference needs its own ADR.
- A game wants its own operation on both surfaces. The request/response shape is where it would plug in.
- `--watch` should also rerun on asset store changes (a re-imported mesh). It watches scene, prefab and script files only.
