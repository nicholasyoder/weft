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

## Phase 78 — The determinism guarantee — **done** (2026-12-07)

**Goal**: the third "Engine health, before trail M2" item: find out whether Lua's `pairs` order changes between processes, write down what "byte for byte" covers, and give scripts and systems one tick number ([review](../reviews/2026-12-05-engine-review.md#2-determinism) 2.1–2.3). See [ADR-0073](../decisions/0073-what-byte-for-byte-covers-sorted-lua-pairs-and-one-tick-number.md).

- **`pairs` order, reproduced.** Lua 5.4.8's `luai_makeseed` mixes `time()` with heap, stack and function addresses into the string hash seed: a script folding the `pairs` order of 12 string keys into a number printed five different numbers in five runs of the same scene. — **done**
- **Sorted `pairs` and `next`** in the sandbox: numbers, then strings by bytes, then `false`, `true`; `__pairs` honoured; a table, function or coroutine key fails the walk. A native Rust sort was tried and was slower than the Lua one on small tables (mlua's per-value cost). A six-key walk costs ~2.4 µs (Lua's own ~0.3 µs), a 1,000-key walk ~0.4 ms. — **done**
- **One tick number.** Scripts were called with `N + 1` while systems got `N`; both now get `N`, and a script error's context has `tick`. Three tests read one tick later and `mix_demo.golden.wav` was regenerated (its one-shot moved from tick 5's first sample to tick 6's, checked). — **done**
- **The guarantee written down**: one binary on one platform; not across platforms, not `render`'s pixels, not `play`, not addresses a script prints. The sim's `HashMap`s (physics, audio, animation) were checked: each is sorted by entity id before anything order-sensitive or only looked up. — **done**

**Definition of done**:
- `crates/engine-cli/tests/determinism.rs`: a script drawing `engine.random` inside `pairs` matches byte for byte across four processes (it fails without the fix), its last of 5 ticks is tick 4, and a script error's context names tick 0.
- `engine-script` tests: the sorted order through `pairs`, `next`, the component table, nested walks and fields cleared mid-walk; `__pairs`; table keys refused for `pairs` and `next` but fine to look up; `next` with a missing key.
- Gate: `cargo nextest run --workspace`, doc-tests, clippy `-D warnings` and fmt are clean.
