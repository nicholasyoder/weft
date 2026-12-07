# History: phases 77–96 — Engine health and trail M2

Part of the [build log](README.md).

---

## Phase 77 — The error contract, everywhere — **done** (2026-12-07)

**Goal**: the second "Engine health, before trail M2" item: the remaining ways bad input becomes a panic, a hang or a silent no-op ([review](../reviews/2026-12-05-engine-review.md) 1.5, 1.9, 1.14, 1.16, 1.17, 3.1–3.3; *trail P6*). See [ADR-0072](../decisions/0072-backstops-for-panics-gpu-faults-and-runaway-scripts.md).

- **Entity context.** `SystemError` carries an optional entity, so physics, animation and audio errors have `context.entity`. `SceneName` moved to `engine-core`, and `entity_label` names the entity in those, in script errors and in render errors, which had used raw ids too (the review took them for named). — **done**
- **Script budgets and isolation**: 10 million instructions a call, 256 MiB, per-script globals and library tables. — **done**
- **A crash found on the way**: a script returning a table nested 200,000 deep overflowed the stack and aborted the process, which no panic handler catches. Returned tables are bounded. — **done**
- **Panics** are `INTERNAL_PANIC` on the CLI, under `--watch` and over MCP, whose tools now run on blocking threads. — **done**
- **GPU faults** are `RENDER_GPU_ERROR` and `RENDER_DEVICE_LOST`; a window past the texture limit is `RENDER_INVALID_SIZE`. — **done**
- **Dropped sounds** are warned about, counted in `play`'s `dropped_sounds`, and a source that failed to start is tried again. — **done**
- **Test-only components** (`Position`, `Velocity`, `DespawnAfter`, `Fuse`, `movement`, `despawn-after`) moved to `engine_cli::testbed` and its `engine-testbed` binary, which also has a `panic` system for the tests. — **done**

**Definition of done**:
- New `crates/engine-cli/tests/error_contract.rs`: entity context from physics and animation, an endless script, a script's `print` under `--format json`, a panic's envelope, and `engine` refusing the test-only components.
- `engine-script` tests for each way round the budget (`pcall`, `xpcall`, coroutines, `load`), a top-level loop, memory, the per-call reset, one script vandalising another's globals, and oversized results. `engine-render` unit tests for an uncaptured GPU error and a destroyed device. Watch and MCP tests for a panic, and an audio test for a refusing device.
- The lost-device path is tested with `Device::destroy`; a real driver reset wasn't reproduced.
- Gate: `cargo nextest run --workspace`, doc-tests, clippy `-D warnings` and fmt are clean.
