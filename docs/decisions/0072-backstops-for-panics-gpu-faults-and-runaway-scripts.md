# ADR-0072: Backstops for panics, GPU faults and runaway scripts

- **Status**: accepted
- **Date**: 2026-12-07

## Context

Every failure is meant to be `{code, message, context}`. The [engine review](../reviews/2026-12-05-engine-review.md) fixed the bad inputs it found one by one, but whole classes were left: any wgpu error panicked (a lost device took down a `trail` render, *trail P6*), a panic anywhere gave an MCP caller no reply, and a Lua `while true do end` hung `run`, `test` and the server for good.

## Decision

Validate input up front with its own code, as before, and put a backstop under each class:

- **Panics.** `engine_cli::diagnostics::catch_panic` turns one into `INTERNAL_PANIC`. The CLI wraps every subcommand in it, `--watch` each rerun, and each MCP tool runs in it on a blocking thread.
- **GPU faults.** A `RenderContext` takes over wgpu's uncaptured-error handler and device-lost callback, and each render call returns what they recorded (`RENDER_GPU_ERROR`, `RENDER_DEVICE_LOST`). wgpu panics from `Device::poll` on a lost device whatever the handlers, so the guard also catches a panic that comes with a recorded fault.
- **Scripts.** An instruction hook gives each call 10 million instructions, and the VM gets a 256 MiB limit (`SCRIPT_BUDGET_EXCEEDED`). `pcall`, `coroutine.resume` and the rest check the budget again on the way out, so catching the error doesn't escape it, and `__gc` is refused because finalizers run with hooks off. Each script gets its own copies of the library tables, its own `_G` and `load`, and the string metatable is locked.

## Alternatives considered

- **wgpu error scopes** around each stage: they're per thread and per filter, miss device loss, and don't stop the `poll` panic. One handler covers every call.
- **A wall-clock timeout for scripts**: not deterministic. An instruction count fails at the same place on every run.
- **A panic hook that prints the envelope**: it also fires for panics that are caught and handled (the GPU guard's), and from other threads. Catching at the edges prints once.
- **Read-only proxies for the library tables**: `pairs`, `next` and `rawset` all need workarounds on a proxy. Copying five small tables per script is simpler.

## Consequences

- A panic or a GPU fault is no longer silent or fatal to the caller, but it's still a bug (or a failing GPU), not something to handle.
- The instruction budget isn't per tick: many scripted entities each get their own.
- Time inside one C library call isn't counted.
- A lost device stays lost: the context returns `RENDER_DEVICE_LOST` from then on, and `play` exits with it.

## Revisit when

- A real script needs more than the budget (make it a scene setting).
- `play` should survive a GPU reset (rebuild the context instead of exiting).
- Scripts come from people we don't trust, which needs a stronger boundary than this.
