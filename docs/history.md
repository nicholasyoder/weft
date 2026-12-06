# History

The build log for Weft: what was built, in what order, and what was learned along the way. It's a record, like `docs/decisions/`, not a place to plan work, so don't edit past entries to "fix" them in hindsight. The plan going forward is [`ROADMAP.md`](../ROADMAP.md).

When a roadmap item is finished, record it here as the next numbered phase, in the same shape as the entries below. Older entries refer to the "tiers" and `known-issues.md` of the previous roadmap structure (retired 2026-12-01). Those links point at the files' last versions in git history.

---

## Phase 0 — Deterministic core loop (no rendering yet) — **done** (2026-08-28)

**Goal**: prove the ECS + deterministic scheduler + CLI + JSON-inspection loop end-to-end before spending any time on graphics.

- Cargo workspace scaffold per above.
- `engine-core`: wrap an existing ECS crate (default choice: `hecs` — minimal, archetype-based, no imposed app/plugin model; see [research/03, §2](../research/03-design-principles-for-agent-native-engines.md#2-ecs-architecture-over-deep-oop-inheritance)). Add a fixed-timestep scheduler on top and a single seeded RNG resource threaded explicitly through system calls (never `rand::thread_rng()` ambient access anywhere in engine or game code).
- `engine-cli`: skeleton binary with `engine test` wired to a trivial in-process simulation (e.g. a few entities with a `Position`/`Velocity` component pair and one system) — no scene file loading yet, just prove the loop and the CLI plumbing.
- `engine inspect --format json`: serialize full ECS world state (every entity's components) to JSON.
- `engine replay <recording>`: record an input+seed stream, re-run it deterministically, and dump state at any frame — validated with a test that runs the same recording twice and asserts byte-identical JSON output both times.

**Definition of done**: `engine test` runs a scripted scenario twice with the same seed and produces byte-identical `engine inspect` JSON output both times; a deliberately-introduced nondeterminism (e.g. an ambient RNG call) is caught by this test failing.

**Crates to evaluate**: `hecs` (default), `glam` (math), `clap` (CLI), `serde`/`serde_json` (state dumps), a seeded PRNG (`rand` with an explicit `SmallRng`/`ChaCha8Rng` instance, not the global generator).

**Implementation notes**: built as `crates/engine-core` + `crates/engine-cli` only — `engine-scene`/`engine-render`/`engine-assets`/`engine-physics`/`engine-script`/`engine-mcp` and `games/sandbox` remain unscaffolded until their own phases need them. Went with `ChaCha8Rng` over `SmallRng` and codified a hecs-iteration-order sorting rule; see [ADR-0002](decisions/0002-deterministic-rng-and-hecs-iteration-order.md). `cargo test --workspace` (16 tests) is green, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all -- --check` both pass.

---

## Phase 1 — Text scene format — **done** (2026-08-28)

**Goal**: move from hardcoded test scenarios to the text DSL described in [research/03, §1](../research/03-design-principles-for-agent-native-engines.md#1-scene-and-asset-data-formats-text-diffable-git-mergeable).

- Design the entity/prefab/system text format (starting point: TOML via `serde`/`toml`, one file per entity template, name-based references, no engine-recomputed counters stored inline — re-evaluate against a hand-rolled DSL only if TOML's expressiveness genuinely becomes a blocker, not preemptively).
- `engine-scene`: parse the format, load it into an `engine-core` world.
- `engine run <scene> --headless`: load a scene file, run N ticks, exit.
- Extend `engine inspect` to work against a loaded scene file, not just the Phase 0 hardcoded scenario.

**Definition of done**: a hand-written scene text file with a handful of entities loads, runs deterministically, and its state is inspectable/diffable exactly like Phase 0's hardcoded scenario. A round-trip test: edit one entity's starting values in the text file, confirm only the expected part of the JSON output changes.

**Implementation notes**: built as `crates/engine-scene` — a `SceneDef`/TOML parser plus a caller-supplied `ComponentRegistry`/`SystemRegistry` so the generic loader has no compile-time knowledge of `Position`/`Velocity`-style game components (mirrors the `ComponentDumper` fn-pointer pattern from Phase 0, in reverse). `engine-cli::registry` wires the existing `basic` scenario's component/system types into that registry rather than duplicating them; no `games/sandbox` crate yet (still deliberately deferred). Every scene-loaded entity gets an automatic `SceneName` component so `engine inspect` output is diffable by the name an author chose, not by hecs's internal entity id. `test`/`inspect`/`replay` were generalized around a `SimSource` enum (`Scenario(String) | Scene(PathBuf)`) so scene-file support reached every existing command, not just the new `run` subcommand; `Recording` files can now point at a `scene` path instead of a `scenario` name. See [ADR-0003](decisions/0003-text-scene-format.md). `cargo test --workspace` (28 tests) is green, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all -- --check` both pass.

---

## Phase 2 — Headless-first 3D rendering — **done** (2026-08-28)

**Goal**: get pixels on screen (or into a buffer) without ever requiring a window.

- `engine-render`: wgpu-based renderer targeting an offscreen texture first; a windowed mode (via `winit`) is a thin wrapper that presents the same offscreen frames to a swapchain, not a separate rendering path.
- Minimal 3D pipeline: camera, a mesh (start with hardcoded cube/plane geometry — glTF import comes in Phase 3), a basic unlit or simple-lit material. Full PBR is not a Phase 2 goal.
- `engine render <scene> --to <file.png>`: headless render of a scene to a still image.
- Golden-image test harness: render a known scene, compare against a checked-in reference image with a defined tolerance.

**Definition of done**: `engine render` produces a correct, deterministic PNG for a simple scene with no window/display server present (verify this explicitly, e.g. in a container with no `DISPLAY` set); a golden-image regression test passes.

**Implementation notes**: built as `crates/engine-render` — a `wgpu` pipeline restricted to `Backends::VULKAN` so it runs against Mesa's `lavapipe` software rasterizer with no GPU or display server (this environment needed `mesa-vulkan-drivers` installed; see [ADR-0004](decisions/0004-headless-rendering-backend.md)). `engine-core` gained its first first-class component, `Transform` (`glam::Vec3`/`Quat`, engine-core's first real use of `glam`); `engine-render` adds its own `Camera` (look-at target, not a rotation quaternion — easier to hand-author), `MeshRef` (hardcoded `Cube`/`Plane`), and `Material` (flat color) components, registered into `engine-cli`'s existing `ComponentRegistry` alongside Phase 1's `Position`/`Velocity`. Shading is simple-lit (one hardcoded directional light, Lambertian + ambient) per-face on the cube, not unlit, to prove the normal pipeline ahead of Phase 3's real assets. The golden-image test (`crates/engine-cli/tests/render.rs`) compares against a checked-in reference PNG with a fixed per-channel tolerance, not byte equality — cross-machine Mesa version drift is an accepted non-goal, the same shape of caveat ADR-0002 and the roadmap's own Phase 6 note already accept for `rapier3d`. `cargo test --workspace` (36 tests) is green, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all -- --check` both pass.

**Re-evaluation checkpoint, done**: `wgpu`'s abstraction level held up fine for a minimal offscreen pipeline — the friction was entirely API churn between tutorial-era `wgpu` and the current `30.x` release (renamed types like `TexelCopyBufferInfo`, `PollType`, `immediate_size`), not the abstraction itself being wrong. No reason found to go closer to native graphics APIs; revisit only if a concrete need (e.g. multi-threaded command recording, bindless resources) actually hits `wgpu`'s ceiling.

---

## Phase 3 — Asset pipeline

**Goal**: real content instead of hardcoded geometry.

- `engine-assets`: content-addressed binary asset store (hash-named files, referenced by hash/path from scene text files — mirrors glTF's JSON/binary split per [research/03, §1](../research/03-design-principles-for-agent-native-engines.md#1-scene-and-asset-data-formats-text-diffable-git-mergeable)).
- glTF import (via the `gltf` crate) as the standard interchange format for meshes/materials/animations — both because it's the industry-standard text+binary split and because it's what generative 3D asset APIs (Meshy, Tripo3D) export natively.
- Texture import via the `image` crate.
- `engine import <file.gltf>`: converts an external asset into the engine's content-addressed store and emits a scene-text-file reference block ready to paste into a scene.

**Definition of done**: a glTF file (e.g. a free sample asset) imports cleanly and renders correctly via `engine render`; re-importing the same file produces the same content hash (no spurious diff/churn).

**Implementation notes**: built as `crates/engine-assets` — a content-addressed store checked into git (`assets/<hash[0:2]>/<hash>`, git-object-store-style) plus glTF import via the `gltf` crate and texture import via `image` (see [ADR-0005](decisions/0005-asset-pipeline.md)). Import scope is deliberately narrow: one mesh/one primitive per glTF file (structured `ASSET_GLTF_UNSUPPORTED` error otherwise, same principle as Phase 2's single-camera requirement), base-color material only, no animation. A node's accumulated world transform is baked into the stored mesh at import time, which mattered immediately — both Khronos sample models used for fixtures carry a legacy Z-up-to-Y-up correction matrix on a wrapper node rather than the mesh node itself. `engine-render`'s `MeshKind` gained an `Asset(String)` variant and `Material` gained an optional `texture` field, both additive (no existing scene file needed changes); the shader now always samples a texture (a shared 1×1 white texture when a material has none), avoiding a branch for the untextured case. New `engine import <file>` subcommand (glTF or a loose image file) emits a pasteable scene-text-file fragment. `cargo test --workspace` (51 tests) + clippy + fmt all pass, including a CLI test that re-runs `engine import` against the same file and asserts byte-identical output and zero new files in the asset store — a direct proof of the DoD's "no spurious diff/churn."

**Re-evaluation checkpoint, done**: the registry design from ADR-0003 needed zero new mechanism to carry the new component fields (`MeshKind::Asset`, `Material.texture`) through scene files — they flow through the existing opaque `serde_json::Value` load/dump path untouched, the second phase in a row confirming that design scales. The main open question deferred rather than answered here is multi-part assets (more than one mesh/primitive per file); revisit once a real asset actually needs it rather than guessing at the shape now.

---

## Phase 4 — Scripting & hot-reload

**Goal**: close the edit-run-observe loop enough that iteration doesn't require a full rebuild for every change.

- Data/scene text files: hot-reload on save via a file watcher (`notify` crate) — no engine restart required to see a scene-file edit take effect.
- Content-level scripting: embed Lua via `mlua` for dialogue/quest/tuning logic, hot-reloadable with no rebuild, per [research/03, §6](../research/03-design-principles-for-agent-native-engines.md#6-scriptingextension-layer). Gameplay *systems* remain native Rust — Lua is for low-stakes content, not core logic.
- Native hot-reload for Rust systems is the highest-risk item in this phase (Rust doesn't make this easy). Timebox an evaluation of existing approaches (e.g. `hot-lib-reloader`-style dylib reloading) before committing engineering time; it's acceptable to ship Phase 4 with data/scene hot-reload and Lua hot-reload only, deferring native hot-reload if it proves to be a rabbit hole.

**Definition of done**: editing a scene text file or a Lua script while `engine run` is active takes effect without restarting the process; a deliberate mistake in a Lua script produces a structured, file/line-precise error rather than a silent no-op or an opaque panic.

**Implementation notes**: built as `crates/engine-script` — an `mlua`-backed `ScriptHost` sandboxed with `StdLib::ALL_SAFE` (`math.random`/`math.randomseed` explicitly overridden to error, since `ALL_SAFE` alone still leaves ambient unseeded randomness available; no RNG binding is exposed to scripts at all yet), reachable only through `engine-cli`'s orchestration layer — `engine-core`/`engine-scene` gained no new types or fields (see [ADR-0006](decisions/0006-scripting-and-hot-reload.md)). A new data-only `Script { path, function }` component is registered into the existing `ComponentRegistry` exactly like `Camera`/`Material`; `ScriptHost::dispatch` calls each scripted entity's function once per tick (in entity-id order, per ADR-0002) with its other components as a table (via `mlua`'s `serde` feature, reusing the same `ComponentDumper`/`ComponentLoader` Value-passthrough ADR-0003/0005 already validated), writing back whatever fields the function returns. `ComponentRegistry::loader`, previously `pub(crate)`, is now `pub` for this write-back path. Hot-reload (`engine run --scene --watch`) is one mechanism for both scene and script edits: any change to the scene file or a referenced `.lua` path (watched via `notify-debouncer-mini` on their parent directories, so editor temp-file+rename saves aren't missed) triggers a full rebuild of a fresh `Sim` and a full rerun of the same `--ticks` budget — there's no cheaper in-place patch path, since nothing in Weft yet has runtime state a rebuild would lose. Each run/reload prints one JSON (or human) event line; a `"watching"` event fires once the file watcher is actually armed, closing a real startup race (an edit made between the run finishing and `watch()` completing would otherwise be silently missed) that surfaced during testing. A reload error is always caught and reported (never allowed to kill the loop); the non-watch `run`/`test`/`replay` commands still hard-fail on a script error, same posture as any other bad scene. Native Rust hot-reload was evaluated and explicitly deferred (see ADR-0006) — no test game exists yet whose iteration loop it would actually improve. `cargo test --workspace` (58 tests) + clippy + fmt all pass, including new subprocess-driven tests (`crates/engine-cli/tests/watch.rs`, a new pattern for this repo since every prior CLI test was one-shot) that drive a live `engine run --watch` process through a scene edit, a script edit, and a broken-script edit, asserting the same process picks up each change and never crashes on the bad one.

**Re-evaluation checkpoint, done**: the ADR-0003/0005 Value-passthrough registry design scaled a third time with zero new generic mechanism — even bridging into a completely different language (Lua) via `mlua`'s `serde` feature needed no bespoke FFI bindings per component type, just the existing dump/load functions. The one real gap found only by writing the `--watch` integration tests (not by design review) was the watcher-arming race; fixed by adding an explicit `"watching"` readiness event, which is also a better CLI/agent contract than the race-prone alternative would have been. Open question deferred, not answered: whether scripts should ever get seeded-RNG access — revisit when a concrete script needs randomness, per ADR-0006.

---

## Phase 5 — Agent tool interface (CLI polish + MCP) — **done** (2026-08-31)

**Goal**: the actual point of this whole project — make the engine a good set of tools for an agent to use.

- Diagnostics pass across every CLI command built so far: every failure path gets a stable error code, the offending file/entity, and a plain-language description — audit against the anti-pattern called out in [research/03, §7](../research/03-design-principles-for-agent-native-engines.md#7-agent-tool-interface-design) (Unreal Blueprints silently no-op-ing on a bad request).
- `engine-mcp`: thin MCP server (Rust SDK: `rmcp`) exposing `run`/`test`/`inspect`/`replay`/`render`/`import` as typed tools, each a direct wrapper over the corresponding CLI/library call — no MCP-only logic.
- Write agent-facing documentation for the engine itself (an `AGENTS.md`/`CLAUDE.md` at the project root) describing the CLI contract, once it's stable enough to document.

**Definition of done**: an agent (this one) can build a trivial scene, run it, inspect its state, and diagnose a deliberately introduced bug using only the CLI/MCP surface — no reading engine source code required to accomplish that loop.

**Implementation notes**: the diagnostics pass turned out to be mostly an *audit* rather than new error-handling work — every command already funneled failures through `engine_cli::diagnostics::CliError` (`{code, message, context}`, `Serialize`), and every downstream crate already exposed a stable `.code()` on its own `thiserror` error enum. No panic-on-bad-input paths were found. The audit's real, permanent output is `crates/engine-cli/tests/diagnostics.rs`, which closes the one gap that *was* real: no prior test asserted the `--format json` error envelope actually parses as JSON with a stable `error.code` (existing tests only checked stderr substrings), plus a handful of failure paths existing tests didn't reach yet (malformed scene TOML, a scene's dangling script reference outside `--watch`, an ambiguous recording, a two-camera scene). Before `engine-mcp` could wrap `render`/`import` without duplicating their logic, both got the same "one core fn in `engine_cli`'s public lib surface" treatment `test`/`inspect`/`run`/`replay` already had (`render_scene`, `import_asset`) — see [ADR-0007](decisions/0007-cli-mcp-code-sharing.md), which also fixes the roadmap-text-vs-reality drift above: `build` was never a real CLI command (there are exactly six), so it's dropped from the tool list here and `engine-mcp` exposes the six real ones as `weft_run`/`weft_test`/`weft_inspect`/`weft_replay`/`weft_render`/`weft_import` (name-prefixed against ambiguity in a multi-server MCP client). Every tool returns `CallToolResult::structured`/`structured_error` — never a protocol-level `ErrorData` — so a domain failure reaches the calling agent as visible `{"error": {code, message, context}}` content, the identical envelope the CLI's own `--format json` prints; `crates/engine-mcp/tests/tools.rs` spawns the real `engine-mcp` binary as a subprocess (same posture as `engine-cli/tests/watch.rs`) and drives all six tools plus two deliberately bad inputs through `rmcp`'s own client transport — a direct regression test for this phase's own DoD. `AGENTS.md` (repo root) documents the resulting CLI/MCP contract for future sessions. `cargo test --workspace` (67 tests) + clippy + fmt all pass.

**Re-evaluation checkpoint, done**: the `run_and_dump`-style shared-core pattern (ADR-0003-era discipline, reaffirmed for `engine-mcp` by ADR-0007) held up for a fourth and fifth time with `render`/`import` — no new mechanism was needed, just moving existing logic one layer down. The one genuine judgment call was `import`'s CLI-vs-MCP divergence on `--out` (file write vs. always-return-the-fragment); documented rather than forced into false symmetry. No panics or unstructured failures turned up in the audit, which is itself a signal the Phase 0–4 discipline of routing every fallible operation through `CliError`/`thiserror` from the start (rather than retrofitting it) actually paid off — the "every bug found becomes a permanent regression test" rule from the ground rules above had already been followed closely enough that this phase found few bugs to convert.

---

## Phase 6 — Physics & fuller gameplay substrate — **partially done** (2026-08-31)

- `engine-physics`: integrate `rapier3d` behind engine-native component/system types (don't leak rapier's own types into scene files/gameplay code any more than necessary). — **done**
- Flag explicitly: `rapier3d`'s floating-point determinism is reliable across runs on the same machine/build but is **not** guaranteed bit-identical across different hardware/compiler versions. This is fine for the single-machine agent-loop use case now; revisit if/when multiplayer lockstep networking (Phase 8+) makes cross-machine determinism a hard requirement.
- Broaden the ECS component/system library toward an actual gameplay substrate (input handling, simple AI/behavior primitives, animation) as real test games in `games/` demand it — resist building speculative systems ahead of a concrete need. — **still open**, deliberately: no test game exists yet to demand any of this, same posture as every prior phase's "don't build ahead of a concrete need" deferrals.

**Implementation notes**: built as `crates/engine-physics`, wrapping `rapier3d` 0.35. The one real architectural gap this phase closed first: every system through Phase 5 was stateless between ticks (`SystemArgs` carried only `world`/`rng`/`tick`/`dt`), but rapier's body/collider sets need to persist across ticks within a `Sim`'s lifetime. `engine_core::Resources`, a small type-erased bag threaded through `SystemArgs` the same way `rng` already is, is the new extension point (see [ADR-0008](decisions/0008-physics-and-scheduler-resources.md)); `engine-physics`'s `PhysicsState` (rapier's own `PhysicsWorld` convenience struct plus an entity↔handle map) is its first occupant, lazily initialized on first use so no special init phase was needed anywhere else. A genuine surprise: rapier3d 0.35's public `math::Vector`/`math::Rotation` types are `glam` types (via a `glamx` re-export), not `nalgebra` as the roadmap bullet above assumed when it was written — but a *different*, semver-incompatible `glam` release (0.33, pulled in transitively) than the workspace's own pinned `glam` 0.29, so `engine_physics::convert` bridges the two explicitly rather than either pulling in `nalgebra` or fighting a version conflict. `RigidBody`/`Collider` are engine-native components (`BodyType::{Dynamic, Fixed}` only — `Kinematic` was left out rather than half-wired, since nothing drives a body's pose externally yet; `ColliderShape::{Box, Sphere}` only, mirroring the single-camera/single-mesh scoping precedent from Phases 2–3), registered into `engine-cli`'s existing `ComponentRegistry`/`SystemRegistry` exactly like every prior phase's components — the scene-file format needed zero new mechanism to carry them, the fourth phase running in a row to confirm that. A new hardcoded `physics-demo` scenario and a matching `tests/fixtures/scenes/physics_demo.toml` (a dynamic ball falling onto a fixed ground plane) exercise both the scenario and scene-file paths; `crates/engine-cli/tests/physics.rs` and `engine-physics`'s own unit tests cover free-fall, resting-on-a-plane convergence, a fixed body never moving, and same-seed/same-tick determinism (the CLI-level test only claims determinism on this machine/build, per the roadmap's own pre-accepted rapier caveat above). No `AGENTS.md`/`engine-mcp` changes were needed — physics rides on the existing `run`/`test`/`inspect`/`replay` operations as new components + one new system, not a new verb. `cargo test --workspace` (84 tests) + clippy + fmt all pass.

**Re-evaluation checkpoint, done**: the `Resources` extension point (this phase's one new piece of core mechanism) worked on the first design — no rework needed once `PhysicsState` was built against it. The scene-format/registry design from ADR-0003 held for a fourth consecutive phase with zero new mechanism. The gameplay-substrate bullet stays open on purpose; revisit once a real `games/` project exists to demand specific pieces of it, rather than guessing at the shape now.

---

## Phase 7 — Generative content integrations — **revised** (2026-09-01)

- ~~Wire Meshy and/or Tripo3D's REST APIs into `engine import` as an alternative asset source~~ — **rejected, not deferred**: the user does not want any external asset-generation API hardcoded into the engine; asset generation is a developer-side workflow, not an engine feature. See [ADR-0009](decisions/0009-asset-generation-workflow.md), which lands on two developer-facing patterns instead — an interactive agent+Blender-MCP workflow for creative/one-off assets, and headless Blender (`bpy`) scripting for deterministic/batch content — both producing plain glTF that flows through the existing, already-source-agnostic `engine import` (Phase 3). Neither pattern is built ahead of need; the first real prototype is deferred to whenever `games/sandbox` (Phase 8) needs a concrete asset. Human-authored art must work identically to generated content — this was never actually at risk given Phase 3's design, but is now an explicit constraint to hold onto.
- Evaluate NVIDIA ACE-style patterns for LLM-driven NPC dialogue/behavior as an optional runtime layer, per [research/02](../research/02-world-models-and-generative-tooling.md#5-npcdialogue-agent-patterns-nvidia-ace-are-mature-and-shippable). Not a core-engine dependency — an opt-in gameplay-layer feature. Still open; no test game exists yet to demand it.
- Explicitly deferred, not scheduled: any neural-world-model-based rendering layer (Genie/Oasis-style). Revisit per the "revisit when" criteria in [research/00](../research/00-synthesis-and-recommendations.md#layer-5--contentasset-pipeline-where-generative-ai-actually-plugs-in) — no sooner than a public, stable, controllable API exists for one of these models.

---

## Phase 8 — First test game (`games/sandbox`) — **partially done** (2026-09-01)

**Goal**: stand up the first real game built with Weft, so every deliberately-deferred "let real usage demand the shape" item (Phase 6's gameplay substrate, Phase 7's asset-generation prototype) has a concrete need to react to instead of being guessed at speculatively.

- Scaffold `games/sandbox` as a real crate/project using the engine, not a hardcoded `engine-cli` scenario. — **done**
- Build whatever minimal gameplay substrate the first playable milestone actually demands — input handling is the near-certain first piece, since nothing in the engine reads player input yet. — **done**: input handling (and, as a prerequisite it surfaced, a live/windowed run loop) landed; see implementation notes below.
- Prototype one of ADR-0009's two asset-generation patterns against a real asset this game needs, and record what was learned. — **done**: the headless-Blender-scripting pattern was prototyped against the "pillar" obstacle, then extended to a small deterministic prop kit (a second color/bevel variant of the same crate) — see the follow-up notes below.

**Definition of done**: something a person can run and interact with, built without adding engine capability that isn't demanded by this game. Met for the first milestone: `cargo run -p sandbox` (or `xvfb-run cargo run -p sandbox` in a headless environment) opens a window and lets a player roll a ball around an arena with WASD, using live physics and rendering.

**Implementation notes**: the first playable milestone — a physics playground (WASD rolls a ball around a walled arena with an obstacle pillar, `games/sandbox/scenes/playground.toml`) — needed far more than a new scene file: the engine had no windowed presentation, wall-clock pacing, or input capture at all (Phase 2's "windowed mode via winit" text was aspirational, never built; confirmed zero `winit` references anywhere pre-Phase-8). See [ADR-0010](decisions/0010-live-input-and-windowed-run-loop.md) for the full design: a narrow `engine_core::{Input, KeyCode}` reusing the `Resources` extension point from ADR-0008 with zero new mechanism; `engine-render`'s `gpu.rs` split into a persistent `GraphicsCore`/`RenderContext` (reused across frames, not rebuilt every call) plus a new `WindowRenderer` for `wgpu::Surface` presentation; a new `engine_cli::live::play` fixed-timestep-accumulator loop and `engine play` CLI command (CLI-only, no MCP tool, same posture as `--watch`); and `PhysicsState::apply_force`, the one new `engine-physics` API `games/sandbox`'s own `PlayerControl` component/system needed. `games/sandbox` itself gained both a `[lib]` and `[[bin]]` target (matching `engine-cli`'s own shape) and is the first crate outside `crates/engine-*` in the workspace — its `main.rs` builds an *extended* registry (`engine_cli::registry::components()` plus its own `PlayerControl` registration) with zero new registry mechanism, the concrete proof Phase 8 set out to get. A real, reproducible SIGSEGV was found and root-caused (via `gdb`) during this work — a Vulkan-loader concurrency bug in debug-utils object-labeling, unrelated to Weft's own logic but triggered much more often by the refactor's timing; fixed by disabling debug/validation `InstanceFlags` (ADR-0010 has the full account, kept deliberately honest about which of several attempted fixes was the real one). `cargo test --workspace` (90 tests) + clippy + fmt all pass; a `#[ignore]`d subprocess test (`games/sandbox/tests/play.rs`) drives the real binary through `--max-ticks` to a clean exit and was verified passing under `xvfb-run` (this sandbox environment needed `xvfb` plus a handful of X11 client libraries installed — a new environment prerequisite alongside ADR-0004's Mesa one).

**Re-evaluation checkpoint, done**: the `Resources` extension point (ADR-0008) and the `ComponentRegistry`/`SystemRegistry` caller-supplied-registry design (ADR-0003) both held on their first real test from *outside* `engine-cli` entirely, needing zero new mechanism — strong continued evidence for both. The one genuine gap these phases hadn't anticipated was rendering itself never having been built for reuse across frames (every phase through 2 only ever needed one-shot offscreen PNG export) — not a design mistake, just the first time a live loop actually needed it, exactly the "let real usage demand the shape" principle this phase exists to test.

**Bug found after first real play-testing, fixed same day**: the user tried the sandbox on their own machine and reported tapping a movement key sent the ball shooting all the way to the nearest wall instead of stopping when the key was released. Root cause: rapier's `add_force` does **not** clear itself after stepping (its own doc comment says a force "keeps being applied at every physics step until you change it or clear it") — `physics_step` never called `reset_forces`, so a single tick's `apply_force` call kept pushing the body every subsequent tick forever, not just the tick it was called on. `PhysicsState::apply_force`'s original doc comment asserted the opposite as fact, untested — a real design-review miss, not just a missing test. Fixed by calling `reset_forces` on every body at the end of each `physics_step`. Separately (and this alone would not have fixed the reported symptom, only bounded it), `RigidBody` gained scene-authorable `linear_damping`/`angular_damping` fields (defaulting to `0.0`, rapier's own default, so existing scenes/tests are unaffected) — without damping, a rolling sphere loses very little speed to plain contact friction and would still coast indefinitely once moving even with forces correctly single-tick. `games/sandbox/scenes/playground.toml`'s player ball now sets both to `4.0`. Two new regression tests in `engine-physics` (`apply_force_only_affects_the_tick_it_was_called_on`, `linear_damping_decelerates_a_body_once_no_force_is_applied`) and a rewritten `games/sandbox/tests/player_control.rs::releasing_the_key_lets_the_ball_decelerate` (measuring instantaneous per-tick speed at the right moments, not cumulative distance, which is misleading while the ball is still accelerating from rest) cover this permanently. `cargo test --workspace` (93 tests) + clippy + fmt all pass.

**Follow-up (2026-09-01, same day): camera-follow.** A second game-specific component/system, `games/sandbox/src/camera_follow.rs`'s `CameraFollow`/`camera_follow_system`, follows the same pattern `player_control` established (external-consumer-defined, registered onto engine-cli's base registry — no new engine mechanism). It queries for whichever entity has `PlayerControl` (stable-sorted by entity id, per ADR-0002, in case that's ever not unique) and positions the camera at a fixed offset from it each tick, with a separate `look_offset` for `Camera.target`; must run after `physics` in scene order so it reads the ball's post-physics position, not last tick's. `cargo test --workspace` (96 tests) + clippy + fmt all pass.

**Follow-up (2026-09-01, same day): first real asset import, prototyping ADR-0009.** The "pillar" obstacle (previously a plain hardcoded cube) is now `games/sandbox`'s first imported asset — a beveled crate mesh, procedurally generated by a new `tools/asset-gen/generate_crate.py` and exported as GLB via headless Blender (`blender --background --python ... -- --output ...`), then run through the existing, unmodified `engine import` and wired into `playground.toml` as `mesh = { asset = "<hash>" }`. This is ADR-0009's "revisit when" trigger firing exactly as anticipated, and it validates the decision: `engine-assets`/`engine-render` needed **zero changes** — the same source-agnostic import path Phase 3 built handles agent-generated content identically to hand-authored content, confirming ADR-0009's core premise. Verified visually correct (not just "imported without erroring") via a throwaway example rendering the live scene with the sandbox's own extended registry to a PNG — the crate appears at the right size/color/position next to the ball, walls, and camera-follow view (deleted after use; not a permanent tool, since nothing yet demands one).

Real friction hit, worth recording since it'll recur for the next asset too: this environment's Debian-packaged Blender needed `liblapack3`/`libblas3` (missing shared libs at Blender's own startup) and `python3-numpy` (Blender's bundled glTF exporter add-on imports `numpy`, and this packaging uses the *system* Python rather than bundling its own) installed before `--background` mode worked at all — neither was mentioned by ADR-0009's original research, which reasonably assumed a real developer's Blender install (from blender.org, which bundles its own complete Python+numpy) rather than a Linux distro package. Not a design problem, just a new environment-setup note in the same spirit as ADR-0004's Mesa driver and ADR-0010's Xvfb/X11 ones.

**Follow-up (2026-09-01, later still): parameterized the prototype into a small prop kit.** `tools/asset-gen/generate_crate.py` gained `--color`/`--bevel-width` arguments (defaulting to the original crate's exact values, verified byte-for-byte — re-running with no arguments still content-addresses to the same `9fa2a8c2...` hash as before). A second, deliberately distinct invocation (`--color 0.5 0.5 0.55 --bevel-width 0.08`, matching the walls' steel-grey) produced a genuinely different file, content-addressed to a new hash (`cfd8be50...`), imported into `games/sandbox/assets` and wired into `playground.toml` as a second obstacle, `pillar_steel`. This is the "prop kit" case ADR-0009 names as headless scripting's natural fit, now actually exercised rather than just described: the same script, same pattern, producing more than one deterministic variant. Verified visually via the same throwaway extended-registry render used for the first crate (built, run under `xvfb-run`, confirmed both crates render correctly side by side, deleted immediately after — still not a permanent tool). `cargo test --workspace` (96 tests) + clippy + fmt all pass, unaffected by this change (no new engine mechanism, same as the first prototype).

---

## Phase 9 — Entity despawn — **done** (2026-09-01)

**Goal**: close the "no entity is ever despawned" gap [ADR-0008](decisions/0008-physics-and-scheduler-resources.md) explicitly flagged and deferred — the Tier 1 roadmap called it "likely the single cheapest, most-leveraged item on this whole roadmap," blocking scripting's spawn/despawn access and any future trigger/pickup-removal gameplay.

- Add the actual despawn mechanism and prove it works end-to-end through the real CLI/scene surface. — **done**
- Evict `engine-physics`'s entity↔rapier-handle map when its owning entity is despawned, so it stops only ever growing. — **done**
- Wire a Lua scripting binding for despawn. — **not done, out of scope on purpose**: that's Tier 1's separate "Expanded scripting API" item, which needs its own RNG-binding/entity-query/input-access design alongside despawn access.

**Definition of done**: a scene file can despawn both a physics-free and a physics-attached entity, verified via `engine inspect`/`engine test`'s existing `--format json` output shrinking correctly, with no `engine-physics` handle leaked for the physics-attached one.

**Implementation notes**: the mechanism itself turned out to need almost nothing new — `Sim.world` is a raw `pub hecs::World` (hecs 0.10.5), and `hecs::World::despawn(entity)` was already callable from any system via `SystemArgs::world` with zero `Scheduler`/`Sim` changes; `inspect::world_to_json` already iterated only live entities and already sorted by `Entity::to_bits()` per ADR-0002, so it needed no changes either. The real, narrow gap was `engine-physics`'s `PhysicsState.bodies` map: `physics_step` gained a reactive `evict_despawned` scan (evicting in sorted-`to_bits()` order, consistent with every other order-sensitive pass in this codebase, even though the removal order isn't externally observable today) that calls rapier's `PhysicsWorld::remove_body` and drops the stale map entry, run at the top of every tick before the existing lazy-registration pass. See [ADR-0011](decisions/0011-entity-despawn-eviction.md) for the full design, including why a generic despawn-hook/event mechanism and a `Resources::remove<T>` API were both rejected as premature — `PhysicsState` is the only consumer that needs eviction today. Following Phase 6's precedent exactly (physics needed zero new CLI verbs), despawn rides the existing `run`/`test`/`inspect` commands: a minimal `DespawnAfter { ticks_remaining: u32 }` component + `despawn_after_system`, deliberately scenario-local (`crates/engine-cli/src/scenarios/despawn_demo.rs`, mirroring `basic.rs`'s pattern rather than `physics_demo.rs`'s reuse of natively-defined types) and registered into the shared `crate::registry` so it's still scene-authorable — not a permanent Lifetime/TTL engine feature. A new `despawn-demo` scenario and matching `tests/fixtures/scenes/despawn_demo.toml` spawn a fixed ground plane (control), a physics-attached ball with a 10-tick countdown, and a physics-free marker with a 3-tick countdown; `crates/engine-cli/tests/despawn.rs` asserts the marker and ball disappear from `inspect`/`run` JSON output exactly when expected while the ground remains, plus determinism for both the scene and scenario variants. A new `engine-physics` unit test (`despawning_an_entity_evicts_its_physics_body`) directly asserts the `bodies` map entry is gone after one tick post-despawn. `cargo test --workspace` (102 tests) + clippy + fmt all pass.

**Re-evaluation checkpoint, done**: no scheduler/`Resources`/scene-format mechanism needed to change — the fifth-or-sixth consecutive phase confirming the existing extension points (raw `hecs::World` access via `SystemArgs`, the `ComponentRegistry`/`SystemRegistry` pattern) generalize without rework. The one real design choice was scope discipline: keeping `DespawnAfter` a throwaway scenario-local proof rather than reaching for a permanent Lifetime/TTL feature, and explicitly not building the scripting binding or a generic despawn-hook mechanism ahead of a second concrete consumer — both deferred to the roadmap items that actually motivate them.

---

## Phase 10 — Expanded scripting API (RNG, despawn, entity queries) — **partially done** (2026-09-01)

**Goal**: close three of Tier 1's four named gaps in `engine-script`'s Lua bridge — a script could previously only read/write its own entity's components, with no randomness, no despawn access, and no way to see any other entity.

- `engine.random(lo, hi)` / `engine.random_int(lo, hi)`, drawing from the same seeded `EngineRng` the rest of the tick already uses. — **done**
- `engine.despawn()` (self) / `engine.despawn(id)` (any entity), building on Phase 9's despawn mechanism. — **done**
- `engine.query({"ComponentA", ...})`, a read-only cross-entity snapshot filtered by component presence. — **done**
- Input access (the fourth named gap). — **not done**: see below, a real architectural gap, not a scope cut.

**Definition of done**: proven the same way Phase 9 proved its own mechanism — through the real CLI/scene surface, not just crate-level unit tests. Met: `tests/fixtures/scenes/scripted_gameplay.toml` spawns a `collector` entity whose script (`collector.lua`) queries for every other `Position`-bearing entity and despawns any within range, plus a `fuse` entity whose script (`fuse.lua`) rolls a random countdown via `engine.random_int` on its first tick and self-despawns via `engine.despawn()` when it reaches zero; `crates/engine-cli/tests/scripted_gameplay.rs` asserts the in-range pickup is gone, the out-of-range one survives, the fuse entity is gone within a deterministic tick bound, the whole scene is byte-identical across two same-seed runs, and different seeds roll different fuse countdowns.

**Implementation notes**: see [ADR-0012](decisions/0012-expanded-scripting-api.md) for the full design. All three additions are exposed as an `engine` Lua table rebuilt fresh per `dispatch_one` call via `mlua::Lua::scope`, since the bound functions close over `ctx.world`/`ctx.rng` — borrows that only live for one `dispatch()` call, not the whole `ScriptHost`; `Cell`/`RefCell` let the several scoped closures share access safely. `DispatchCtx` gained a third lifetime and an `rng: &mut EngineRng` field; `engine-cli`'s `step_and_dispatch` threads `&mut sim.rng` through, so a scripted tick's full RNG draw order is native systems (scheduler order) then scripted entities (`to_bits()` order, per ADR-0002) — deterministic with zero new mechanism. `dispatch_one`'s self-input-table construction was factored into a shared `dump_entity` helper, reused by `engine.query` against the same `ctx.dumpers` list already threaded through — no `ComponentRegistry` changes needed for read-only queries. Entity ids cross the Lua boundary as `Entity::to_bits(): NonZeroU64` round-tripped through an f64 (safe to 2^53, a documented scope limit). A script's own entity id is now passed as a fourth, trailing `self_id` call argument — backward-compatible with the two pre-existing fixture scripts, which just ignore it. Building the first scene with two different script files active in one `ScriptHost` surfaced a real, pre-existing gap: `ScriptHost::load_file` defines every script's functions as Lua *globals*, so two scripts naming their function the same (both fixtures originally used `on_tick`) silently collide — routed around by giving each a distinct name (`collect`, `tick_fuse`), documented in ADR-0012 as a real footgun worth fixing before scenes commonly carry several scripts, not fixed here since nothing yet needs more than the two-script case that just proved it exists. `cargo test --workspace` (110 tests) + clippy + fmt all pass.

**Input access is not done, and not because it was cut for scope: implementing it surfaced that `engine-cli`'s live `play` loop (`games/sandbox`'s run path) never calls script dispatch at all.** `Script`-tagged entities are only ever dispatched by `run`/`test`/`inspect`/`replay`/`watch` today. Wiring dispatch into `play` is a real design question — dispatch timing relative to physics/rendering within a frame, whether native systems and scripts should both be able to react to input in the same tick — with no concrete script forcing an answer yet, so it stays open per Tier 1's own item text rather than being force-fit into this pass.

**Re-evaluation checkpoint, done**: `Lua::scope` worked on the first real attempt for binding host mutable state into Lua without `'static` — no rework needed, and non-lexical lifetimes handled releasing the `ctx.world` reborrow after the scope call with no explicit `drop()` required (clippy actually flagged an initial explicit `drop()` as unnecessary). The `ComponentDumper`-list-as-input mechanism (ADR-0003/0005/0006) generalized to cross-entity queries with zero registry changes, the sixth-or-seventh consecutive phase confirming that pattern. The multi-script-global-collision discovery is exactly the kind of gap this project's testing discipline exists to catch — found by writing a real two-script scene, not by design review.

**Follow-up (2026-09-01, later same day): the multi-script global collision was fixed, not left as a documented footgun.** Each loaded script now gets its own private Lua `_ENV` table (`mlua::Chunk::set_environment`), with a metatable `__index` falling through to the real globals for reads (stdlib, `engine.*`) while writes (a script's own `function`/variable definitions) land only on that script's table — collision-proof by construction, not by naming discipline. `tests/fixtures/scripts/collector.lua`/`fuse.lua` were reverted to both using `on_tick` (recreating the exact collision that motivated this fix) and every existing `scripted_gameplay.rs` assertion still passes; a new `engine-script` crate-level test, `two_scripts_with_the_same_function_name_do_not_collide`, is a direct regression test for the bug class. See ADR-0012's updated account. `cargo test --workspace` (111 tests) + clippy + fmt all pass.

---

## Phase 11 — Live script input access, and a generalized `KeyCode` — **done** (2026-09-01)

**Goal**: close Phase 10's one remaining open item — script input access — and, in the same pass, close the adjacent Tier 1 "generalize keyboard input" item, since the two are coupled: input access is pointless while `KeyCode` only covers WASD, and generalizing `KeyCode` is only worth doing now because this is what forced the `play`-loop wiring in the first place.

- Wire `ScriptHost::dispatch` into `engine-cli`'s live `play` loop, which never called it at all before this phase. — **done**
- Give scripts a way to read live keyboard state (`engine.key_held`). — **done**
- Generalize `engine_core::KeyCode` from its 6-variant WASD+Space+Escape set to a practical full keyboard set. — **done**

**Definition of done**: `engine.key_held(name)` is callable from a Lua script and observes the same `Input` a `play` session's native systems already read via `Resources`, proven without requiring a real window; `play`'s per-tick loop dispatches scripts using the same step-then-dispatch order every batch command already uses.

**Implementation notes**: see [ADR-0013](decisions/0013-live-script-input-and-generalized-keycode.md) for the full design. `DispatchCtx` gained a fourth lifetime and an `input: &Input` field; `step_and_dispatch` (used by `run`/`test`/`inspect`/`replay`) forwards a fixed `&Input::default()` since those paths have no live input source, while a new `step_and_dispatch_with_input` — a thin wrapper `step_and_dispatch` now delegates to — lets `live::play` pass its real, live `Input` through instead. `live.rs`'s `App` is now lifetime-parameterized (`App<'a>`, borrowing its caller's `ComponentRegistry`) and owns `dumpers`/`host` for its whole run rather than discarding them after the initial scene load; a new `engine_cli::build_script_host` helper (factored out of `SimSource::build_with_scripts`'s scan-for-`Script`-components logic) is shared by both the batch path and `play`, since `play` builds its `Sim` from caller-supplied registries rather than going through `SimSource`. `engine.key_held(name)` is bound in `dispatch_one`'s existing `lua.scope` block the same way `query` reads `ctx.dumpers` — a plain closure over `ctx.input`, no `Cell`/`RefCell` needed since it's read-only; an unrecognized name is a Lua runtime error, the same "surface a typo immediately" posture `engine.random`'s range validation already established. `KeyCode` grew from 6 variants to A–Z, `Digit0`–`Digit9`, arrows, `Enter`/`Tab`/`Space`/`Escape`, and left/right `Shift`/`Control`/`Alt`, with `live.rs`'s `map_key` gaining a matching arm per variant, checked directly against winit 0.30's `keyboard.rs` source rather than guessed. `cargo test --workspace` (114 tests) + clippy all pass; new coverage: two `engine-script` crate-level tests (`engine_key_held_observes_the_live_input_a_script_is_dispatched_with`, `engine_key_held_rejects_an_unrecognized_key_name`) construct a `DispatchCtx` directly with a non-default `Input` — the strongest proof, needing no window — plus one `engine-cli` fixture test exercising `engine.key_held` through the full batch `run_and_dump` path.

**Re-evaluation checkpoint, done**: the `Resources`/`ComponentRegistry`/`SystemRegistry` extension points (ADR-0003/0008) and `Lua::scope`'s closure-over-`ctx`-field pattern (ADR-0012) both generalized to a new consumer with zero new mechanism — the same result every phase since Phase 8 has confirmed, now for input specifically.

**Follow-up (2026-09-01, same day): `games/sandbox` got its first script, proving the mechanism above in practice, not just through fixtures.** `playground.toml` gained three gold pickups (`Transform`+`MeshRef`+`Material`+`Script`, no physics — purely script-driven) running new `games/sandbox/scripts/pickup.lua`: walk the ball close and hold E to collect (`engine.key_held`/`engine.query`/`engine.despawn` working together, the first content anywhere combining all three). This surfaced a real, previously-latent bug: `Script.path` has no scene-relative resolution, so it only ever worked because every prior caller (test harnesses) pinned its own CWD — `games/sandbox`'s binary never did, so `cargo run -p sandbox` would silently fail to find a script depending on the invoking directory. Fixed in `main.rs`: a user-supplied scene argument is resolved to an absolute path against the *original* CWD (`std::path::absolute`) before the process pins its own CWD to `CARGO_MANIFEST_DIR`, so behavior is now invocation-directory-independent. Proved three ways: a new `games/sandbox/tests/pickup.rs` (using a new `sandbox::registry()`, factored out of `play()` so tests build the exact `Sim` the live game uses) dispatches the real scene+script directly and asserts proximity+key-gated collection; the existing `#[ignore]`d `tests/play.rs` subprocess test, rerun under `xvfb-run`, confirms the real windowed loop ticks cleanly with all three pickup scripts dispatching every tick; a throwaway render (built, used, deleted) visually confirmed the pickups render correctly in the arena. See ADR-0013's follow-up section for full detail. `cargo test --workspace` (115 tests) + clippy + fmt all pass.

---

## Phase 12 — Text rendering and a minimal UI layer — **done** (2026-09-01)

**Goal**: close Tier 1's "text rendering + a minimal UI layer" item — `engine-render` had no glyph/font pipeline at all, so no HUD, debug overlay, menu, or dialogue box was possible. Picked by the user over audio, the animation pipeline, and Tier 2's physics substrate; the user then added a requirement mid-planning that arbitrary developer-supplied fonts had to work from the start, not as a deferred follow-up.

- A screen-space `Text` component, rendered as alpha-blended glyph quads appended to `engine-render`'s existing single pass (no second pass). — **done**
- Arbitrary developer-supplied fonts, imported via the existing `engine import` command and lazily rasterized/atlas-cached by content hash. — **done**
- One embedded fallback font so text renders with zero asset authoring. — **done**
- A concrete `games/sandbox` proof: a HUD pickup counter using a real imported custom font, not just the fallback. — **done**

**Definition of done**: `engine render <scene> --to out.png` and `engine play` both show `Text` entities identically (same shared `RenderContext::draw()` path both funnel through); a custom `.ttf`/`.otf` imported via `engine import` renders correctly, not just the embedded default; `games/sandbox`'s HUD reflects real pickup-collection state, not a static string.

**Implementation notes**: see [ADR-0014](decisions/0014-text-rendering-and-minimal-ui.md) for the full design and alternatives considered. New `crates/engine-render/src/text.rs` (`fontdue`-based rasterization, shelf-packed `R8Unorm` atlas, per-string layout) and `ui_shader.wgsl` (pixel-space-to-NDC vertex mapping, no matrix). `RenderContext` gained `font_cache: HashMap<String, GlyphAtlas>` (lazy, keyed by content hash, mirroring the existing `mesh_cache`/`texture_cache` pattern exactly) plus an eagerly-built `default_atlas`, a second alpha-blended/depth-always pipeline variant, and one new small uniform bind-group layout — the glyph atlas's texture bind group reuses the *same* `texture_bind_group_layout`/`sampler` the 3D pipeline already had, since an `R8Unorm` atlas fits that layout's shape. `extract_scene`/`draw()` both gained a `TextDrawable` path alongside the existing `Drawable` one, grouped by resolved font (a `BTreeMap` for ADR-0002-consistent deterministic ordering) so a multi-font HUD costs one draw call per font, not per entity. `engine-assets` gained `import_font` (raw bytes, content-addressed, no parsing — mirrors `import_texture`'s shape minus the decode/re-encode step) wired into `import_asset`'s existing extension dispatch as a `.ttf`/`.otf` arm; zero new CLI/MCP surface, since `engine import`/`weft_import` already handle any extension generically. `games/sandbox` gained a `Pickup` marker component and `hud_system` (both game-owned, same extension pattern as `PlayerControl`/`CameraFollow`), and the scene's `hud` entity uses a real imported font (`assets-src/PressStart2P-Regular.ttf`, OFL) rather than the embedded default, proving the custom-font path end-to-end, not just the zero-config one. `cargo test --workspace` (123 tests) + clippy + fmt all pass, including a new golden-image fixture (`render_text.golden.png`) exercising text alpha-blended over 3D geometry through the real `engine render` binary, plus crate-level coverage for the default-font path, the custom-font path, an unknown-font-hash structured error, and `hud_system` reflecting a real in-scene pickup collection via `sandbox::registry()` dispatch.

**Re-evaluation checkpoint, done**: the "lazy cache keyed by content hash, living on `RenderContext`" shape (established for meshes in Phase 3, textures in the same phase) generalized to fonts with zero new mechanism — the third consumer of that exact pattern. Reusing the existing `texture_bind_group_layout` for the glyph atlas (rather than adding a second texture-layout type) wasn't planned from the start; it fell out naturally once the atlas format was chosen as `R8Unorm`, which already satisfies that layout's `Float { filterable: true }` requirement.

---

## Phase 13 — Animation data pipeline — **done** (2026-09-01)

**Goal**: close Tier 1's last remaining item — no bone data in the vertex format, no glTF skin/animation import, no runtime skeletal playback — picked by the user over audio and Tier 2's physics gameplay substrate, and sequenced deliberately ahead of Tier 2's PBR/normal-map work since both touch the vertex format.

- New content-addressed `SkinData`/`Skeleton`/`AnimationClip` asset types, sibling to (not folded into) `MeshData` — every existing stored mesh's content hash is untouched. — **done**
- glTF skin/animation import (at most one skin, one animation per file), plus a correctness fix: a skinned mesh's own node transform is no longer baked into stored vertex positions (only joint transforms matter for skinning, per the glTF spec — ADR-0005 decision 4 didn't anticipate this case). — **done**
- A new `engine-anim` crate: `Animator` (scene-authorable) and a pure, deterministic `sampling::sample()` doing piecewise-linear TRS interpolation, composed root-first into world matrices then multiplied by inverse bind matrices. — **done**
- GPU skinning in `engine-render`: a third shader/pipeline pass, a storage-buffer joint-matrix palette (no compile-time max joint count), `MeshRef.skin` selecting the skinned draw path. — **done**
- Blending, state machines, multiple simultaneous clips, root motion, and IK — **not done, out of scope on purpose**, per the tier item's own text; explicitly named in ADR-0015's "revisit when" as Tier 3+ work.

**Definition of done**: proven the same way every prior phase proved its own mechanism — through the real CLI/scene surface, not just crate-level unit tests. Met: a hand-built two-joint fixture (`crates/engine-assets/tests/fixtures/skinned.gltf`) imports into skin/skeleton/clip hashes; a scene wiring `MeshRef.skin` + `Animator` + the `"animation"` system produces a `JointPalette` whose forearm-joint matrix at tick 30 (0.5s) matches a hand-derived 45°-rotation-composed-with-inverse-bind-matrix computation exactly; `engine render` on the same scene visibly bends the mesh (741 of 40000 pixels differ between the rest pose and the 0.5s pose), pinned as a new golden-image fixture; and the whole run stays byte-identical across reruns at the same seed, and — a strictly stronger property specific to this system, since clip sampling never touches the RNG — across *different* seeds too.

**Implementation notes**: see [ADR-0015](decisions/0015-animation-data-pipeline.md) for the full design, including one real mid-implementation correction: `JointPalette` was originally planned to live in `engine-anim` alongside `Animator`, but building the actual `engine-render` integration surfaced that this would force a new `engine-render → engine-anim` dependency edge purely to name one Rust type (hecs matches components by `TypeId`). It moved to `engine-core` instead, alongside `Transform` — the exact same "produced by simulation, consumed by rendering" relationship `Transform` already has with `engine-physics`, now generalized to a second producer. `engine_core::AssetsDir`, a new `Resources` entry, had to reach `test`/`run`/`inspect`/`replay` (previously only `render`/`play`/`import` carried an assets directory at all) since `animation_step` is the first per-tick *simulation* system needing read access to the content store — every existing call site (~15+ tests, `watch.rs`, `render_scene`) kept compiling unchanged via default-`"assets"`-delegating wrappers alongside new `*_with_assets_dir` siblings, mirroring ADR-0013's `step_and_dispatch`/`step_and_dispatch_with_input` precedent exactly. A `JointOrdering` helper in `gltf_import.rs` reorders `skin.joints()` (which carries no ordering guarantee) into `Skeleton`'s required root-first order via a stable BFS from root joints. The skinned GPU path is the third instance of "second shader + second pipeline appended to one pass" (after ADR-0014 established the pattern for text) and its `skin_cache` is the fourth instance of the lazy-cache-by-hash shape `mesh_cache`/`texture_cache`/`font_cache` already established. A skinned mesh with no `JointPalette` yet (e.g. `MeshRef.skin` set with no `Animator`/`"animation"` system wired up) falls back to an ordinary static draw in bind pose rather than guessing a joint count or hard-failing. An unresolvable skeleton/clip hash inside `animation_step` panics with a clear message rather than silently no-oping — `System = fn(&mut SystemArgs)` has no `Result`-returning path to produce this codebase's usual structured error through, so a loud panic is the closest available equivalent; a missing `AssetsDir` entirely (no asset store configured) *is* a legitimate silent no-op, the same posture `PhysicsState::apply_force` already has for a missing body handle. The test asset was hand-built (a minimal JSON+binary-buffer glTF), not Blender-generated, so the exact expected numeric output could be derived by hand rather than inspected after the fact — `games/sandbox` integration and a richer Blender-generated rig are deliberately deferred to when the game has a concrete need for a real animated prop, following `generate_crate.py`'s established precedent. `cargo test --workspace` (137 tests) + clippy + fmt all pass.

**Re-evaluation checkpoint, done**: the `Resources`/`ComponentRegistry`/`SystemRegistry` extension points and the lazy-cache-by-hash pattern both generalized to animation with zero new mechanism — only `AssetsDir` and the skinned vertex/pipeline/shader trio were genuinely new machinery this phase needed. The `JointPalette` placement correction is exactly the kind of "let real implementation reveal the better approach" this project's own practice section asks for — caught by actually building the cross-crate integration, not by design review up front.

---

## Phase 14 — Audio playback baseline — **done** (2026-09-01)

**Goal**: close Tier 1's last remaining item, and Tier 1 entirely — zero audio code existed anywhere in the workspace. Picked by the user over three Tier 2 candidates (multi-mesh import, the physics gameplay substrate, PBR materials/lighting).

- A content-addressed wav/ogg import path in `engine-assets`, mirroring the font importer's raw-bytes-verbatim shape. — **done**
- One-shot SFX via a new `engine.play_sound(clip, volume)` Lua binding. — **done**
- Looping music via a new scene-authorable `AudioSource` component. — **done**
- A minimal master/music/sfx mixer, authored via a new scene-format `[audio]` table. — **done**
- `engine mix`, audio's offline/deterministic equivalent of `engine render`, plus a graceful (never-crashing) live device path for `engine play`. — **done**
- Spatial/3D audio, pause/resume-after-start, real-time fades, dynamic music layering, streaming large files — **not done, out of scope on purpose**, per the tier item's own text and ADR-0016's "revisit when".

**Definition of done**: proven through the real CLI/scene surface, the same discipline every prior phase held to. Met: `engine import` accepts `.wav`/`.ogg` and emits a pasteable `AudioSource` fragment; a fixture scene combining a looping `AudioSource` and a scripted one-shot mixes down via `engine mix` to a WAV matching a committed golden fixture byte-for-byte, and reproduces identically across two runs at the same seed/ticks; `cargo run -p sandbox` (this sandbox has no real ALSA device) prints a warning and exits cleanly rather than crashing; `games/sandbox`'s `pickup.lua` fires a real vendored CC0 sound effect (`assets-src/pickup.ogg`, via Kenney) on every collect.

**Implementation notes**: see [ADR-0016](decisions/0016-audio-playback-baseline.md) for the full design, including a real mid-implementation correction caught by a throwaway spike rather than assumed: `kira::MockBackend` (the originally planned mechanism for sharing one mixing implementation between the offline and live paths) turns out to expose no public way to read rendered samples back out at all. The actual design instead shares just the *decode* step (`kira::sound::static_sound::StaticSoundData::from_cursor`, pure-Rust via `symphonia`, no system codec libraries) between a full `kira::AudioManager<CpalBackend>` for the live path and a small hand-rolled `Mixdown` (linear-interpolation-resampled voice summing) for the offline path — new `crates/engine-audio` crate, mirroring `engine-physics`/`engine-anim`'s "dedicated crate off `engine-core`/`engine-assets`" shape. New `engine_core::AudioSettings`/`SoundEvent`/`SoundEventQueue` live alongside `Transform`/`JointPalette` for the same "producer and consumer need a shared ancestor crate" reason ADR-0015 established. `engine_script::DispatchCtx` gained a `resources: &mut Resources` field (previously absent) so `engine.play_sound` can queue an event for `audio_step` — a system, so this always lands one tick later, the same category of lag `games/sandbox`'s `hud_system` already accepts. `audio_step` (registered as `"audio"`, opt-in like `"physics"`/`"animation"`, not auto-run) writes a dumpable `SoundsPlayed` component every tick unconditionally, regardless of whether any real backend exists — this is what lets batch commands (`test`/`inspect`/`run`/`replay`) observe "which sounds fired" without ever opening a device. One `AudioState` resource (`pub backend: Option<AudioBackend>` alongside a private decode/started cache, mirroring `PhysicsState`'s public-`world`/private-`bodies` shape) avoids needing two disjoint mutable borrows from one `Resources` bag at once. `engine mix` interleaves `Mixdown::render(dt)` with `step_and_dispatch` every tick (audio unfolds across the whole run, unlike `render_scene`'s batch-then-snapshot shape) and is the 7th CLI/MCP operation (`weft_mix`); `AGENTS.md` and `engine-mcp`'s tool-count doc comments were both updated. This sandbox needed `sudo apt-get install -y libasound2-dev` for `cpal` to compile at all (a real system-dependency note, same category as `mesa-vulkan-drivers`/`xvfb`/Blender's `numpy` need from earlier phases) but explicitly did not need `libdbus-1-dev`/RTKit, since kira's real-time-thread-priority features were disabled via `default-features = false`. `cargo test --workspace` (153 tests) + clippy + fmt all pass, including new unit tests for the mixer's arithmetic (silence, volume scaling, looping wraparound, clamping, and a determinism-repeat check) and a golden-WAV CLI integration test.

**Re-evaluation checkpoint, done**: the offscreen-vs-live split established for rendering (ADR-0004/0010) generalized cleanly to audio, but not exactly as planned — the `MockBackend` gap is a concrete instance of this project's own practice of re-evaluating a decision once real implementation contradicts it, not treating the approved plan as fixed once a spike showed it wouldn't work as expected.

---

## Phase 15 — Physics gameplay substrate — **done** (2026-09-03)

**Goal**: close Tier 2's "Physics gameplay substrate" item — the sandbox's rolling ball proved basic dynamics worked, but `PhysicsState` exposed only `apply_force`, `BodyType`/`ColliderShape` covered `Dynamic`/`Fixed` and `Box`/`Sphere` only, and nothing resembled a character controller, sensor trigger, raycast, or kinematic body.

- Capsule collider + `KinematicPositionBased` bodies + `Entity ↔ ColliderHandle` bookkeeping. — **done**
- Collision groups/filtering (`Collider.membership`/`filter`, raw `u32` bitmasks) + poll-based sensor overlap queries (`PhysicsState::overlapping`, `engine.overlapping()`). — **done**
- Raycast queries (`PhysicsState::cast_ray`, `engine.raycast()`), an engine-native `RaycastHit` never leaking a raw rapier type. — **done**
- A kinematic character-controller mechanism (`PhysicsState::move_character`, wrapping `rapier3d::control::KinematicCharacterController`). — **done**
- Three sandbox proofs: a kinematic moving platform (`games/sandbox/src/moving_platform.rs`); pickups switched from hand-rolled distance math to real sensor triggers; the player rewritten from a force-driven sphere to a real capsule character controller (WASD + jump, wall sliding, ground snapping). — **done**
- Velocity-based kinematic bodies, a generic Lua-exposed shape-cast, scene-authorable character-controller tuning, a named collision-layer registry, and a dedicated capsule render mesh (the sandbox player is still a `sphere` mesh scaled into an ellipsoid) — **not done, out of scope on purpose**, called out explicitly in [`tier-2-visual-and-gameplay-realism.md`](https://github.com/nicholasyoder/weft/blob/80481bc/docs/roadmap/tier-2-visual-and-gameplay-realism.md#physics-gameplay-substrate---done-2026-09-03) so they aren't silently lost.

**Definition of done**: proven through the real CLI/scene/live-play surface, not just crate-level unit tests. Met: `games/sandbox`'s `playground.toml` has a live moving platform, sensor-based pickups, and a capsule player all exercised in the real `engine play` loop under `xvfb-run`; `cargo test --workspace` reached 191 tests, clippy `-D warnings` and fmt both clean throughout all phases.

**Implementation notes**: see [ADR-0018](decisions/0018-physics-gameplay-substrate.md) for the full design record, including the alternatives rejected (velocity-based kinematics, a named-layer registry, event-channel sensors, per-entity character state on `PhysicsState` instead of as a component) and a real rapier gotcha found and permanently documented, not just worked around: registering a kinematic character's first pose in exact zero-gap contact with a surface hits a degenerate case in rapier's shape-cast TOI solver, causing small per-tick downward `move_character` calls to leak through indefinitely (unbounded sinking) instead of blocking cleanly — a real initial gap avoids it entirely, and the fix is documented directly on `PhysicsState::move_character`'s doc comment (`crates/engine-physics/src/character.rs`) so it isn't rediscovered from scratch. `games/sandbox`'s real player spawn was never at risk (it already spawned well above its resting height); only the test suite's convenience shortcut of spawning fixtures exactly at rest hit it. Planned and verified with the same discipline `debt-cleanup-plan.md` established: each of the plan's 8 phases landed as its own reviewable, full-gate-clean commit, with rapier APIs verified against the pinned `rapier3d = "0.35.3"` source in the local cargo registry cache rather than assumed from memory before being used in a plan.

---

## Phase 16 — PBR materials, multi-light, shadow mapping, and per-frame pooling — **done** (2026-09-04)

**Goal**: close Tier 2's last four visual-realism items — `Material` was a flat base color plus one optional texture ("Full PBR is not a goal," per its own doc comment), the shader hardcoded identical Lambertian-plus-flat-ambient math against a single `const LIGHT_DIR` in `gpu.rs` (not a component, not scene-authorable), `Vertex`/`SkinnedVertex` carried no tangent (normal mapping structurally blocked), and no shadow pass existed. Also closed `known-issues.md`'s long-flagged "`draw()` allocates a fresh uniform buffer + bind group per drawable every frame" debt item, whose own text named this arc's shadow pass as the trigger to revisit it.

- Metallic-roughness PBR material model (Cook-Torrance GGX/Schlick-Fresnel/Smith-visibility BRDF), with matching glTF import support. — **done**
- Metallic-roughness texture import and per-pixel sampling. — **done**
- Normal mapping: a new sibling `TangentData` asset type, CPU-side tangent generation on import, an unconditional vertex-format tangent field. — **done**
- A scene-authorable `Light` component (directional/point, up to 4 per scene) replacing the hardcoded light constant, feeding a real multi-light shader loop. — **done**
- A depth-only shadow-map pass for one directional shadow-casting light per scene (2048×2048, fixed orthographic volume, no cascades). — **done**
- Per-frame uniform-buffer/bind-group pooling: three entity-keyed pools (main-pass `Uniforms`, shadow-pass `Uniforms`, and one joint-matrix pool shared by both passes) replacing a fresh allocation per drawable per pass per frame; the lights bind group now built once, not recreated every `draw()` call. — **done**
- Spot lights, more than 4 lights/one shadow caster, point-light shadows, cascaded/scene-fitted shadow volumes, per-object shadow-casting opt-out, soft/PCF shadow filtering, environment/IBL lighting, and exploiting Phase 6's pooling from the one-shot render paths — **not done, out of scope on purpose**, called out explicitly in [`tier-2-visual-and-gameplay-realism.md`](https://github.com/nicholasyoder/weft/blob/80481bc/docs/roadmap/tier-2-visual-and-gameplay-realism.md#shadow-mapping---done-2026-09-04) so they aren't silently lost.

**Definition of done**: proven the same way every prior phase proved its own mechanism — through the real CLI/scene surface, not just crate-level unit tests. Met: `games/sandbox`'s `playground.toml` authors a real shadow-casting directional "sun" `Light`, visually confirmed via a throwaway render showing correctly-shaped shadows under the player, both prop pillars, the moving platform, and the pickups; every golden-image fixture affected by a BRDF/lighting/shadow change was regenerated and visually reviewed each phase, while Phase 6's pooling change (a pure allocation-pattern refactor) left every golden image byte-identical; `cargo test --workspace` reached 224 tests, clippy `-D warnings` and fmt both clean throughout all 6 implementation phases.

**Implementation notes**: see [ADR-0019](decisions/0019-pbr-lighting-and-shadows.md) for the full design record, including the alternatives rejected (unbounded storage-buffer lights, a bind group per texture/shadow resource, tangents as a `MeshData` field, requiring at least one authored `Light`, cascaded/scene-fitted shadow volumes) and two real gotchas found during implementation, not just worked around: a fixed per-vertex tangent fallback (Phase 3) can land exactly parallel to a real geometric normal, degenerating the shader's Gram-Schmidt orthogonalization to a zero-length/NaN tangent even with no normal map bound — fixed by deriving the fallback from each vertex's own normal instead of a hardcoded direction; and a rasterizer-level shadow-pipeline depth bias (Phase 5), meant to fight shadow acne, instead eroded most of a real shadow's silhouette wherever a grazing light ray only clipped a shallow occluder depth — fixed by moving all bias to the fragment shader's comparison-depth offset instead, with the shadow pipelines themselves using no rasterizer bias at all. Both are now permanent doc comments at their source (`tangent.rs`'s `arbitrary_orthogonal`, `gpu.rs`'s `shadow_bias` local, and both shaders' `SHADOW_BIAS` constant), not just recorded in the ADR. Planned and verified with the same discipline `physics-substrate-plan.md`/`debt-cleanup-plan.md` established: each of the plan's 7 phases landed as its own reviewable, full-gate-clean commit, wgpu/naga/bincode APIs verified against the pinned crate versions in the local cargo registry cache rather than assumed from memory before being used in the plan.

---

## Phase 17 — `games/sandbox` expansion: bigger arena, multi-light, PBR variation, raycast-gated lever, normal-mapped obstacles — **done** (2026-09-04)

**Goal**: a capability audit against `games/sandbox`'s own scene found four engine features that had landed in recent phases but had zero footprint in the one real game — point lights (Phase 16 wired up to 4 per scene; the scene authored exactly one directional light), PBR roughness/metallic variation (every `Material` left at the matte default), normal mapping (the whole tangent-generation import pipeline existed but no sandbox asset had ever shipped a normal map), and `engine.raycast` (exposed to Lua and covered by `engine-physics` unit tests, but never called from any live script). Separately, the user asked to make the play area itself bigger with more obstacles.

- The arena grew from a 20×20 walled square to 34×34, split by an interior partition into a main area and a smaller back room, plus a second moving platform on a different axis/period, three more crate/steel-mesh obstacle instances, and two more pickups (5 total) so the back room actually holds something. — **done**
- `SHADOW_ORTHO_HALF_EXTENT`/`SHADOW_FAR` (`crates/engine-render/src/gpu.rs`) bumped from 10.0/30.0 to 26.0/60.0 to cover the larger arena — ADR-0019 named exactly this as the trigger for the shadow frustum breaking; this widens the existing fixed frustum, it does not make it scene-bounds-fitted or cascaded, both still open per that ADR. `tests/fixtures/scenes/render_shadow.golden.png` regenerated and visually reviewed (a small pixel drift from the wider frustum, same shadow shape). — **done**
- Every obstacle authors explicit `Material.roughness`/`.metallic` instead of the matte default — wood crates rough/non-metallic, the "steel" pillars actually metallic for the first time, the new gate low-roughness/mid-metallic. — **done**
- Two point `Light`s (a warm one over the back room, a cool one over the platform area) join the directional sun — first live use of point lights in `games/sandbox`, still under the 4-light cap. — **done**
- A `Gate`/`lever` mechanic (`games/sandbox/src/gate.rs`, `scripts/lever.lua`): holding E near the lever casts a real `engine.raycast` from the lever toward the player and only despawns the gate (found via `Gate`'s marker component, not a hardcoded id) when that ray reports the player as the unobstructed hit — a real line-of-sight check, distinct from `pickup.lua`'s `engine.overlapping` proximity check. First live use of `engine.raycast` in `games/sandbox`. — **done**
- A procedural normal map for the crate/steel-pillar obstacles: `tools/asset-gen/generate_crate.py` gained `--normal-map`, generating a cosine-ripple heightfield and converting it to a tangent-space normal-map image entirely with bpy's own pixel buffer (no PIL/numpy, no external API) via central-difference gradients, packed into the exported GLB so `engine import` picks it up as a real `normal_texture`/`tangent` pair. — **done**
- Velocity-based kinematics, a Lua-exposed shape-cast, scene-authorable character-controller tuning, a named collision-layer registry, spot lights, more than 4 lights/one shadow caster, point-light shadows, cascaded/scene-fitted shadow volumes, environment/IBL lighting, and multi-mesh/multi-part asset import — **not done, out of scope on purpose**, unchanged from Tier 2's own open list; nothing here needed any of them.

---

## Phase 18 — Multi-mesh / multi-primitive glTF import — **done** (2026-09-04)

**Goal**: lift `engine import`'s ADR-0005 scope limit of one mesh/one primitive per glTF file, ranked by the 2026-09-04 Tier 2 reprioritization audit above the remaining lighting work — a scene already looks reasonable under one directional sun, but couldn't contain a normal composite prop or character at all.

- `engine_assets::import_gltf` walks the default scene graph once (`collect_mesh_nodes`), collecting every node that references a mesh — any number of meshes, any number of primitives per mesh — instead of hard-erroring past one of either. — **done**
- Each primitive imports as its own `ImportedPart` (mesh + metallic-roughness PBR material); `ImportedAsset` is now `{ parts: Vec<ImportedPart>, skeleton_hash, clip_hash }`. `engine import`'s emitted fragment stays byte-identical to before for the single-part case, and emits one `[[entity]]` block per part (plus a short comment) for a multi-part file — this engine has no parent/child transform component, so siblings are placed as a group by giving them all the same `Transform`. — **done**
- At most one mesh node per file may still carry a glTF skin (unchanged from ADR-0005/ADR-0015), and a mesh referenced by more than one node (instancing) is a new structured `ASSET_GLTF_UNSUPPORTED` error rather than a silent first-match. — **done**
- `ImportResult`/`weft_import`'s MCP response: `mesh_hash`/`skin_hash` → `mesh_hashes`/`skin_hashes` (breaking rename, no compatibility shim). — **done**
- A multi-part skinned character (independently-movable parts, or several skinned siblings kept in animation lockstep) — **not done, out of scope on purpose**, no concrete consumer yet; see ADR-0020's "Revisit when".

**Definition of done**: `cargo test --workspace` green including new fixtures (`multi_mesh.gltf`, extending `multi_primitive.gltf`'s test from an error case to a positive one, `duplicate_mesh_reference.gltf` for the new instancing rejection) and a new render golden (`render_imported_multi.toml`/`.golden.png`) proving two sibling entities imported from one file both draw correctly at their file-baked relative offset — the same real-CLI-surface bar every prior phase held itself to, not just crate-level unit tests.

**Implementation notes**: see [ADR-0020](decisions/0020-multi-mesh-gltf-import.md) for the full design record, including why a parent/child transform component and multi-part-skinned-animation sync were both deliberately deferred rather than built speculatively.

**Definition of done**: proven live, not just in tests. Met: `xvfb-run cargo test -p sandbox --test play -- --ignored` runs the full expanded scene through the real windowed loop end-to-end; a throwaway offscreen render (`sandbox::registry()` + `engine_render::render_scene_to_png`, since `engine render`'s CLI hardcodes the base registry and doesn't know `Gate`/`PlayerControl`) visually confirmed the larger arena, the partition/gate/lever layout, both moving platforms, and — after finding and fixing a real bug (below) — the normal map's cosine ripple actually shading both visible crate faces differently under the sun; `cargo test --workspace` reached 227 tests, clippy `-D warnings` and fmt both clean.

**Implementation notes**: a real gotcha, found and permanently documented rather than silently worked around: `bpy.types.Image.colorspace_settings.name = "Non-Color"` must be set *before* `image.pixels` is assigned, not after — setting it afterward silently resets the image back to a blank generated buffer, discarding every pixel just written. This was caught only because the exported normal-map's content hash stayed identical across two runs with drastically different heightfield amplitudes, which shouldn't happen — chasing that down (comparing raw pixel readbacks at each step, not just final file hashes) found the real cause instead of shrugging it off as "normal mapping must just be too subtle to see." The fix and the reasoning are now a permanent comment on `generate_crate.py`'s `add_normal_map`. Two lever tests (`tests/lever.rs`) needed a per-entity solid (non-sensor) collider as the raycast target and reused `pickup.rs`'s "load the real scene through `sandbox::registry()`, step physics for real, dispatch scripts directly" style exactly; `tests/pickup.rs`'s `pickup_count` helper (renamed `scripted_entity_count`) had to stop assuming every `Script`-tagged entity was a pickup once the lever added a second kind. The wood-crate normal map's first design (sharp grooves at discrete plank seams, matching the visual reference of real plank crates) turned out to only affect a couple of near-saturated pixels per seam regardless of depth — invisible at typical in-game viewing distance; switched to a continuous cosine ripple across the whole face instead, which reads clearly from across the arena. No new ADR: nothing here is a new engine-architecture decision, only wiring together capabilities ADR-0018/ADR-0019 already designed — `git log` and this entry are the permanent record.

---

## Phase 19 — Hemisphere ambient lighting — **done, hemisphere-only** (2026-09-10)

**Goal**: close Tier 2's last open visual item, reprioritized above spot lights/more-lights by the 2026-09-04 audit — the flat `ambient = 0.15 * base_color.rgb` placeholder gave metallic surfaces in shadow zero directional/environment response, reading as near-black. A full cubemap/prefiltered-IBL system was scoped out up front: the skinned pipeline is already at wgpu's confirmed 4-bind-group ceiling, and `engine-assets` has no HDR/equirect import path at all (`import_texture` round-trips everything through 8-bit PNG).

- `Lights`' GPU-side uniform (Rust + both `shader.wgsl`/`skinned_shader.wgsl` mirrors) grew two `vec4` fields — `ambient_sky` (rgb + overall intensity) and `ambient_ground` (rgb) — appended after the existing padding, which already sat on a 16-byte boundary. Zero new bind groups, zero new textures. — **done**
- `fs_main` (both shaders) replaced the flat ambient line with a Fresnel/metallic-weighted hemisphere term: the shading normal's up-component blends sky/ground color, then the existing `fresnel_schlick` splits it into a diffuse term (zeroed for full metals) and a specular/reflection-like term (base-color-tinted for metals, non-zero even with no direct light). This is the actual fix for the near-black-in-shadow case. — **done**
- New scene-authorable `[environment]` table (`sky_color`/`ground_color`/`intensity`), same shape as `[audio]`: `EnvironmentSettings` lives in `engine-types` (producer `engine-scene`, consumer `engine-render`, same relationship `AudioSettings` has with `engine-audio`). `games/sandbox`'s `playground.toml` authors one. — **done**
- New plumbing, not reuse of an existing path: every rendering entry point (`extract_scene`, `render_scene`, `render_scene_with_context`, `draw_to_surface`, `render_scene_to_png`, `WindowRenderer::render`) gained an `environment: EnvironmentSettings` parameter — unlike `AudioSettings`, no render function previously received `Sim.resources` at all. — **done**
- Real reflective/prefiltered IBL (mirror-like reflections of actual scene content, roughness-aware prefiltering, ambient occlusion) — **not done, out of scope on purpose**, see [ADR-0021](decisions/0021-hemisphere-ambient-lighting.md)'s "Revisit when".

**Definition of done**: proven through the real CLI/scene surface, not just unit tests. New `render_ambient_environment.toml`/`.golden.png` fixture (a metallic, low-roughness sphere with visibly distinct, saturated sky/ground colors authored) visually confirmed through a throwaway higher-resolution render before committing the golden — the sphere's sun-facing side shows a bright specular highlight, its shadowed/back side clearly reads sky-blue-tinted near the top and ground-brown-tinted near the bottom instead of flat near-black. Every pre-existing ambient-lit golden (`render_basic`, `render_imported`, `render_imported_multi`, `render_animation`, `render_pbr_texture`, `render_normal_map`, `render_multi_light`, `render_shadow`, `render_text`) was regenerated and visually reviewed — unavoidable, not worked around: the new ambient term depends on `n`/`v`/`metallic`, so no choice of default values reproduces the old angle-independent flat constant. `cargo test --workspace` reached 233 tests, clippy `-D warnings` and fmt both clean; `xvfb-run cargo run -p sandbox --max-ticks 60` exits cleanly, and a throwaway offscreen render of the real `playground.toml` (same `sandbox::registry()` + `engine_render::render_scene_to_png` pattern Phase 17/18 used) confirmed the arena's new `[environment]` table renders without error.

**Implementation notes**: see [ADR-0021](decisions/0021-hemisphere-ambient-lighting.md) for the full design record, including the cubemap-IBL alternative rejected and why "reproduce the old golden exactly" was an unreachable bar rather than a bug to fix around. Scenarios (hardcoded, never going through `engine_scene::load`) needed the same `EnvironmentSettings::default()` fallback `SimSource::build` already gives `AudioSettings`, caught by tracing the existing `AudioSettings` precedent before assuming scene-file wiring alone was sufficient.


---

## Phase 20 — HDR render target + tone mapping — **done** (2026-12-01)

**Goal**: the first step of the clustered-forward plan ([ADR-0022](decisions/0022-clustered-forward-rendering.md)). Lit radiance was written straight into `Rgba8UnormSrgb`, so anything above 1.0 (a bright sun on a light surface, a specular highlight, a point light close to a wall) clipped to flat white.

- The static and skinned pipelines render into an `Rgba16Float` HDR target. They're now built once in `from_core` for that one format, instead of cached per output format. — **done**
- New `tonemap_shader.wgsl`: a fullscreen-triangle pass that reads the HDR target with `textureLoad`, multiplies by `2^exposure`, and applies AgX (Wrensch's minimal fit), ACES (Hill's fit), or a plain clamp. It applies the sRGB transfer function itself when the output format isn't `*Srgb`. — **done**
- The UI/text pass now runs after the tone-map pass, in its own render pass with no depth attachment, so text colors land exactly as authored. — **done**
- `Camera` gained `exposure` (stops, default `0.0`) and `tonemap` (`"agx"` default, `"aces"`, `"none"`). Both are `#[serde(default)]`, so no existing scene needs editing. A non-finite exposure is the new structured `RENDER_INVALID_EXPOSURE`. — **done**
- The depth target, HDR target, and tone-map bind group are cached by output size (`FrameTargets`), instead of allocating a fresh depth texture every frame as before. — **done**
- MSAA, bloom, color grading, auto-exposure, and physically based light units — **not done, out of scope on purpose**. See [ADR-0024](decisions/0024-hdr-target-and-tone-mapping.md)'s "Revisit when" and the roadmap's later items.

**Definition of done**: proven through the real CLI/scene surface.
- New `render_hdr.toml`/`.golden.png`: a sun at intensity 6 with `exposure = -0.5`. Reviewed at 256² side by side under all three curves first: `"none"` clips the cube's lit top face to flat white, while AgX and ACES both keep its shading.
- All 10 existing goldens were regenerated and reviewed old-vs-new. Mid-tones barely moved, the overexposed regions (`render_ambient_environment`'s ground, `render_multi_light`'s point-light hotspots) now roll off, and `render_text`'s text stays exactly white.
- New `engine-render` tests check behavior, not just pixels:
  - Highlights clip with `Tonemap::None` (the control) but produce zero pure-white pixels under AgX or ACES.
  - Brightness rises with exposure from −2 to 0 to +2.
  - White text renders at exactly `(255,255,255)` even at exposure −20.
  - NaN/∞ exposure fails with `RENDER_INVALID_EXPOSURE`.
- CLI tests cover an unknown `tonemap` name and a TOML `nan` exposure, both `SCENE_COMPONENT_ERROR`.
- Gate: `cargo nextest run --workspace` passes 244 tests, and clippy `-D warnings` and fmt are clean. `xvfb-run` passes the ignored windowed `sandbox` play test, and `engine play` on the HDR fixture exits cleanly, which covers the surface-format path. A throwaway offscreen render of `playground.toml` looked right, HUD color included.

**Implementation notes**:
- `operator` is a reserved word in WGSL (naga rejects it as a struct field name), so the uniform field is `curve`.
- A TOML `nan`/`inf` never reaches the renderer's finiteness check. The scene loader goes TOML → `serde_json::Value` → component, and serde_json serializes non-finite floats as `null`, so the scene fails earlier as `SCENE_COMPONENT_ERROR`. That's still a loud, structured failure, so it was left alone. `RENDER_INVALID_EXPOSURE` guards worlds built in code.
- AgX's output curve is display-encoded (a 2.2 power), so the shader linearizes it before the `*Srgb` target re-encodes it.

## Phase 21 — HDR environment maps + skybox — **done** (2026-12-01)

**Goal**: get HDR skies into the engine. Every image went through 8-bit PNG, which can't hold an environment map, and nothing was drawn behind geometry except a flat clear color. Step one of the IBL work in the [rendering design](design/rendering.md#3-image-based-lighting); the lighting itself is a later item.

- `engine import` / `weft_import` accept `.hdr` and `.exr` (the `image` crate's `hdr` and `exr` features). They're stored as a new `WEFTENV1` blob of `RGB9E5` texels, which uploads as-is to an `Rgb9e5Ufloat` texture. The fragment is `map = "<hash>"` for the `[environment]` table, and the MCP response gains `environment_map_hash`. — **done**
- `[environment]` gains `map`, `map_intensity` (default 1), and `map_rotation` (degrees around +Y). It now denies unknown keys. — **done**
- New `sky_shader.wgsl`: a far-plane fullscreen triangle drawn last in the main pass (depth `LessEqual`, no write), sampling the equirect with the Blender / three.js convention. The sky goes through the tone-map pass like everything else. — **done**
- New structured errors: `ASSET_ENVIRONMENT_MAP_ERROR` (oversized map, or a blob that isn't one), `RENDER_INVALID_ENVIRONMENT` (negative or non-finite intensity or rotation). — **done**
- Image-based lighting from the map, a cubemap conversion, and mips — **not done, out of scope on purpose**. See [ADR-0025](decisions/0025-hdr-environment-maps-and-skybox.md).

**Definition of done**: proven through the real CLI/scene surface.
- New `render_skybox.toml`/`.golden.png`, built from a procedural 128×64 test sky (`tools/asset-gen/generate_test_sky.py` → `tests/fixtures/hdr/test_sky.hdr`, with a radiance-50 sun at +X, 25° up). Reviewed at 256²: sun, gradient, below-horizon ground past the plane's edge, geometry occluding the sky, and shadows falling away from the sun. Passes on both radv and lavapipe.
- New `tests/environment_map.rs` checks behavior a golden can't pin down: sky above and ground below, the equirect center facing +X, `map_rotation = 90` moving the sun to −Z (and `−90` not), intensity monotonic with 0 giving black, plus the error cases (negative intensity, a PNG texture's hash as `map`, an unknown hash, a misspelled `[environment]` key, and an oversized `.exr`). An `.exr` written at test time imports with values above 1.0 intact, and re-importing the `.hdr` gives the same hash.
- Unit tests: RGB9E5 round-trips (exact values, rounding up to the next exponent, clamping of negatives/NaN/overflow), blob decode rejecting foreign bytes, the sky ignoring camera translation, and a NaN rotation failing.
- Gate: `cargo nextest run --workspace` passes, and clippy `-D warnings` and fmt are clean. `xvfb-run engine play` on the skybox fixture exits cleanly, which covers the windowed path.

**Implementation notes**:
- `EnvironmentSettings` lost `Copy` (it now holds the map's hash as a `String`). The two call sites that dereferenced it out of `Resources` clone it instead.
- The sky's ray is rebuilt from the inverse of `projection * view` with the view's translation zeroed. That keeps it independent of camera position and avoids precision loss far from the origin.

## Phase 22 — Mipmaps — **done** (2026-12-01)

**Goal**: stop minified textures from aliasing. Every texture had a single level and `Nearest` mip filtering, so fine detail on anything smaller than native size turned into shimmer and moiré. That's the first thing scanned materials on floors would expose in the vertical slice. Item 2 of the [rendering design](design/rendering.md#2-texture-quality).

- New `engine-render/src/mipmap.rs`: full chains to 1×1, built on the CPU with a 2×2 box filter, integer-only for 8-bit textures. `TextureKind` picks the averaging. sRGB base color is averaged in linear light (16-bit LUT decode, midpoint-search encode). Metallic-roughness is averaged as stored. Normal maps are averaged as vectors and renormalized. Alpha is always linear. — **done**
- Environment maps get RGB9E5 chains (exact decode, `f32` average, re-encode). The sky samples them with `textureSampleGrad` and wraps u's derivatives across the seam, replacing ADR-0025's LOD 0. — **done**
- The material sampler is now trilinear with `anisotropy_clamp: 16`, which wgpu drops to 1× where unsupported. The glyph atlas got its own bilinear clamped sampler. — **done**
- Golden comparison: up to 1% of pixels may exceed ±8, but none may exceed 32. Texture filtering is implementation-defined, and radv and lavapipe now disagree by up to ~20 on a few textured pixels. — **done**
- Import-time mips, KTX2/BC7, and filters sharper than a box — **not done, on purpose**. See [ADR-0026](decisions/0026-cpu-mip-chains-and-anisotropic-sampling.md).

**Definition of done**: proven through the real CLI/scene surface.
- New `tests/mipmap.rs` writes a 256² 1-texel black/white checker, a flat sRGB 188, and a flat sRGB 128, imports all three with `engine import`, and renders each on a cube face 3 units away. The minified checker must be even (red-channel spread ≤ 4 over the center 5×5), match flat 188 within 4, and be clearly brighter than flat 128. With mips forced off, the same test fails with a spread of ~60. It passes on both radv and lavapipe.
- `render_imported` and `render_pbr_texture` goldens regenerated and reviewed against the old ones side by side. The new ones lose the jagged texture aliasing on the cube faces, and nothing else changed. All other goldens pass unchanged on both drivers.
- A by-hand grazing-angle checker floor (384×256) shows the old moiré bands near the horizon replaced by a fine checker that fades to grey.
- Unit tests: level counts and sizes (including odd and 1-texel axes), the sRGB LUT round-tripping every byte, a checker averaging to 188 (sRGB) vs. 128 (linear), uniform textures staying uniform for every kind, ±45° normals renormalizing to straight up, cancelling normals staying unit-length, an RGB9E5 sun keeping its energy above 1.0 through the chain, and chains being deterministic.
- Gate: `cargo nextest run --workspace` passes, and clippy `-D warnings` and fmt are clean. The `engine-cli` and `engine-render` suites also pass with `VK_ICD_FILENAMES` pointing at lavapipe.

**Implementation notes**:
- Even with anisotropy off, radv and lavapipe disagree by up to 11 on minified texels, because trilinear LOD selection differs between them. That's why the golden tolerance changed, not just the anisotropy setting.
- The text golden broke only on lavapipe once the glyph atlas shared the anisotropic sampler (glyphs shifted ~1 px). A sampler built for 3D materials doesn't belong on screen-space UI.

## Phase 23 — Vertical slice scaffold — **done** (2026-12-01)

**Goal**: stand up the vertical slice the roadmap's direction calls for, so a real game decides what the engine needs next. Its first deliverables are a screenshot to judge against and a list of pain points.

- New `games/campsite` crate: a small sunlit clearing (stone fire pit, bench, crate, barrel, boulders) from eight CC0 Poly Haven assets, under the `autumn_field_puresky` HDRI. — **done**
- First-person controller: `FirstPerson` (yaw/pitch from `MouseDelta`, WASD and jump through `PhysicsState::move_character`) and `FirstPersonCamera` (puts the `Camera` at eye height and aims it along the view direction). — **done**
- `campsite render --to <png>` renders one frame headless with the game's own registry. `engine render` can't load the scene (pain point P4). — **done**
- New `tools/asset-fetch/polyhaven.py`: fetches the assets in a TOML manifest from Poly Haven's API (models as glTF, textures as their three maps, HDRIs as `.hdr`), caches them, and runs `engine import`. The store is gitignored and rebuilt from the manifest ([ADR-0027](decisions/0027-vertical-slice-and-pain-point-loop.md)). — **done**
- `games/campsite/ROADMAP.md`: milestones M0–M4 and a pain-point log of 14 items from this phase, each triaged into `/ROADMAP.md` (new items: Material UV transform, game-registry-aware CLI/MCP, a scene-format backlog with prefabs, and several assets/physics backlog entries), fixed in the game, or accepted. — **done**

**Definition of done**:
- Baseline screenshot `games/campsite/screenshots/2026-12-01-baseline.jpg` (1280×720), reviewed. The scans import and render with their PBR maps, the sky shows, and the sun casts shadows. The most visible problems are a white sheen on normal-mapped surfaces (P1), a stretched ground texture (P2), jagged edges (P3), and the ground plane's edge (P11).
- P1 was diagnosed by rendering with the normal map removed and then with ambient intensity 0. The sheen is the hemisphere ambient's `fresnel × sky` specular, which ignores roughness. It goes away with the ambient off, so the IBL item now cites it.
- New `games/campsite/tests/first_person.rs` loads the real scene with the game's registry, with no GPU or asset store needed: the player settles on the ground with the camera at eye height, W walks toward −Z, mouse motion turns the view, and the fire pit's collider blocks the player. `tests/play.rs` (ignored, needs a windowing backend) passes under `xvfb-run`.
- Gate: `cargo nextest run --workspace` passes, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- The roadmap's "Mouse input" item was stale: cursor delta and grab already existed from the sandbox's mouse-look. Only buttons and scroll remain, and they moved to the gameplay backlog (P13).
- Poly Haven "texture" assets download as a glTF preview sphere. Importing the maps as separate images gives the same hashes the glTF import does, without the useless mesh (P10).
- Scanned props have their origin at the base, and colliders can't be offset, so the props' box colliders sit half underground (P7). That's harmless for blocking the player at this scale.

## Phase 24 — Material UV transform — **done** (2026-12-01)

**Goal**: let a material's textures tile instead of stretching. The campsite's 40 m ground stretched one ~2 m scan across the whole clearing (campsite P2), the first item in the M1 group.

- `Material` gains `uv_scale` (default `[1, 1]`) and `uv_offset` (default `[0, 0]`). The vertex shader (static and skinned) samples at `uv * uv_scale + uv_offset`, one transform shared by the base color, metallic-roughness, and normal maps. It rides in the per-draw uniforms as a new `uv_transform` vec4, so no bind-group changes. — **done**
- New structured error `RENDER_INVALID_MATERIAL`: `uv_scale` must be finite and positive, `uv_offset` finite. A scene file's `nan` is already a load-time `SCENE_COMPONENT_ERROR`. — **done**
- `Material` now denies unknown keys, so a typo like `uv_scael` fails loudly, and it implements `Default`. — **done**
- Campsite: the ground sets `uv_scale = [20, 20]`, a 2 m repeat. P2 is closed. — **done**
- Per-texture transforms, rotation, mirrored (negative) tiling, and triplanar/world-space UVs — **not done, on purpose**. See [ADR-0028](decisions/0028-material-uv-transform.md).

**Definition of done**: proven through the real CLI/scene surface.
- New `tests/uv_transform.rs` writes a 2×2 black/white quadrant texture, imports it with `engine import`, and renders it on a square-on cube face under six transforms (scale only per axis, offset only, both, and an offset past one tile). At an 8×8 grid of sample points, each ≥ 6 px from any predicted quadrant edge, every pixel is black or white exactly as `uv * scale + offset` predicts. With the transform removed from the shader, the test fails. The same file checks that omitting both fields renders byte-identically to spelling out the defaults, that both fields round-trip through `engine inspect`, and that bad values fail with stable codes: a one-element `uv_scale`, a misspelled key, and `nan` are `SCENE_COMPONENT_ERROR`, and zero or negative scale is `RENDER_INVALID_MATERIAL`.
- New `render_uv_tiling.toml`/`.golden.png` (256²): a built-in plane tiled 4×4 and a cube tiled 2×1 with a half-tile offset, using a new smooth procedural texture (`tools/asset-gen/generate_uv_tile.py` → `tests/fixtures/textures/uv_tile.png`). Reviewed against the same scene with the UV fields removed. Passes on both radv and lavapipe (max channel difference 6).
- `engine-render` tests: an invalid transform (zero, negative, NaN, or infinite scale; NaN or infinite offset) built in Rust is `RENDER_INVALID_MATERIAL`. Unit tests: defaults, a JSON round-trip, and rejection of unknown keys and malformed arrays.
- New campsite screenshot `games/campsite/screenshots/2026-12-01-uv-tiling.jpg`, reviewed side by side with the baseline. The ground reads as fine gravel and leaf litter at a believable scale instead of a smeared blur, with no visible repetition from the player's eye height.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean. The `engine-cli` render and UV suites also pass with `VK_ICD_FILENAMES` pointing at lavapipe.

**Implementation notes**:
- The first golden tiled the CesiumLogo texture. radv and lavapipe disagreed by up to 48 on 1.5% of its pixels, all on the logo's hard edges, which put it over ADR-0026's outlier budget at every size and camera tried. Tiling multiplies the hard texel edges on screen. The golden now uses a smooth texture, and the exact tiling math is pinned by the sample-point test instead, which doesn't depend on filtering.
- Tiling the ground also shrinks P1's sheen. The normal map's bumps are now centimeters across instead of decimeters, so the white blotches become a fine sparkle. P1 is still open; IBL is the fix.
- Built-in meshes put UV `(0, 0)` at a face's bottom-left, while texture row 0 is the image's top, so textures on the built-in cube and plane appear vertically flipped compared with glTF assets. It predates this phase and is noted here, not changed (it would move every built-in-mesh golden).

## Phase 25 — Game-registry-aware CLI/MCP — **done** (2026-12-01)

**Goal**: let an agent drive a real game through the documented CLI/MCP surface. `engine` and `engine-mcp` only knew the engine's built-in components, so they couldn't load the campsite's scene at all, and the campsite hand-rolled its own argument parser and a copy of `render_scene` (campsite pain point P4).

- New `engine_cli::Game`: a name, `fn` pointers that build the component and system registries, and CLI defaults (default scene, assets dir, resolution, an optional MCP hook). `Game::engine()` is the built-in registry. — **done**
- Every operation is a `Game` method: `build_sim`, `run_and_dump`, `run_and_dump_snapshots`, `verify_determinism`, `render_scene`, `mix_scene`, `play`. Scenes load against the game's registries, and script dispatch uses the same component registry. The old free functions are one-line `Game::engine()` delegations, so there's still one implementation of each ([ADR-0007](decisions/0007-cli-mcp-code-sharing.md)). — **done**
- The clap CLI moved from `main.rs` into `engine_cli::cli`. `engine` is `cli::main(&Game::engine())`. A game's defaults are applied to the clap command at runtime. A default scene makes the positional `scene` optional, becomes `test`/`inspect`'s fallback, and turns a bare invocation into `play`. — **done**
- `engine_mcp::WeftServer::for_game(game)` and `engine_mcp::serve_stdio(&Game)`. The latter is both `engine-mcp`'s whole `main` and the `Game::with_mcp` hook behind a game's `mcp` subcommand. `engine mcp` fails with the new `MCP_UNAVAILABLE`. — **done**
- Scene errors' `context` now names the unknown `component` (and its `entity`) or `system`. — **done**
- `campsite` is `cli::main(&campsite::game())`: plays by default, and has every subcommand plus `mcp`, with its scene and asset store as absolute defaults and 1280×720 for `render`/`play`. Its hand-rolled `render` and parser are deleted, and it no longer changes its working directory. — **done**
- `games/sandbox` — **not ported, on purpose**. Its scenes' `Script.path`s are CWD-relative, and its `main` pins the CWD. See [ADR-0029](decisions/0029-game-registry-aware-cli-mcp.md)'s "Revisit when".

**Definition of done**: proven through the real CLI/MCP surface.
- New `engine-cli/tests/game_registry.rs`, with a test `Game` that registers a `Health` component and a `regen` system, and the fixture `game_component.toml`. `run_and_dump`, `verify_determinism`, and `run_and_dump_snapshots` load and tick both, so `hp` goes up once per tick. The stock `engine` binary's `run`, `inspect --scene`, and `test --scene` all fail on the same scene with `SCENE_UNKNOWN_COMPONENT` and `context.component = "Health"`. `engine mcp` fails with `MCP_UNAVAILABLE`.
- New `games/campsite/tests/cli.rs` (no GPU or asset store needed). `campsite inspect` with no scene dumps the real campsite scene, `FirstPerson` included. `run` and `test` pass. A missing scene and zero ticks give the JSON error envelope. `campsite mcp`, driven over stdio by an `rmcp` client, defaults `weft_inspect` to the game's scene, runs `weft_run`, and returns a structured `SCENE_READ_ERROR` for a bad path.
- Unit tests in `cli.rs`: `engine` keeps its stock defaults and still requires a scene, a game's defaults reach `render`/`run`, and a bare game invocation (with no args, flags only, or a scene path) means `play`.
- `campsite render --to shot.png` against the fetched asset store renders the clearing through the shared `render_scene`, the same image the hand-rolled path produced.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- clap's derive API fixes defaults at compile time. `cli::command_for` rewrites them on the built `clap::Command` with `mut_subcommand`/`mut_arg`, then `Cli::from_arg_matches` reads the result as usual. The default strings are leaked once per process, because clap wants `'static`.
- `engine-cli` can't depend on `engine-mcp`, since the dependency runs the other way. So the `mcp` subcommand calls a `fn(&Game) -> ExitCode` hook, and it's hidden when the hook is unset.

## Phase 26 — Storage-buffer light list — **done** (2026-12-01)

**Goal**: remove the 4-light cap and leave room for image-based lighting's textures. Every light lived in a fixed `array<GpuLight, 4>` uniform, and the skinned pipeline already used all 4 of wgpu's default bind groups. This is the second item in the campsite M1 group and a prerequisite of IBL.

- The light list is a read-only storage buffer (`array<GpuLight>`) at binding 3 of the lighting group, in both the static and skinned pipelines. Binding 0 shrinks to `LightingUniforms` (shadow matrix, count, shadow-caster index, ambient). `GpuLight`'s layout, the shading math, and light order are unchanged. — **done**
- The buffer is allocated once at `MAX_LIGHTS` capacity, now 1024 (48 KiB), so the bind group is still built once. Past the cap is still `RENDER_TOO_MANY_LIGHTS`. — **done**
- Bindings 4+ of the lighting group are left free for IBL. At wgpu's default and downlevel limits, IBL's three maps and a sampler bring the fragment stage to 7 of 16 sampled textures and 3 of 16 samplers, with no new bind group. — **done**
- Shadows unchanged: one directional caster, matched by its list index, which may now be past the old cap. A scene with no `Light` still gets the fallback sun. — **done**
- The full per-frame/per-material/per-draw bind-group restructure from the rendering plan — **not done, on purpose**. It moves every binding for no capability IBL needs, so it waits for instancing. Growing the list on demand and lifting the cap wait for clustered culling. See [ADR-0030](decisions/0030-storage-buffer-light-list.md).

**Definition of done**: proven through the real render path and CLI.
- `engine-render` render tests: a cube lit by 8 point lights with ambient off gets darker when any single light is switched off, the 5th through 8th included (the old code rejected the scene). A scene with no `Light` entities renders byte-identically to the same scene with the fallback sun spelled out as a `Light`.
- Unit tests: exactly 1024 lights is accepted and all reach the list; 1025 is `RENDER_TOO_MANY_LIGHTS`; a shadow caster at index 6 keeps that index; the list's capacity fits `Limits::downlevel_defaults().max_storage_buffer_binding_size`.
- `engine-cli/tests/render.rs`: a generated 5-light scene renders through `engine render`, and a generated 1025-light scene fails with `{"code":"RENDER_TOO_MANY_LIGHTS"}` under `--format json`. The checked-in 5-light `render_too_many_lights.toml` fixture is deleted.
- Every existing golden passes. The `render_basic`, `render_multi_light`, `render_shadow`, `render_ambient_environment`, `render_hdr`, and `render_text` fixtures and the campsite's `render` frame are byte-identical to the pre-change build on the same driver (radv).
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean. The `engine-render` and `engine-cli` render suites also pass on lavapipe.

**Implementation notes**:
- Downlevel adapters guarantee only a 16 KiB uniform binding, so a bigger uniform array would have topped out around 300 lights. Storage buffers are guaranteed 128 MiB.

## Phase 27 — Image-based lighting — **done** (2026-12-01)

**Goal**: light surfaces from the environment, by roughness. [ADR-0021](decisions/0021-hemisphere-ambient-lighting.md)'s hemisphere ambient added `fresnel(n·v) × sky` whatever the roughness, so every normal-mapped bump glinted with sky near grazing angles. That's the white "wet" sheen on the campsite's ground and rocks (campsite P1, the slice's worst visual problem). The HDR sky from Phase 21 also lit nothing. This is the third item in the campsite M1 group.

- New `engine-render/src/ibl.rs` builds the lighting on the CPU whenever the environment changes. Irradiance is order-2 SH (9 RGB coefficients, cosine-convolved, ÷π) carried in `LightingUniforms`. Specular is a GGX-prefiltered `Rgb9e5Ufloat` cube, 128² × 6 mips, where mip `i` is roughness `i/5`, each texel takes 64 filtered-importance samples, and the source is box-filtered from the clamped equirect. A 64² `Rg16Float` split-sum BRDF LUT is built once per process. It all uses fixed-order f32 math and one thread per cube face, so the bytes don't depend on the driver. — **done**
- Lighting-group bindings `4` (specular cube), `5` (BRDF LUT), and `6` (sampler), in both pipelines. The cube is allocated once at its fixed size and rewritten in place when the environment changes, so the bind group is still built once. — **done**
- One shared fragment stage, `pbr_fragment.wgsl`, concatenated onto both `shader.wgsl` and `skinned_shader.wgsl`, which now hold only bindings and their vertex stage. It does split-sum specular along Frostbite's dominant direction, roughness-aware Fresnel with Fdez-Agüera multiple scattering, and horizon fading against the geometric normal. — **done**
- Scenes without a map light from the sky/ground gradient as an environment. Its SH and prefiltered mips are exact closed forms, so the common case pays no prefiltering cost. — **done**
- `[environment] map_lighting_clamp` (default 16) scales map texels above the clamp down before lighting, keeping their hue, so the HDRI's sun is left to the shadow-casting `Light`. The visible sky is unclamped. `map_intensity` scales the sky and the lighting together. — **done**
- Loud failures. `map` with `sky_color`/`ground_color`/`intensity`, or a `map_*` key without a `map`, is `SCENE_PARSE_ERROR` (parsed through an all-`Option` raw struct). A non-positive `map_lighting_clamp`, a negative or non-finite `intensity`, or a negative or non-finite sky or ground color is `RENDER_INVALID_ENVIRONMENT`. — **done**
- Campsite: it drops its hemisphere fields, and its sun `Light` now points away from the HDRI's measured sun disc (29° up, 36° azimuth; P12). Intensity goes from 3 to 5, near the map's own clipped-sun irradiance of ~5.8, with camera exposure −0.5 to compensate. — **done**
- Specular occlusion from AO maps — **not done**. Materials have no occlusion texture yet, so glossy scanned rocks still reflect sky in their crevices. Logged as campsite P15, and the rendering backlog's AO item now starts with occlusion maps.

**Definition of done**: proven through the real render path and CLI, on radv and lavapipe.
- `ibl.rs` unit tests: the cube-face mapping round-trips and matches the Vulkan face table. A uniform map gives `E/π = L` and flat mips. The numeric SH projection of a gradient equirect matches the closed-form fallback. Rougher mips have a lower peak, monotonically. The clamp keeps hue. The BRDF LUT is bounded (`A + B ≤ 1`), and the result is deterministic.
- `engine-render` render tests (no map): under an even, bright environment, a rough dielectric sphere's rim stays within 1.25× its center (measured 1.05) while a smooth one's exceeds 1.4× (measured 1.59). This is the P1 regression, and the old code gave every roughness the smooth rim. A smooth metal sphere mirrors the blue/orange gradient with 3.5× the top-to-bottom tint spread of a rough one. Zero `intensity` with no direct light renders black. Invalid fallback values are `RENDER_INVALID_ENVIRONMENT`.
- New `engine-cli/tests/image_based_lighting.rs` (test sky): seen from +X, a mirror sphere shows the map's sun just above center, and `map_rotation = 180` removes it (orientation and rotation sign match the visible sky). A rough sphere's highlight is dimmer than a smooth one's, but still lit. Raising `map_lighting_clamp` to 1000 brightens a floor. `map_intensity` 0 < 1 < 2 orders the floor's brightness. Environment light reaches the skinned `animation_demo` arm. Error cases for the clamp and for mixed or orphaned keys.
- 12 goldens regenerated on radv and reviewed side by side with their predecessors and a ×4 difference image. `render_animation` moved by at most 1 and was left alone.
  - The grazing inner faces in `render_imported_multi` lost the old Fresnel brightening.
  - `render_normal_map`'s bumps read more clearly.
  - `render_ambient_environment`'s floor is a little less sky-tinted, since up-facing irradiance is `mean + ⅔·half-difference`, not the full sky color.
  - `render_skybox`'s geometry is now lit by its bright test sky, a much stronger fill than the 0.35 default.
  - The rest shift by a few levels.
- `render_imported` moved from 64² to 128²: on lavapipe its Cesium-logo edges were 0.98% outliers at 64² (budget 1%, and 0.66% before this phase), against 0.42% at 128². With environment light off it still has 24 outliers, and the count grows with how brightly the box is lit, so this is the existing texture-filtering mismatch from ADR-0026, not IBL. Every other golden is within a max channel difference of 2 on lavapipe, except `render_pbr_texture` (17, 0.51%) and `render_uv_tiling` (8).
- Campsite re-rendered and reviewed against `2026-12-01-uv-tiling.jpg`: [`screenshots/2026-12-01-ibl.jpg`](../games/campsite/screenshots/2026-12-01-ibl.jpg). The ground is matte with no sparkle. Shadows are defined and line up with the sky's sun. The boulders lose their white streaks but still show a bluish sky sheen on their glossy (authored roughness 0.3–0.5) shadowed faces, which is P15. P1 is closed.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean. The `engine-render` and `engine-cli` suites also pass with `VK_ICD_FILENAMES` pointing at lavapipe.

**Implementation notes**:
- The first campsite pass kept the sun at intensity 3. With the map lighting the shadows, faces turned blue and the light looked flat. The HDRI's clipped sun alone gives ~5.8 irradiance against ~1.9 from the rest of the sky, so the old light was too weak relative to the sky it now shares the scene with.
- Debug-build cost is about 0.7 s for the 2K campsite map (4.8 s → 5.5 s for a debug `campsite render`) and under 0.1 s in release. The 128×64 test sky costs about 0.5 s in a debug test.
- The mirror-sphere test's first threshold assumed the rotated sphere would be dark. It isn't: its center then mirrors the white horizon (luma ~200 against the sun's 252), and the sun shows up as a rim glint instead. That's correct, and the threshold now measures against it.

## Phase 28 — Anti-aliasing: MSAA — **done** (2026-12-01)

**Goal**: smooth jagged silhouettes. The main pass rendered one sample per pixel, so at 1280×720 the campsite's prop edges and horizon were visible staircases (campsite P3). This is the fourth item in the campsite M1 group.

- The main pass draws into a multisampled `Rgba16Float` target that resolves into the existing HDR texture at the end of the pass, before tone mapping. The depth buffer has the same sample count. The static, skinned, and sky pipelines all follow the count; the sky's far-plane depth test now runs per sample. The shadow, tone-map, and UI/text passes stay single-sample, and so does the glyph atlas. The multisampled color is stored with `StoreOp::Discard`. — **done**
- New `Camera.msaa`, default 4, which is the one multisampled count every adapter supports for `Rgba16Float` + `Depth32Float`. `msaa = 1` turns MSAA off. It's a scene field like `exposure`/`tonemap`, so `engine render`, `weft_render`, and `engine play` all follow it. — **done**
- The device enables `TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES` when the adapter offers it, so 2/8/16 work where the driver supports them. On our drivers that's radv `[1, 2, 4, 8]` and lavapipe `[1, 4, 8]`. `RenderContext::supported_msaa()` lists them. — **done**
- New structured errors, which never fall back. `RENDER_INVALID_MSAA` (`context.requested`) covers anything but 1/2/4/8/16 and is checked at extraction. `RENDER_MSAA_UNSUPPORTED` (`context.requested`, `context.supported`) covers a valid count the adapter can't render and resolve. `CliError::from_render_error` now fills `context` for both. — **done**
- The main-pass pipelines are built on first use and cached per sample count. The frame targets are rebuilt when the size or the count changes. — **done**
- A tone-map-weighted (Karis) resolve for very bright edges, alpha-to-coverage, and a CLI `--msaa` override — **not done, on purpose**. See [ADR-0032](decisions/0032-msaa-on-the-hdr-target.md), including its section on the HDR resolve tradeoff.

**Definition of done**: proven through the real CLI/scene surface, on radv and lavapipe.
- New `engine-cli/tests/msaa.rs` uses a generated scene: a bright cube face rolled 30° against the dark clear color. With `msaa = 4`, 100 pixels fall between 20% and 80% of the way from the background to the face. With `msaa = 1` there are none, and the face's interior and the background are identical either way. Omitting `msaa` renders byte-identically to `msaa = 4`. `msaa` of 0/3/6/32 is `RENDER_INVALID_MSAA` with `context.requested`, and `-4`/`4.5`/`"4"` are `SCENE_COMPONENT_ERROR`. `msaa = 16` is `RENDER_MSAA_UNSUPPORTED` on both drivers. Its `context.supported` lists 1 and 4 and not 16. (The test also accepts a successful smooth render, for an adapter that has 16×.)
- `engine-render` render tests:
  - The adapter always supports 1 and 4.
  - One reused `RenderContext` rendering `msaa` 4 → 1 → 4 reproduces the first frame exactly, and the 1-sample frame differs. This is the per-count pipeline/target cache that a live `play` session relies on.
- Unit tests in `gpu.rs`: the valid set is exactly 1/2/4/8/16. An invalid camera fails extraction. A count missing from the adapter's list is `MsaaUnsupported`, naming the list.
- All 13 goldens regenerated on radv and reviewed side by side with their predecessors and a ×4 difference image. Every change is on a silhouette: 0.8–3.6% of pixels move by more than 8, by at most 70 on ordinary edges and 122/132 on the bright HDR and UV-tiling edges. Textures, interiors, and the text glyphs are unchanged.
- Against the new goldens, lavapipe is within 3 per channel except for the textured goldens' known filtering outliers (`render_imported` 26 / 0.42%, `render_pbr_texture` 17 / 0.51%, `render_uv_tiling` 13) and one pixel. That pixel is where the shared ground plane's edge leaves the frame (x = 63, y = 40), and lavapipe covers one sample there that radv doesn't. It moves by 34 in `render_ambient_environment`, over the old 32 outlier cap. A flipped sample moves a pixel by a quarter of the edge's contrast, and the suite's strongest edge is ~190, so the cap is now 48, with the reason recorded at the constant.
- The IBL rim tests (`environment_lit_sphere`) render with `msaa = 1`. Their rim detector counts every pixel that differs from the background, and MSAA blends those pixels with it by design (`zero_environment_intensity_leaves_only_direct_light` saw a rim luma of 34 from background bleed).
- Campsite re-rendered and reviewed against `2026-12-01-ibl.jpg`, including 3× crops of the same frame at `msaa = 1`: [`screenshots/2026-12-01-msaa.jpg`](../games/campsite/screenshots/2026-12-01-msaa.jpg). The bench's legs and seat, the fire-pit stones, the barrel's rim, and the ground's far edge against the sky are smooth. Lighting and textures are unchanged. Shadow edges are still stair-stepped, which is the next item (PCF). Some shading aliasing remains on the barrel's ribs and the gravel; that's logged as campsite P16 (TAA or Toksvig). P3 is closed.
- `engine play` works: `campsite --max-ticks 120` on the desktop (radv), plus the ignored campsite and sandbox `play` tests under `xvfb-run`.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean. The `engine-render` and `engine-cli` suites also pass with `VK_ICD_FILENAMES` pointing at lavapipe.

**Implementation notes**:
- `vulkaninfo`'s `framebufferColorSampleCounts` says radv stops at 4×, but its per-format answer for `Rgba16Float` + `Depth32Float`, which is what wgpu reports, includes 8. The ADR's table uses the per-format numbers.
- Memory at 1280×720 grows by about 40 MB (a 4× `Rgba16Float` color target, and depth going from 1 to 4 samples).

## Phase 29 — Soft shadows (PCF) — **done** (2026-12-01)

**Goal**: soften shadow edges. The shadow caster was sampled with one bilinear comparison tap, which ramps over one 2.5 cm shadow-map texel. At campsite distances a texel spans several pixels, so every shadow edge was a staircase. After MSAA, they were the most aliased thing in the frame. This is the fifth and last item in the campsite M1 group.

- `shadow_visibility` in the shared `pbr_fragment.wgsl`, so the static and skinned pipelines both use it: a 3×3 grid of hardware 2×2 bilinear comparison taps (`textureSampleCompareLevel`), one texel apart, with equal weights. That's a 4×4-texel footprint and a smooth, monotonic ramp about 4 texels (~10 cm) wide. It has fixed offsets, with no per-pixel rotation or noise. — **done**
- A normal-offset bias. The receiver's lookup point moves along its geometric normal by 1.5 texels × sin θ (θ between normal and light), via a new `shadow_texel_world` field in the lighting uniform, which took one of its two padding words. `SHADOW_BIAS` is unchanged. — **done**
- Fragments outside the shadow volume (UV outside the map, or past its far plane) are unshadowed. Before, a clamp-to-edge lookup or a reference depth past the far plane darkened ground downwind of the ±26 m box. — **done**
- A configurable filter radius — **not done, on purpose**. No new scene key: a radius in texels changes meaning under cascades, and one on a non-casting `Light` would do nothing. Physically sized softness is PCSS. See [ADR-0033](decisions/0033-fixed-kernel-pcf-soft-shadows.md).
- Campsite: the ground plane grows from 40 m to 400 m (`scale = 100`, `uv_scale = [200, 200]`, collider half-extents 200), so its edge is a straight line at the horizon rather than a plane's corners. That's M1's game-side item, and P11's stopgap. — **done**

**Definition of done**: proven through the real CLI/scene surface, on radv and lavapipe.
- New `engine-cli/tests/soft_shadows.rs`, on generated scenes with `msaa = 1`, so no pixel is blended by geometric coverage:
  - Looking down on a pillar shadow's side edge, 640 pixels (5 per line) fall between 20% and 80% of the way from shadow to light, where the single tap gave 128. The ramp across the edge is monotonic.
  - Flat ground under a shadow-casting 5°/10°/20° sun is within 2 levels of the same scene with `casts_shadow = false`. The kernel without the normal offset darkened it by up to 14, and the old single tap by 13 at 5°.
  - Ground outside the shadow volume, seen downwind over a 400 m plane, is lit. It was darkened by 68 before the volume check.
  - All three pass on radv and lavapipe with the same counts.
- An acne sweep on flat ground, as a percentage of ground pixels darkened against a non-casting reference: the old single tap at 5°/10° was 54%/27%. The kernel alone was 100%/100%/48% at 5°/10°/20°. The kernel with the offset is 0% everywhere from 3° to 45°. A cube's contact shadow starts at its base at 10° and 29°, so there's no measurable peter-panning on solid casters. Lowering `SHADOW_BIAS` to 0.0005 with a 2-texel offset was also clean, but was left for when thin casters leak (ADR-0033's table).
- Five goldens changed: `render_shadow`, `render_hdr`, `render_ambient_environment`, `render_skybox`, and `render_uv_tiling`, the ones with a shadow caster. They were regenerated on radv and reviewed side by side with ×4 difference images. Every change is on a shadow outline: at most 0.24% of pixels move by more than 8, by at most 53 (`render_hdr`'s sphere shadow). The other eight are byte-identical. Against the new goldens, lavapipe is within 3 per channel on every shadow outline. What's left are the known outliers: the textured goldens' filtering (`render_imported` 26, `render_pbr_texture` 17, `render_uv_tiling` 13) and single MSAA edge pixels (≤ 34). All are inside the existing tolerance, which is unchanged.
- Campsite re-rendered and reviewed against `2026-12-01-msaa.jpg`, with 2× crops of the bench's and the front boulder's shadows: [`screenshots/2026-12-01-pcf.jpg`](../games/campsite/screenshots/2026-12-01-pcf.jpg). Shadow edges are soft, with the staircase gone. Lit ground is unchanged, with no acne. Only shadow outlines and some self-shadowing on the boulders move. The horizon is a straight edge with the sky's haze above it. M1's engine group is done, and M1 is ready for its screenshot review.
- `engine play` works: `campsite play --max-ticks 120` on the desktop (radv).
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean. The `engine-render`, `engine-cli`, and `campsite` suites also pass with `VK_ICD_FILENAMES` pointing at lavapipe.

**Implementation notes**:
- The first 400 m campsite render had a dark band along the left horizon. That was ground downwind of the shadow box reading clamped edge texels, or a reference depth past the far plane. It was invisible while the plane fit inside the box, and is now a regression test.
- The out-of-volume test first looked upwind and passed even without the fix. Only downwind ground is deeper in light space than the box's edge texels, so the test looks the way the sun travels.
- Cost: nine filtered comparison fetches instead of one, for the one shadow-casting light. A 1080p `render_shadow` frame on lavapipe takes the same end-to-end time as before (0.25–0.26 s, mostly setup).

## Phase 30 — Collider offsets and a cylinder shape — **done** (2026-12-01)

**Goal**: let colliders match scanned props. A collider was always centered on its entity's origin, and there was no round shape, so the campsite's base-origin props had colliders half underground, the barrel and fire pit used boxes, and the ground's collider top sat 10 cm above the visible plane (campsite pain point P7). This is the first of the two campsite M2 items.

- New `Collider.offset` (`[x, y, z]`, default zero): where the shape's center sits relative to the entity's origin, in the entity's frame. It turns with `Transform.rotation` and, like the shape's dimensions, ignores `Transform.scale`. It's rapier's collider-relative translation, so the body and `Transform` stay at the origin. — **done**
- New `ColliderShape::Cylinder { half_height, radius }` (`kind = "cylinder"`), upright along Y, rapier's `ColliderBuilder::cylinder`. — **done**
- `PhysicsState::move_character` sweeps the character's shape from the collider's pose (body ∘ offset) rather than the body's, so a character can have its origin at its feet. With a zero offset the poses are identical. — **done**
- Validation with stable codes. At scene load, `Collider` goes through a checked mirror struct: dimensions finite and positive (a capsule's `half_height` may be 0), `offset` finite, `friction`/`restitution` finite and non-negative, and unknown keys denied on the collider and its shape. Each failure is `SCENE_COMPONENT_ERROR` with `context.entity`/`context.component` and a message naming the field. At registration, `physics_step` runs the same `Collider::validate` on every new collider before registering any, failing the tick with the new `PHYSICS_INVALID_COLLIDER` (`engine_physics::PhysicsError`) for colliders built in Rust. — **done**
- `Collider::new(shape)` builds a collider with the scene-file defaults. — **done**
- A collider rotation offset, compound shapes, and convex hulls — **not done, on purpose**. See [ADR-0034](decisions/0034-collider-offset-and-cylinder-shape.md).
- Campsite: every fixed collider is sized from its mesh's bounds. The ground is offset down by its half-height so its top is the visible plane. The bench and crate boxes are offset up onto the ground (the crate's box now covers its lid). The barrel (`r = 0.28`, `h = 0.88`) and fire pit (`r = 0.72`) are cylinders. The two boulders and two stones, which had no colliders, got boxes from their scaled bounds (P18). — **done**

**Definition of done**: proven through the real CLI/scene surface.
- New `engine-cli/tests/collider_shapes.rs`, on a generated scene: `engine inspect` dumps a cylinder's shape and offset, and `offset = [0, 0, 0]` for a collider that doesn't set one. A ball dropped on a base-origin cylinder standing on an offset ground comes to rest on its flat top (y = 1.25) under `engine run`, and `engine test` passes on the scene. Zero/negative radii and heights, a flat box, `nan`/`inf` and two-component offsets, and misspelled `ofset`/`raduis` are all `SCENE_COMPONENT_ERROR`, with `context.entity = "barrel"`, `context.component = "Collider"`, and the field in the message.
- `engine-physics` unit tests: the cylinder and offset map to rapier; an offset turns with the entity's rotation and ignores its scale; a dynamic base-origin box comes to rest with its origin on the ground; a ball rests on a cylinder's flat top; an invalid Rust-built collider fails the tick with `PHYSICS_INVALID_COLLIDER` and registers nothing, and the tick isn't consumed. Serde tests cover round-trips, defaults, every invalid dimension, non-finite values, and unknown keys.
- Character-controller tests: a capsule is stopped by an upright cylinder and by a wall whose collider is offset 8.5 m from its origin, where the offset puts it. A character with its origin at its feet (`offset = [0, 0.8, 0]`) lands on the floor and walks into a wall. That test fails if the sweep starts from the body's pose.
- Campsite: `prop_colliders_sit_on_the_ground` checks every fixed collider's bottom is at the ground (within 10 cm below, 1 cm above) and the ground's top is y = 0. The player settles at 0.9 (was 1.0) with the eye at 1.65, the scene's authored camera height. Walking at the fire pit, the player slides around the cylinder and never gets closer than its radius plus the capsule's. `campsite inspect --format json` shows every collider and offset, and `campsite render` renders the clearing as before, from a 10 cm lower eye.
- Determinism: no golden or existing physics test changed. `engine test` on the physics fixtures and the new scene passes.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- Collider sizes came from decoding each mesh in the store (bincode `MeshData` positions) with a throwaway script, since nothing reports a mesh's bounds. Logged as campsite P19, with an assets-backlog item.
- The fire pit's mesh is centered on its origin, unlike the other scans, so its cylinder needs no offset. The scene's `y = 0.12` placement already sits it on the ground.
- The first fire-pit test asserted the player stops in front of the pit. With a round pit, a player walking at its center drifts off-axis and slides around it, which is right. The test now asserts the closest approach over the whole walk instead.

## Phase 31 — Prefabs — **done** (2026-12-01)

**Goal**: define a prop once and place it many times. Every campsite placement repeated a mesh, a tangent, three texture hashes and a collider, and the three-part crate repeated its `Transform` on each part (campsite pain point P6). This is the second and last engine item in the campsite M2 group.

- `[prefab.<name>]` tables, in the scene or in library files listed in the scene's new top-level `prefab_files` (resolved against the scene file's directory). A library holds prefabs only, with no `prefab_files` of its own, so there's no nesting and no cycle to detect. — **done**
- `[[entity]] prefab = "<name>"` places one. Its `components` override the prefab's per component and per field (a field is replaced whole; a component the prefab lacks is added). `Transform` composes instead: instance ∘ prefab ∘ part. A lone `Transform` passes through untouched. — **done**
- Multi-part prefabs: `[[prefab.<name>.part]]`s, each one entity named `<instance>/<part>`, in the prefab's order, with the prefab's top-level `components` shared by every part. One part of one instance is overridden with `[entity.parts.<part>.components.<C>]`. — **done**
- Expansion happens in `engine_scene::load`, before anything spawns. Entities stay in file order with instances expanded in place. Each expanded entity carries an engine-owned `ScenePrefab` in the dump, next to `SceneName`. — **done**
- New stable codes, each with `context.path`: `SCENE_UNKNOWN_PREFAB` (`entity`, `prefab`, `available`), `SCENE_DUPLICATE_PREFAB` (`prefab`, `defined_in`), `SCENE_PREFAB_READ_ERROR`/`SCENE_PREFAB_PARSE_ERROR` (`prefab_file`), `SCENE_PREFAB_ERROR` (`prefab`), and `SCENE_PREFAB_INSTANCE_ERROR` (`entity`, `prefab`, `part`). Component errors on an expanded entity add `context.prefab` and say `(prefab '<name>')` in the message. — **done**
- `[[entity]]`, prefabs, parts, `[meta]`, `[audio]` and the scene's top level deny unknown keys, so a misspelled `prefab` fails as `SCENE_PARSE_ERROR` rather than spawning an empty entity. — **done**
- `engine run --watch` watches the library files too (`engine_scene::load_with_files`). — **done**
- Nested prefabs, library includes, removing a prefab's component from an instance, deep merges, and runtime links from instances to definitions — **not done, on purpose**. See [ADR-0035](decisions/0035-load-time-prefabs.md).
- Campsite: every prop is placed from `games/campsite/scenes/props.toml`. The scene is 138 lines (5,051 bytes), down from 310 (11,982). The rocks keep a per-placement `Collider`, because colliders don't scale with `Transform.scale` (new pain point P20). — **done**

**Definition of done**: proven through the real CLI/scene surface.
- New `engine-scene/tests/prefabs.rs`: single-part instances, per-field overrides and added components, `Transform` pass-through and composition (a prefab's 1 m lift becomes 3 m under a 3× placement), multi-part naming and order around plain entities, shared components and part precedence, per-part overrides that touch only their instance's part, a library shared by two scenes in different directories, and identical expansion across repeated loads. Every error above has a case, including a library that tries `prefab_files` or an `[[entity]]`, a part that tries `prefab`, misspelled keys, a part named `a/b`, and a shearing placement. Unit tests cover `compose`.
- New `engine-cli/tests/prefabs.rs`: `engine inspect`/`run`/`test` on a scene placing prefabs from a library, with the expanded names, `ScenePrefab`, merged components, and a passing determinism check. Each new code's `{code, message, context}` envelope is checked field by field on stderr.
- `engine-cli/tests/watch.rs`: the library file is in the `watching` event's paths. Editing it reruns the scene with the new value, a broken edit is a `SCENE_PREFAB_PARSE_ERROR` event with the process still alive, and fixing it reruns cleanly.
- Campsite: `campsite inspect --format json` was compared with the pre-change output. The 14 entities have the same ids, order, and component values. The differences are `ScenePrefab` on each prop, the crate parts' names (`crate_0`/`crate_1`/`crate_2` → `crate/lid`/`crate/body`/`crate/latch`), and the crate's `RigidBody` + `Collider` moving from the lid to the body (same pose). `campsite render` is byte-identical to before. New `props_are_prefab_instances` checks that every meshed prop but the ground is an instance. `campsite test` passes.
- Determinism: no golden or existing test changed. Every scene in the repo still loads.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- TOML dotted keys make a placement short without new syntax: `components.Transform = { position = [...] }` under `[[entity]]` is the same table as `[entity.components.Transform]`.
- The crate's collider sat on the lid, because the lid is the first part the import emits. The prefab keeps the import's part order (so entity ids don't move) and puts the collider on the body, where a reader looks for it.
- Library paths resolve against the scene file, unlike `Script.path`, which resolves against the working directory. ADR-0035 says why.

## Phase 32 — Campsite M2: walk tuning, a half-space ground, and ambience — **done** (2026-12-02)

**Goal**: the game-side half of campsite M2, "feels right to walk": colliders that match the meshes, the controller tuned at real scale, and ambient audio. Tuning the walk headlessly turned up three engine problems, fixed here because each was small: mouse look losing motion (P22), the ground making the player bob (P23), and no way to tune the character controller. M2 now waits on the user's play-test; it isn't signed off.

- Live loop: `engine_cli::live::run_due_ticks` runs the fixed-timestep loop and hands all mouse motion since the last tick to the next tick only. Before, one `MouseDelta` per rendered frame meant a frame with no tick dropped its motion and a frame with two applied it twice (P22). — **done**
- `PhysicsState::move_character_with(entity, desired, &CharacterSettings)`: step height and slope limits in metres and radians; `Default` is rapier's controller, which `move_character` still uses. — **done**
- `ColliderShape::HalfSpace {}` (`kind = "half_space"`): everything below the entity's local XZ plane, fixed bodies only (`PHYSICS_INVALID_COLLIDER` on a dynamic or kinematic body, on the first tick). — **done**
- Campsite controller (`games/campsite/src/first_person.rs`, every number documented with its source): walk 1.4 m/s, Shift jogs 3.5 m/s forward only, 8 m/s² to speed and 12 m/s² to a stop, 2 m/s² air control, gravity 9.81 m/s², a 0.4 m jump on a fresh press, eye at 1.665 m, mouse 0.00115 rad/count (Source's default), arrow keys 100°/s. Step-up stays off (P24). The ground's collider is a half-space. — **done**
- Campsite ambience: `assets-src/audio.toml` (four CC0 Freesound recordings, sha256-pinned with source, author and license), fetched by the new `tools/asset-fetch/direct.py`, which can also cut a seamless loop (ffmpeg decode, numpy equal-power crossfade and peak normalize, output hash pinned). A 135 s wind-in-the-trees loop plays under everything, and the new `Birdsong` component and `birdsong` system fire a great tit, a chaffinch or a blackbird every 4–14 s at a random distance from the sim's seeded RNG. — **done**
- An engine-owned character component, spatial audio, mixer groups, and a corner-safe step-up — **not done, on purpose**: logged as P24–P26 and P28 and triaged into the gameplay backlog. See [ADR-0036](decisions/0036-character-settings-and-half-space-ground.md).

**Definition of done**: proven through the real CLI/scene surface and headless sim tests.
- engine-cli: `mouse_motion_reaches_exactly_one_tick` (two short frames bank their motion; a long frame gives it all to its first tick and zero to its second) and `run_due_ticks_stops_at_max_ticks`, no window needed. New `collider_shapes.rs` case: a `half_space` ground loads from scene text, dumps as `{kind = "half_space"}`, holds a ball at its surface under `engine run`, passes `engine test`, and fails with `PHYSICS_INVALID_COLLIDER` on a dynamic body.
- engine-physics: the default settings equal rapier's; with a 25 cm step a capsule walks onto a 20 cm ledge, which blocks it by default, and a 40 cm ledge blocks it either way; on a half-space a capsule walking at 3.5 m/s holds its height within 1 mm for 340 ticks and never loses speed (on the old 400 m box it ranged over 2.3 cm and lost speed on 3 ticks); serde, rest-on-plane and fixed-only tests for the shape.
- Campsite (`tests/first_person.rs`): the player settles at 0.915 with the eye at 1.665; walking reaches exactly 1.4 m/s in 12 ticks and stops within 8 ticks and 10 cm; jogging is 3.5 m/s, backing off with Shift and walking diagonally stay 1.4; the jump rises 0.40 ± 0.03 m, lands in 32–37 ticks, and holding Space doesn't bounce; a 6 cm bump is walked over and a 20 cm log blocks until jumped; walking and jogging at each of the eight props from 2.5 m reaches it without getting inside any prop's collider or climbing onto one. `tests/birdsong.rs`: calls come 4–14 s apart over 300 s, use every clip and only the scene's clips, are identical for a seed and differ across seeds, have volumes within `quietest..1` of the authored volume, and a bad `Birdsong` table (no calls, reversed gaps, `quietest` > 1, a misspelled key) fails `campsite inspect` with `SCENE_COMPONENT_ERROR`.
- `campsite mix --ticks 3600`: 60 s at 44.1 kHz, peak −5.3 dBFS, no clipped samples, −33 dBFS RMS; mixed with the wind muted, six bird calls peaking between −19 and −46 dBFS. `campsite play --max-ticks 300` under `xvfb-run`, with ALSA pointed at a null device, exits 0. Screenshot [`2026-12-02-m2.jpg`](../games/campsite/screenshots/2026-12-02-m2.jpg) matches M1's view from the 1.665 m eye.
- Determinism: no golden or existing test changed. `campsite test` passes with the birds and the wind in the scene.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- The controller first cut its velocity to whatever got through a collision, so letting go against a wall wouldn't slide. That broke stepping: rapier's autostep needs the full push to carry the capsule onto a ledge in one move, and a push cut to almost nothing never gets over it. Velocity is now only what the player asks for; rapier already slides along obstacles, and the decay from a push into a wall is invisible.
- Rapier's autostep subtracts the step from what's left of the vertical move, so a large downward request in the same call cancels it. A grounded character asks for one tick of gravity (g·dt²), which is small enough.
- Every CC0 wind recording tried had a seam: levels up to 22 dB apart between its first and last seconds, a fade, or a sample jump. Most also had over half (up to 94%) of their energy below 80 Hz (wind on the microphone). The one used, a close recording of trees rustling, is broadband and evenly matched at its ends, but very quiet (peak −31 dBFS), so the loop cut normalizes it.
- The wind loop goes through `[audio]`'s `music` group and the birds through `sfx`, because that's how `AudioSource` and one-shots are routed (P26).

## Phase 33 — Emissive materials — **done** (2026-12-02)

**Goal**: let a surface give off light, the first item in "Unblocks campsite M3". The fire's ember logs need to glow, pulse with the flames, and be bright enough for the bloom item after this to catch. Nothing in `Material`, the forward shader or the glTF importer had emission.

- `Material` gains `emissive` (linear HDR RGB, default `[0, 0, 0]`, may exceed 1) and `emissive_texture` (an sRGB hash that multiplies it). The shader seeds its light sum with `emissive * texture`, so it reaches exposure and tone mapping untouched by lights, shadows and IBL. The factor rides in the per-draw uniforms as a new `emissive` vec4; the texture is binding 4 of the material group, defaulting to the shared white texture. — **done**
- Validation: a negative or non-finite component is `RENDER_INVALID_MATERIAL`, naming the field; a wrong-length array, a misspelled key, or TOML `nan` are `SCENE_COMPONENT_ERROR`; an unknown texture hash is `RENDER_ASSET_ERROR`. — **done**
- glTF import: `emissiveFactor` × `KHR_materials_emissive_strength` becomes one `emissive` factor, and `emissiveTexture` is stored like any texture. The fragment carries the lines only for a material that emits. The `gltf` crate's `KHR_materials_emissive_strength` feature is now on. — **done**
- The texture cache is keyed by a `MaterialTextures` struct naming all four texture slots, instead of a tuple. — **done**
- `engine render`/`weft_render` now dispatch Lua scripts every tick, like `run`/`inspect`/`mix`/`play`. They used to step only the native systems, so a script's writes never reached the image; found while testing a script-animated emissive. Committed separately, with `render_runs_the_scenes_scripts_every_tick`. — **done**
- Bloom, physical light units, and emissive surfaces lighting their surroundings — **not done, on purpose**. Bloom is the next item. See [ADR-0037](decisions/0037-emissive-materials.md).

**Definition of done**: proven through the real CLI/scene surface.
- New `tests/emissive.rs` (engine-cli), in a scene with the environment and the one light at zero intensity, a black cube: no emission renders the face black; `emissive = [1, 0.4, 0.1]` renders red > green > blue; `[4, 4, 4]` is clearly brighter than `[1, 1, 1]`, so emission isn't clipped before tone mapping. An imported left-black/right-white `emissive_texture` leaves the left half of the face black and the right half bright. Omitting the fields renders byte-identically to an explicit zero. A Lua script ramping `emissive` with the tick renders brighter at `--ticks 40` than at 5, and the same tick reproduces the same image. Both fields round-trip through `engine inspect`. Bad values fail with the codes above. `engine import` of a new `box_emissive.gltf` fixture (factor `[1, 0.5, 0.25]`, strength 4, the Cesium logo as emissive texture) emits `emissive = [4.000000, 2.000000, 1.000000]` and an `emissive_texture` line, and the pasted fragment renders brighter than the same fragment without them; a non-emissive import's fragment has no emissive lines.
- New `render_emissive.toml`/`.golden.png` (256²): a dusk-lit plain cube, an ember sphere at `[4, 0.9, 0.12]`, a soft-blue cube at `[0.3, 0.6, 1.0]`, and a small cube whose emission is masked by the smooth `uv_tile` texture. Reviewed against the same scene with the emissive lines removed, where the emitters are near-black and everything else is unchanged. radv and lavapipe differ by at most 8 per channel.
- `engine-render` tests: `an_invalid_emissive_is_a_structured_error` (negative, NaN, infinite, built in Rust) and `a_reused_context_follows_material_emissive_between_frames` (one context: emission off, on, off; the third frame equals the first byte for byte, and the second is redder at the cube). Unit tests: defaults, a JSON round-trip with values above 1, a wrong-length array, and the texture cache key distinguishing every slot.
- engine-assets: `importing_an_emissive_gltf_folds_the_strength_into_the_factor` and `importing_a_non_emissive_gltf_leaves_emissive_zero`.
- Existing goldens: all 13 golden scenes were rendered at 256² with the previous commit's binary and this one, on radv and on lavapipe, and are byte-identical.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- The first shader appended `+ emissive` after `ambient + direct`. With emission at exactly zero that's the same value, but radv fused the final sums differently, and `render_uv_tiling` moved by one level at two pixels. Seeding the light accumulator with `emissive` compiles to the old arithmetic for zero emission, and every golden is byte-identical again on both drivers. The shader comment says why the add sits there.
- Under AgX, the ember's `[4, 0.9, 0.12]` rolls off to a pale orange rather than a saturated one: AgX desaturates bright highlights by design. Bloom is what will make it read as hot.
- The `Light` doc comment still said a scene could have at most 4 lights; it now says 1024, the storage-buffer light list's capacity (ADR-0030).

## Phase 34 — Bloom — **done** (2026-12-02)

**Goal**: make hot things glow, the second item in "Unblocks campsite M3". Emissive embers (Phase 33) carry HDR energy, but AgX rolls them off to flat pale shapes; a blur of the bright parts spread into the dark is what reads as heat.

- `Camera.bloom` (default `0.0`, valid `[0, 1]`): the fraction of each pixel's HDR radiance replaced by a wide blur of the frame, before exposure and tone mapping. Energy-conserving (`mix`, not add) and no threshold, so only what's much brighter than its surroundings visibly spreads. Re-read every frame. — **done**
- The chain: one `Rgba16Float` texture, one mip per level, level 0 at half size. 13-tap downsamples (the first Karis-averaged against fireflies), then 3×3 tent upsamples blended additively back up, and a final tent to full size in the tone-map pass, which averages the levels and mixes. New `bloom_shader.wgsl`; the tone-map shader gains bindings 2/3 and a branch that skips the read at 0. — **done**
- Level count scales with the frame: the last level is 4–7 texels on the short side, at most 8 levels, never 0 (a 1×1 frame gets one 1×1 level). The chain lives in `FrameTargets`, so a live window rebuilds it only on resize. — **done**
- One implementation: `RenderContext::draw` runs it, so `engine render`/`weft_render`, a reused context and `engine play`'s window all bloom. Smoke-tested `engine play` with the bloom scene under `xvfb-run` (`--max-ticks 30`, odd window size), and a bad strength there fails with the same structured error. — **done**
- Validation: negative, above 1, or non-finite is `RENDER_INVALID_BLOOM` with `context.bloom`; TOML `nan`/`inf` or a non-number are `SCENE_COMPONENT_ERROR` at load. — **done**
- Color grading, a threshold/knee, lens dirt, and a radius control — **not done, on purpose**. See [ADR-0038](decisions/0038-energy-conserving-bloom.md).

**Definition of done**: proven through the real CLI/scene surface.
- New `tests/bloom.rs` (engine-cli), on `render_bloom.toml` and its `bloom = 0` twin `render_bloom_off.toml`: bloom on is clearly warmer just above the ember and brighter beside the white-hot cube, the far sky moves by at most 3 levels, and the ember's own center doesn't get brighter; omitting `bloom` renders byte-identically to `bloom = 0.0`; the glow grows monotonically from 0 to 0.08 to 0.3; 1×1, 2×1, 3×2, 1×300, 257×131 and 8×8 render with and without MSAA; two renders are byte-identical and `engine test --scene` passes; a Lua script ramping `Camera.bloom` with the tick glows more at `--ticks 40` than at 1 (and tick 1 matches bloom off); `bloom` round-trips through `engine inspect`; negative and 1.5 fail with `RENDER_INVALID_BLOOM` naming the value, and a string, `nan` and `inf` with `SCENE_COMPONENT_ERROR`.
- New `render_bloom.toml`/`.golden.png` (256², night, bloom 0.08): an ember sphere at `[8, 2, 0.3]` and a small cube at `[6, 6, 6]` glow softly; the dim blue emitter, the lit cubes and the sky stay crisp. Reviewed side by side with `render_bloom_off.toml`, and at 1280×720 to check the glow's reach doesn't change with resolution. radv and lavapipe differ by at most 2 per channel.
- `engine-render` tests: `an_invalid_bloom_is_a_structured_error` (−0.1, −0.0001, 1.0001, 2, NaN, ±∞ built in Rust; 0 and 1 accepted) and `a_reused_context_follows_camera_bloom_between_frames` (one context: off, on, then 1×1 and 7×7 frames that rebuild the chain, then off and on again at the first size, each byte-identical to its first render). Unit tests for the level count (4–7 texel last level at 64², 256², 257×131, 1280×720, 1080p; the cap at 4K) and that tiny and thin frames get exactly one non-zero level.
- Existing goldens: all 14 golden scenes were rendered at 256² and 64² with the previous commit's binary and this one, on radv and on lavapipe, and are byte-identical.
- The campsite rendered with bloom 0.06 (a temporary scene copy, not committed) looks unchanged in daylight apart from a faint softening at the horizon.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean. The `engine-render` and `engine-cli` suites also pass with `VK_ICD_FILENAMES` pointing at lavapipe.

**Implementation notes**:
- Off is a uniform branch in the tone-map shader plus skipped passes. Both drivers produced byte-identical PNGs for every golden scene, so the branch didn't perturb the old arithmetic the way Phase 33's first emissive add did.
- TOML `inf` can't reach the render-time check: scene components go through JSON, which has no infinity, so it fails at load like `nan`. Non-finite strengths are covered from Rust.
- An energy-conserving mix at high strength softens the whole frame, not just the bright parts; the useful range is roughly 0.04–0.1.

## Phase 35 — Additive particles — **done** (2026-12-02)

**Goal**: flames and sparks for the campsite's fire, the third item in "Unblocks campsite M3". Emissive embers (Phase 33) and bloom (Phase 34) make hot things glow; nothing could yet put many small, short-lived glowing things in a scene, and nothing in the 3D passes blended.

- `ParticleEmitter` (engine-render, registered as a scene component): `rate` and `lifetime` required; `lifetime_jitter`, `seed`, `shape` (`point`/`disc`/`sphere`) with `radius`, `velocity` + per-axis `velocity_spread`, `acceleration`, HDR `color_start`/`color_end`, `size_start`/`size_end`, an optional sRGB sprite `texture` (a procedural soft disc without one). `deny_unknown_fields`. — **done**
- Particles as a pure function: particle `i` is born at `i / rate`, its randomness is a SplitMix64 hash of `(seed, i, stream)`, and its position, color and size are closed-form in its age. The renderer evaluates the live ones on the CPU in `extract_scene`, so a frame depends only on the component at that tick. — **done**
- The run clock: `age`, `emitting`, `stopped_at`, advanced by the new `particles` system (`ParticleEmitter::advance`). Switching off lets live particles finish; switching on restarts the run at age 0, so a fire lit at runtime starts from nothing; an idle emitter's clock stays still. The renderer treats a switched-on emitter whose restart hasn't been applied yet as empty, never pre-warmed. — **done**
- The draw: a new `particle_shader.wgsl` and one pipeline per MSAA count, last in the main pass (after the sky) into the multisampled HDR target. Instanced camera-facing quads, depth `Less` without write, blend `One + One` on color, alpha kept. One bind group per sprite, a per-frame uniform, a grow-only instance buffer. Nothing is bound or drawn when no particle is alive. Shared by `engine render`/`weft_render`, a reused context and `engine play` (smoke-tested under `xvfb-run` with `WAYLAND_DISPLAY` unset: 60 ticks at 333×211, exit 0; a bad emitter fails there with the same structured error). — **done**
- Validation and cap: bad values are `RENDER_INVALID_PARTICLE_EMITTER` naming the field, with `context.entity`; a scene whose emitters' summed capacity (`floor(rate × lifetime) + 1` each) exceeds 65 536 is `RENDER_TOO_MANY_PARTICLES` with `context.particles`/`context.max`. — **done**
- Sorted alpha blending, lit particles, soft particles, GPU evaluation, and orienting emitters by `Transform.rotation` — **not done, on purpose**. See [ADR-0039](decisions/0039-additive-particles-as-a-function-of-age.md).

**Definition of done**: proven through the real CLI/scene surface.
- New `tests/particles.rs` (engine-cli): the fire scene adds light where its flames are and darkens nothing compared with the same scene idle; an idle emitter renders byte-identically to no emitter; a cube in front of a particle hides it exactly while the same cube behind it is brightened, with MSAA 1 and 4; a sprite texture lights the quad's corners where the soft disc doesn't, and a missing sprite hash is `RENDER_ASSET_ERROR`; 1×1, 2×1, 3×2, 1×300 and 257×131 render with and without MSAA; two renders are byte-identical, the next tick differs, and `engine test --scene` passes; a Lua script lights an idle emitter at tick 30 — before then it draws nothing, and at tick 40 `inspect` shows a run about ten ticks old, with nothing yet near the height a pre-warmed emitter reaches; the dumped emitter round-trips through `inspect` and, written back into a scene, renders identically; sixteen bad scenes fail with `RENDER_INVALID_PARTICLE_EMITTER`, `RENDER_TOO_MANY_PARTICLES` or `SCENE_COMPONENT_ERROR`.
- New `render_particles.toml`/`.golden.png` (256², night, bloom 0.06): flames rising over a disc and shrinking from orange to dark red, a few sparks thrown up and pulled back down, a post in front hiding the fire's right edge. Reviewed at 256² and 512². radv and lavapipe differ by at most 1 per channel.
- `engine-render` tests: `a_reused_context_follows_particle_emitters_between_frames` (no emitter, young, old, a 1×1 frame, then each again byte-identical, and age 0 equal to no emitter) and `a_non_finite_particle_emitter_is_a_structured_error` (NaN and ±∞ in six fields, and a rate over the cap). Unit tests for purity, the steady-state count against capacity, a fresh run starting empty, idle and re-lit runs, draining after a stop, color and size over life, motion, the shapes' radius, validation and JSON defaults.
- Existing goldens: all 15 golden scenes rendered at 256² and 64² with the previous commit's binary and this one, on radv and on lavapipe, are byte-identical.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean. The `engine-render` and `engine-cli` suites also pass with `VK_ICD_FILENAMES` pointing at lavapipe.

**Implementation notes**:
- Births are a half-open window, `[0, end)`. With a closed one, an idle emitter at age 0 drew its first particle at birth.
- `age` is an `f32` the system accumulates and births are exact rationals in `f64`, so a birth landing exactly on a tick boundary can show for a frame at age ~0. That's still deterministic; tests use time steps that avoid the boundary when they count particles.
- Under `xvfb-run` on a desktop session, winit picks Wayland when `WAYLAND_DISPLAY` is set and the window never gets frames, so `engine play --max-ticks` never finishes. That happens with the previous binary too; unset it to smoke-test on Xvfb.
- No soft-particle fade yet: quads crossing the ground show a hard edge, so the golden's flames start 0.1 m up.

## Phase 36 — Environment-map crossfade — **done** (2026-12-02)

**Goal**: let the campsite's sky go from day to dusk, the fourth item in "Unblocks campsite M3". On 2026-12-02 the user chose a crossfade to a CC0 dusk HDRI over tinting the day map or a procedural sky. The sky on screen and the light on surfaces have to fade together.

- `[environment]` gains `map_b`, `map_b_intensity`, `map_b_rotation`, `map_b_lighting_clamp` and `map_blend` (0 = only `map`, 1 = only `map_b`), and `EnvironmentSettings` gains the same five fields. Settings are per map and don't inherit, because two photographs' suns differ in azimuth and exposure. — **done**
- Confirmed that every render path clones `EnvironmentSettings` from the sim each frame (`Game::render_scene` after the ticks, `engine play` every redraw), so a Rust system writing the resource drives the fade. Lua scripts can't reach resources, which is left as a follow-up. — **done**
- Renderer: a second always-allocated specular cube (lighting binding 7) and SH set (`LightingUniforms::ibl_b`/`irradiance_sh_b`, 240 → 400 bytes), each slot cached by its own source, with `map_b` prefiltered as soon as it's set. A second equirect in the sky bind group (binding 3), with uploaded equirects cached by hash, two at most. Both shaders mix the two lookups at `intensity × weight`, behind a uniform `blend > 0` branch. One implementation in `RenderContext::draw`, so `engine render`/`weft_render`, a reused context and `engine play` share it (smoke-tested under `xvfb-run`: the golden scene at 333×211 for 30 ticks, exit 0; `map_blend = 1.5` there fails with the same structured error). — **done**
- Validation: structure at load (`SCENE_PARSE_ERROR`: `map_b` without `map`, any `map_b_*` or `map_blend` without `map_b`), values every frame (`RENDER_INVALID_ENVIRONMENT` naming the key: blend non-finite or outside `[0, 1]`, blend above 0 with no `map_b`, `map_b` with no `map`, bad `map_b_*` values), and the asset (`RENDER_ASSET_ERROR`: `map_b` not an environment map or not in the store, even at blend 0). — **done**
- Campsite asset prep: `syferfontein_1d_clear_puresky` (CC0, Poly Haven, 2K like the day map) added to `assets-src/polyhaven.toml` and fetched, imported as `4740687056bea3de83f31b30c26a1093fd555ed11996a4277870060d95352f25`. The scene is unchanged; wiring the day cycle is the next, game-side step. — **done**
- N-map blending, a prefiltered-result cache for swapping pairs, and a Lua environment API — **not done, on purpose**. See [ADR-0040](decisions/0040-environment-map-crossfade.md).

**Definition of done**: proven through the real CLI/scene surface.
- New `tests/environment_crossfade.rs` (engine-cli). A `map_b` with the blend omitted or 0 renders byte-identically to one map, both looking at the sky and at a sphere filling the view. Blend 1 matches the dusk map used alone with the same intensity and rotation, within 1 level. Over blends 0, 0.25, 0.5, 0.75 and 1, the sky and an environment-lit sphere both lose blue and gain red relative to blue at every step. `map_b_rotation` moves only the dusk sun. The golden scene passes `engine test`, loads in `engine inspect`, and renders byte-identically twice. A test `Game` whose `dusk_fade` system writes `map_blend = tick / 40` renders byte-identically to the static scene at 0, 0.5 and 1 after 0, 21 and 60 ticks. Fifteen bad inputs fail with `RENDER_INVALID_ENVIRONMENT`, `RENDER_ASSET_ERROR` or `SCENE_PARSE_ERROR`, each naming the key or hash.
- New fixture `tests/fixtures/hdr/test_dusk.hdr`, from `tools/asset-gen/generate_test_sky.py --dusk`: a purple zenith over an orange horizon, a dark ground, and a low orange sun at +Z, 8° up. The generator's day output is still byte-identical. Imported into the fixture store as `f3175792…`.
- New `render_environment_crossfade.toml`/`.golden.png` (256², blend 0.5, `map_b_rotation` 45 so both suns are in view). Reviewed beside the same scene at blends 0 and 1: the day sun and the dusk sun at half strength over a mixed sky, a mirror sphere reflecting the mix, and the rough sphere warming toward dusk. radv and lavapipe differ by at most 2 per channel.
- `engine-render` tests. `a_reused_context_follows_the_environment_crossfade_between_frames` runs one context through one map, a second map at 0, 0.5, 1, swapped maps, back to one map, then 0.5 again. Each frame is byte-identical to a fresh context's, and a second map at 0 equals none. `an_invalid_environment_crossfade_is_a_structured_error` covers NaN, ±∞, −0.01 and 1.01 blends, a blend with no `map_b`, `map_b` with no `map`, and bad `map_b_*` values; 0 and 1 are accepted.
- Existing goldens: all 17 golden scenes rendered at 256² and 64² with the previous commit's binary and this one, on radv and on lavapipe, are byte-identical.
- The campsite, rendered from a scratch copy with `map_b` set (not committed): at blend 1 the sky pales toward the horizon and a warm orange band runs along it. Facing the sun, the dusk sun sits on the horizon. Mid-blend, the two flat pure-sky horizons line up with no seam. With the day sun `Light` dimmed (the day cycle's job), it reads as dusk.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean. The `engine-render` and `engine-cli` suites also pass with `VK_ICD_FILENAMES` pointing at lavapipe.

**Implementation notes**:
- Keeping blend 0 exact took one detail: the one-map path's final `× map_intensity` became `× intensity`, a variable that holds `map_intensity` unless the branch runs, which sets it to 1 after folding the intensities into the weights. Both drivers compile that to the old arithmetic.
- The second map at blend 0 still costs its prefilter and its equirect upload, deliberately. A fade starting later then never stalls, and a bad `map_b` fails at the first frame instead of whenever the blend first moves.
- `inspect` shows nothing of the environment: resources aren't in the world dump. That's true of every `[environment]` value, not just the blend, so a system's fade is visible only in renders.
- Picking the dusk map: every Poly Haven pure sky has the same flat horizon as the day map's `autumn_field_puresky` (sky-only edits, no tree line), and they put the sun at nearly the same azimuth. Of the clear-sky sunsets, `syferfontein_1d_clear_puresky` has a darker sky, an orange horizon band, and the sun as a disc 0.9° up at 36°, against the day sun's 36.4°. `syferfontein_0d_clear_puresky`, with the sun just set and no disc, is the alternative if the fire should be the only key light.

## Phase 37 — Scene settings in the world dump — **done** (2026-12-02)

**Goal**: make the environment visible to an agent. Since Phase 36 a game system writes `EnvironmentSettings` every tick to fade day to dusk, but the world dump held only entities. `inspect` couldn't show the fade, and `engine test` couldn't catch a nondeterministic write to it. On 2026-12-02 the user asked for the long-term fix: put the environment in the dump.

- `engine_core::inspect::sim_to_json(&Sim, seed, dumpers)` replaces `world_to_json`. The rename is deliberate, so callers fail to compile rather than silently dropping the settings. It adds top-level `environment` (`EnvironmentSettings`, field names as in `[environment]`) and `audio` (`AudioSettings`, as in `[audio]`); both derive `Serialize`. One function, so `inspect`, `run`'s `world`, `test`'s diff, `replay` snapshots and every MCP tool get it. — **done**
- Shape: always present, with every field, defaults included, `null` for an absent map. That holds for scenarios and for scenes with no table. `audio` is included because it's the same mechanism (a scene table loaded into an always-present resource that a system can write and `mix` reads). Other resources and `dt` are not included. — **done**
- Recordings embed no dumps (only source, seed, ticks and `dump_every`), so every recording loads unchanged and no version bump is needed. Replay prints the new keys. — **done**
- Round trip matches components: drop the `null`s, and with a `map` also the hemisphere keys (ADR-0031 rejects them beside a map). The loader's checks are unchanged. — **done**
- AGENTS.md's output-shape section documents the five keys. ADR-0040's "inspect doesn't show the environment" now points at ADR-0041. A generic resource-dumper registry is **not done, on purpose**. See [ADR-0041](decisions/0041-scene-settings-in-the-world-dump.md).

**Definition of done**: proven through the real CLI/MCP surface.
- `engine-core` unit test `sim_to_json_always_dumps_the_settings_resources_in_full`: the five keys, all twelve environment fields at their defaults on a bare `Sim`, and a write to either resource appearing in the next dump.
- `tests/environment_crossfade.rs` (engine-cli). `engine inspect --format json` on the crossfade golden shows both hashes, the blend, `map_b_intensity`/`map_b_rotation`, the filled-in defaults and `audio`. `a_system_fading_the_environment_shows_in_inspect`: a `dusk_fade` system writing `map_blend = tick / 40` dumps 0, 0.25, 0.5 and 1 after 1, 11, 21 and 60 ticks. `engine_test_catches_a_nondeterministic_environment_write`: a system writing the blend from a process-global counter fails `verify_determinism` with equal entities and audio and different `map_blend`, and `cli::run_from(.., ["test", ..])` exits non-zero, while the deterministic system passes both ways. `the_dumped_environment_round_trips_into_a_scene`: a mid-fade dump written back as `[environment]` reloads identically.
- New `crates/engine-mcp/tests/world_dump.rs`. Through the `engine-mcp` binary, `weft_inspect` on the crossfade scene returns the same keys and values, and on the `basic` scenario all twelve defaults with `map: null`. Through an in-process `WeftServer::for_game` over a duplex pipe, `weft_inspect` shows the system's blend at tick 21, and `weft_test` returns `"status": "pass"` for the deterministic system and `"fail"` for the leaky one, with the runs differing only in `environment.map_blend`.
- No golden JSON existed, and every existing test reading `entities` passes unchanged.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- The settings serialize like components: `f32` widens to `f64` (`0.35` prints as `0.3499999940395355`), and a non-finite value becomes `null`.
- `engine test` on the stock `engine` binary can't host a custom system, so the nondeterministic case goes through `cli::run_from` with a test `Game`. That's the same entry point a game binary's `main` calls.

## Phase 38 — Sun disc at the directional light — **done** (2026-12-02)

**Goal**: one sun in the sky, always where the light comes from, the first item in "Unblocks campsite M4" (*campsite P36*). Mid-crossfade, both HDRIs' clipped suns showed at partial strength (a few percent of 65408 is still white), the day one 29° up and the dusk one on the horizon, while the sun `Light` the day cycle moves was between them.

- `[environment]` gains `sun_disc_size` (angular diameter in degrees, `[0, 90]`, default 0.53, 0 = no disc) and `sun_disc_intensity` (≥ 0, default 1), and so do `EnvironmentSettings` and the world dump's `environment` (ADR-0041). Either key without a `map` is `SCENE_PARSE_ERROR`, and bad values are `RENDER_INVALID_ENVIRONMENT` naming the key, checked every frame. — **done**
- The disc: drawn by the sky shader at the shadow-casting directional `Light`'s `-direction` (no caster, no disc). Its mean radiance is the light's `color × intensity × sun_disc_intensity` over its solid angle, so it delivers the light's own irradiance. It has solar limb darkening (u = 0.6, mean-normalized), an edge antialiased over one pixel's angle, a sub-pixel disc drawn half a pixel wide with its energy kept, and a hue-preserving cap at 60 000 for `Rgba16Float`. It sits behind a uniform branch, so a scene without a disc is the old arithmetic. The sky uniform grows from 96 to 128 bytes. — **done**
- Each map's own sun leaves the visible sky: new `engine-render/src/sun.rs::remove_sun`, run on the CPU at upload, with sky equirects now cached by hash *and* clamp. It clamps at the map's lighting clamp, then scales the symmetric aureole around a high sun down to the surrounding sky by a measured radial profile (per-ring median above the horizon, clipped texels left out, non-increasing), fully to half the radius and eased to nothing at `min(20°, the sun's elevation)`. A sun on the horizon is only clamped, so the dusk map keeps its sunset glow. A clamp above a map's sun keeps it in the sky, as it does in the lighting. IBL is unchanged. — **done**
- Campsite: no scene change needed. The defaults give one 0.53° sun at the `sun` light through the whole cycle. The scene's environment comment now says so. — **done**
- An authored disc color, a disc per directional light, a disc without a map, the disc in reflections, and the photograph's aureole redrawn around the light — **not done, on purpose**. See [ADR-0042](decisions/0042-sun-disc-at-the-directional-light.md).

**Definition of done**: proven through the real CLI/scene surface and on the campsite.
- New `tests/sun_disc.rs` (engine-cli), through `engine render`/`inspect`. At the default clamp, looking at the day map's sun shows no sun, and with `map_lighting_clamp = 100` it's back. A shadow-casting light draws a disc (1–4 white pixels at 32², 30° FOV) exactly where it comes from and nowhere else, following it to three directions. A non-shadow-casting light draws none. `sun_disc_size` 0 draws none, and 2° < 8° in white pixels. A dimmed disc is warmer under an orange light than a white one, and brighter than the sky. **The P36 case**: day→dusk at blend 0.5 with the light between the two maps' suns shows no sun toward either map's sun and one at the light. `inspect` shows both settings. Seven bad inputs fail with `RENDER_INVALID_ENVIRONMENT` or `SCENE_PARSE_ERROR`, naming the key.
- New `render_sun_disc.toml`/`.golden.png` (256²): the crossfade golden's skies at 0.5 with a warm shadow-casting light between them, a 3° disc dimmed to show its limb. Reviewed at 512² beside the same scene with the light turned (the disc moves with it) and at the default size and intensity (a small white sun). radv and lavapipe differ by at most 6 per channel.
- Goldens moved on purpose, reviewed old beside new: `render_skybox` (the blocky test sun is gone; its 0.53° disc sits at the matching `Light`) and `render_environment_crossfade` (both suns gone; no caster, so no disc). radv and lavapipe agree within 1. The other 15 golden scenes render byte-identically to the previous commit's binary at 64² and 256². Three orientation tests that used a fixture map's sun as a marker now raise the clamp to keep it.
- `engine-render` tests: `a_reused_context_follows_the_sun_between_frames` (one context through clamp 16 → 100 → 16, size 0, and a moved light, each frame byte-identical to a fresh context's), `an_invalid_sun_disc_is_a_structured_error` (0 and 90 accepted). Unit tests: `the_sun_disc_carries_the_lights_irradiance` (direction, radius, `E/Ω` to 1e-4; no caster, zero direction or size draws none), and `sun.rs`'s five (nothing above the clamp leaves the map bit-identical, a 65408 sun and its 1/θ² glow fall to within 15% of the sky, texels beyond the radius keep their bits, a sun on the horizon is exactly clamped, deterministic).
- The campsite, from a scratch copy of the scene facing the sun (yaw −126°, pitch +14°), rendered at ticks 60, 3600, 7200, 10 800 and 14 400: one sun every time, centred where the light comes from, descending from 29° into the dusk map's glow. With the previous binary, the same view at 7200 shows the day map's sun 29° up and the dusk map's on the horizon, and nothing at the light. Screenshots: [`2026-12-02-m4-sun-disc-before.jpg`](../games/campsite/screenshots/2026-12-02-m4-sun-disc-before.jpg) (previous binary, tick 7200), [`-start`](../games/campsite/screenshots/2026-12-02-m4-sun-disc-start.jpg), [`-mid`](../games/campsite/screenshots/2026-12-02-m4-sun-disc-mid.jpg) and [`-end`](../games/campsite/screenshots/2026-12-02-m4-sun-disc-end.jpg) (60, 7200, 14 400). The standard view (`campsite render`) is byte-identical to the previous binary's at 60, 7200 and 14 400, since the sun is behind the player.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean. The `engine-render` and `engine-cli` suites also pass with `VK_ICD_FILENAMES` pointing at lavapipe.

**Implementation notes**:
- The roadmap's literal fix, clamping the visible sky at the lighting clamp, was rendered first. It fixed the dusk map but left the day sun as a 1.8°-radius plateau at 16, which tone-maps to a white disc and still read as a second sun mid-cycle. That's what led to removing the aureole.
- Three removal methods were tried before the median profile. A harmonic inpaint read as a flat pale disc and broke the horizon band. A ring-*minimum* profile left a dark spot at the old sun. A fixed 20° radius without the elevation cap blew a blue hole with a hard dome edge into the dusk map's sunset glow, which lies almost entirely above the clamp. Easing the correction over the outer half of the radius removed a faint ring that a hard cut at 10° left.
- With intensity 1 the disc is far past white at both ends of the cycle. At dusk it's a white core in a warm bloom inside the photographed glow. Showing the light's orange in the disc itself takes a `sun_disc_intensity` around 10⁻³, a look call left to the play-test.
- A faint dome edge remains around the dusk map's sun, where its above-clamp glow plateaus at 16 × `map_b_intensity`. It's visible only when facing the sun near the end of the cycle.

## Phase 39 — Occlusion maps + specular occlusion — **done** (2026-12-02)

**Goal**: the second item in "Unblocks campsite M4" (*campsite P15*). Image-based lighting saw the whole, unoccluded sky at every texel, so the glossy scanned props reflected it in their crevices too, a bluish sheen the M3 play-test saw on all of them. Every Poly Haven scan ships AO in its ARM map's R channel, already bound as the metallic-roughness texture and never read.

- `Material.occlusion_texture` (linear, R channel; glTF's `occlusionTexture`) and `occlusion_strength` (`[0, 1]`, default 1; glTF's `strength`). Occlusion applies to image-based lighting only: `ao = 1 + strength × (R − 1)` multiplies the IBL diffuse and multiple-scattering terms, and Lagarde's specular occlusion `saturate((n·v + ao)^exp2(−16α − 1) − 1 + ao)` the single-scattering reflection. Direct light is never occluded. — **done**
- Material group binding 5. An occlusion texture that is the material's metallic-roughness texture (an ORM/ARM map) is bound from the same upload. The effective strength rides in the per-draw uniforms' `material.w` (0 without a texture), and the shader skips occlusion behind a uniform branch at 0. Runtime-mutable: re-read every frame, and the texture is part of the bind-group cache key. — **done**
- `occlusion_strength` outside `[0, 1]` or non-finite is `RENDER_INVALID_MATERIAL` naming the field, with or without a texture; a misspelled key or `nan` is `SCENE_COMPONENT_ERROR`; an unknown texture hash `RENDER_ASSET_ERROR`. — **done**
- glTF import reads `occlusionTexture` and `strength`; the fragment gains `occlusion_texture` only when there is one, and `occlusion_strength` only when it isn't 1. It doesn't infer occlusion from a metallic-roughness texture's R channel (glTF says it's unused). — **done**
- Campsite: every prop's ARM map (`scenes/props.toml`) and the ground's are named as `occlusion_texture` too. — **done**
- Fading IBL specular by the sun's shadow, for shadowed faces — **not done, on purpose**: tried, but non-physical, and most of what's left on a shadowed face is diffuse sky light. Logged as campsite P37. See [ADR-0043](decisions/0043-occlusion-maps-and-specular-occlusion.md).

**Definition of done**: proven through the real CLI/scene surface and on the campsite.
- New `tests/occlusion.rs` (engine-cli), through `engine import`/`render`/`inspect`: a cube lit only by an even sky, with a half-occluded ORM texture as both its metallic-roughness and occlusion map, goes black on the occluded half, stays identical on the open half, and lands between at strength 0.5; lit only by a direct light, occlusion changes no byte. A strength with no texture is an exact no-op. A Lua script ramping `occlusion_strength` darkens the render as `--ticks` grows. `inspect` round-trips both fields. Six bad inputs fail with their codes. Importing the new `box_orm.gltf` fixture (`occlusionTexture` = `metallicRoughnessTexture`, strength 0.5) gives one hash on both lines plus `occlusion_strength = 0.500000`, and the pasted fragment renders; `box_textured_mr.gltf` gets no occlusion lines.
- New `render_occlusion.toml`/`.golden.png` (256²): three glossy cubes with one generated ORM texture (`tools/asset-gen/generate_orm_tile.py`, imported to the fixture store), unoccluded, at strength 0.5 and at 1. The sky-lit front faces show the texture's grooves and a dimmer sky reflection with strength; the sunlit tops barely change. Passes on radv and lavapipe.
- All 18 existing golden scenes render byte-identically to the previous commit's binary, on radv and on lavapipe.
- `engine-render` tests: `occlusion_darkens_image_based_light_but_not_direct_light` (the shared ORM upload path), `a_reused_context_follows_occlusion_strength_between_frames`, `an_invalid_occlusion_strength_is_a_structured_error`. Unit tests for the `Material` serde defaults and the texture-cache key. `engine-assets` import tests for the ORM fixture and for not inferring occlusion.
- The campsite, before (previous binary) and after: the standard view, a close view of the near stone and the fire pit, and the boulder's shadowed side. The bench's inside corners, the fire pit's inner faces, the crate's seams and the rocks' cracks darken; flat faces don't, and nothing goes muddy. About 65% of the standard view's pixels change, by 4.7 levels on average and up to 72. Screenshots: [`2026-12-02-m4-occlusion-before.jpg`](../games/campsite/screenshots/2026-12-02-m4-occlusion-before.jpg)/[`-after`](../games/campsite/screenshots/2026-12-02-m4-occlusion-after.jpg), [`-close-before`](../games/campsite/screenshots/2026-12-02-m4-occlusion-close-before.jpg)/[`-close-after`](../games/campsite/screenshots/2026-12-02-m4-occlusion-close-after.jpg), [`-shadow-side-before`](../games/campsite/screenshots/2026-12-02-m4-occlusion-shadow-side-before.jpg)/[`-shadow-side-after`](../games/campsite/screenshots/2026-12-02-m4-occlusion-shadow-side-after.jpg).
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean. The `engine-render` and `engine-cli` suites also pass with `VK_ICD_FILENAMES` pointing at lavapipe.

**Implementation notes**:
- The change on the campsite is real but modest: AO maps darken cavities, and a scan's flat faces have AO near 1. The boulder's shadowed side barely moves, and it's where the sheen reads most.
- Measuring that face: the IBL reflection is about half its brightness (the normal map tilts many texels toward grazing, where the single-scattering reflectance averages 0.12 and reaches 0.25), but removing the reflection entirely, or doubling the rock's roughness, still leaves it pale blue. The rest is diffuse light from below the horizon: the "puresky" HDRI is still bright blue down to −10° and supplies ~40% of a vertical face's irradiance, where real ground would bounce dim brown. Logged as P37.
- Shadow-modulated specular (`mix(0.3, 1, sun visibility)`) was rendered as an experiment and dropped (see the ADR).

## Phase 40 — Packaging — **done** (2026-12-02)

**Goal**: the last item in "Unblocks campsite M4": a standalone build someone else can run, without `cargo run -p <game>` or the fetch scripts. A game binary's scene and asset store were `CARGO_MANIFEST_DIR` paths baked in at compile time, scripts resolved against the working directory, and nothing said which store files a scene needs.

- `<game> package [scene] --out <dir> [--assets-dir] [--notes <file>] [--allow-debug] [--format json]`, a subcommand of the shared CLI, so every game binary and the stock `engine` have it. It packages the running executable (`current_exe()`); a debug build needs `--allow-debug`. One implementation, `Game::package(&PackageOptions)`. CLI-only, no MCP tool. — **done**
- The package is a directory: the binary, `weft-package.toml`, `scenes/` (the scene and its prefab files at their relative paths), scripts at their relative paths, `assets/` with only the referenced store files, a generated `README.md`, and the game's `NOTES.md`. — **done**
- What goes in: the scene is loaded as `run` would load it, and every asset hash in the tick-0 world dump (game components included) and in each script's source is bundled. Missing ones are all reported in one `PACKAGE_ASSET_MISSING`. — **done**
- Staged at `<out>.partial`, loaded once from there as a check (`PACKAGE_VERIFY_FAILED`), then moved into place. An existing `--out` is replaced only if it's empty or an earlier package (`PACKAGE_OUT_UNUSABLE` otherwise). Prefab files outside the scene's directory and absolute or `..` script paths are `PACKAGE_UNPORTABLE_PATH`. — **done**
- At startup, `cli::run_from` calls `Game::resolve_package()`: a `weft-package.toml` beside the executable replaces the game's default scene, asset store and notes with the package's, and sets the new `Game::script_root`. With no manifest nothing changes, so `cargo run -p campsite` is as before. A bad manifest is `PACKAGE_MANIFEST_INVALID`. — **done**
- Relative `Script.path`s resolve against `Game::script_root` when set (`engine_cli::script_file`, `ScriptHost::load_file_from`), in batch commands, `--watch` and `play`. Unset, they resolve against the working directory as before. — **done**
- Campsite: `Game::with_notes` names the new `games/campsite/NOTES.md` (controls, and credits for every Poly Haven and Freesound asset). — **done**
- An archive format — **not done, on purpose**: a directory runs in place, and `tar -czf` makes the archive. See [ADR-0044](decisions/0044-self-packaging-game-binaries.md).

**Definition of done**: proven through the real CLI on the campsite and in tests.
- The campsite, packaged with `cargo run --release -p campsite -- package --out <scratch>/dist/campsite`: 49 assets (the whole store, which is exactly what the scene uses), about 116 MB, 82 MB as `.tar.gz`. Extracted into another directory, with the repo's `games/campsite/assets`, `scenes` and `NOTES.md` renamed away, and run from `/tmp`: `render --to` writes a 1280×720 PNG byte-identical to the source tree's, and `inspect`, `mix`, `test` and a re-`package` from inside the package all succeed.
- New `tests/package.rs` (engine-cli), through the real `engine` binary: a package of the scripted `mix_demo.toml` holds exactly the binary, manifest, README, scene, script and the one clip (named by both the scene and the script); moved and run from an unrelated directory, its `test` passes on the packaged scene, its `inspect` equals the source scene's, and its `mix` is byte-identical; a moved package of `render_occlusion.toml` renders byte-identically; prefab libraries keep their relative place and notes become `NOTES.md`; missing assets, unportable prefab and script paths, an unusable `--out`, a debug build, and four kinds of broken manifest each fail with their codes; an earlier package is replaced and a non-package directory left alone.
- Unit tests for the hash scan, portable paths and dump locations. The campsite's `package_notes_credit_every_fetched_asset` keeps `NOTES.md` in step with its fetch manifests.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- The packaged campsite was not played in a window here; that's the M4 play-test.
- The release binary links glibc and `libasound.so.2` dynamically and loads Vulkan at runtime; the generated README lists them. Only Linux x86_64 is verified.

## Phase 41 — Ground-occluded lower hemisphere — **done** (2026-12-02)

**Goal**: a P37 fix, added to "Unblocks campsite M4" after the user's play-test of the occlusion build still found the props' blue shadowed sides bad (*campsite P37*). The campsite's "puresky" HDRIs have no ground in them, so their bright blue lower half lit every vertical face from below, through both the SH irradiance and the prefiltered reflection.

- `[environment] ground_albedo` (linear RGB, each in `[0, 1]`, unset by default), in `EnvironmentSettings` and the world dump (`null` when unset, ADR-0041). With it, image-based lighting sees a uniform ground below the horizon instead of each map's lower half. Lighting only: the visible sky is unchanged. — **done**
- The ground's radiance is `albedo × (E_sun + E_sky) / π`, re-derived every frame in `draw()`. `E_sun` sums every directional `Light`'s `color × intensity × max(−d̂.y, 0)`. `E_sky` is each map's exact upper-half irradiance on the clamped map (new `Ibl::sky_up`), weighted by the maps' intensities and `map_blend` as the shader weights them. So it follows the day cycle's sun and crossfade with no game code. — **done**
- Prefilter: with a ground, each slot's equirect has the texels below the horizon zeroed before the SH and the cube. `IblSource::Map` gains a `ground` flag, so only switching the ground on or off re-prefilters. — **done**
- Shader: after the crossfade, behind a uniform `ground.w > 0` branch, the ground adds `(1 − n.y) / 2` of its radiance to the diffuse and `lobe(y, lod)` of it to the specular. New `ibl::ground_lobe()` measures the share of each prefiltered level's lobe below the horizon once per process, through the same equirect → cube → GGX code (6 × 64 entries at `y = sign(s)·s²`). It rides in the lighting uniform, which grows by 1552 bytes, with the ground's radiance in a new `ground` vec4. Both the static and skinned shaders' `Lighting` structs gain the fields. — **done**
- `ground_albedo` without a `map`, or with the wrong shape, is `SCENE_PARSE_ERROR` at load; out of `[0, 1]`, non-finite, or set by a system without a map, it's `RENDER_INVALID_ENVIRONMENT` naming the key, checked every frame. — **done**
- Campsite: `ground_albedo = [0.10, 0.06, 0.03]`, `forest_ground_06`'s mean linear albedo (measured from the texture), with a scene comment saying why. — **done**
- A soft horizon band, a per-map ground, reusing `ground_color`, drawing the ground in the visible sky, and shadowing the ground term — **not done, on purpose**. See [ADR-0045](decisions/0045-ground-occluded-lower-hemisphere.md).

**Definition of done**: proven through the real CLI/scene surface and on the campsite.
- New `tests/ground.rs` (engine-cli), through `engine render`/`inspect`, on a new ground-free fixture map (`tools/asset-gen/generate_test_sky.py --puresky`: the day test sky with its gradient, not its sun, mirrored below the horizon). A rough sphere's shadowed underside is sky-blue without a ground and warm with a brown one. The background rows (sky above and below the horizon) are byte-identical either way. With a ground, the underside dims with the sun's intensity; without one it doesn't change. Crossfaded to a map of intensity 0, the sunlit ground still lights it, in its own colour. `inspect` shows `null` and the albedo. Six bad inputs fail with `RENDER_INVALID_ENVIRONMENT` or `SCENE_PARSE_ERROR`, naming the key.
- New `render_ground.toml`/`.golden.png` (256²): the puresky map with a brown ground, the sun from the map's sun, and the camera on the objects' shadowed sides. The rough sphere's underside and the cube's shadowed face are warm, and the mirror sphere reflects the ground below its equator. Reviewed at 512² beside the same scene without the ground (pale blue undersides, a mirror reflecting sky all round). radv and lavapipe differ by at most 1.
- All 19 existing golden scenes render byte-identically to the previous commit's binary at 96² and 256².
- `engine-render` tests: `a_reused_context_follows_the_ground_between_frames` (on, a new albedo, a dimmer sun, a crossfade, off and on again, each frame byte-identical to a fresh context's) and `an_invalid_ground_is_a_structured_error`. Unit tests: `ibl.rs`'s three (the lobe is a monotone share, symmetric about the horizon, a step for a mirror and a ramp for a rough lobe; a uniform 512 × 256 map zeroed below the horizon plus a ground of the same radiance prefilters back to it within 4% at every level, with sky-only SH; zeroing leaves the upper half and `sky_up` alone) and `gpu.rs`'s two (the directional lights' share, and the ground following the crossfade's weights).
- The campsite, before (the previous binary, byte-identical to this one without the key) and after, from the scratch view scenes Phase 39 used: the standard view, the close view of the near stone, the boulder's shadowed side, and the standard view and the boulder at dusk (tick 14 400). On the boulder's shadowed face, blue/red falls from 1.29 to 0.97 and brightness by about 30%. It reads as the rock's own warm grey-brown, not pale blue, and not flat. In the standard view the near boulder's shadowed side loses its blue cast and the rest barely moves (64% of pixels change, by 0.8 levels on average). At dusk the props lose the orange glow the dusk map's bright horizon band gave them from below, and the boulder, backlit by the sunset, reads as a dark warm rock instead of glowing pale. The visible sky moves by at most 1 level, which is bloom spreading the changed props. Screenshots: [`2026-12-02-m4-ground-before.jpg`](../games/campsite/screenshots/2026-12-02-m4-ground-before.jpg)/[`-after`](../games/campsite/screenshots/2026-12-02-m4-ground-after.jpg), [`-close-before`](../games/campsite/screenshots/2026-12-02-m4-ground-close-before.jpg)/[`-close-after`](../games/campsite/screenshots/2026-12-02-m4-ground-close-after.jpg), [`-shadow-side-before`](../games/campsite/screenshots/2026-12-02-m4-ground-shadow-side-before.jpg)/[`-shadow-side-after`](../games/campsite/screenshots/2026-12-02-m4-ground-shadow-side-after.jpg), [`-dusk-before`](../games/campsite/screenshots/2026-12-02-m4-ground-dusk-before.jpg)/[`-dusk-after`](../games/campsite/screenshots/2026-12-02-m4-ground-dusk-after.jpg), [`-shadow-side-dusk-before`](../games/campsite/screenshots/2026-12-02-m4-ground-shadow-side-dusk-before.jpg)/[`-shadow-side-dusk-after`](../games/campsite/screenshots/2026-12-02-m4-ground-shadow-side-dusk-after.jpg).
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean. The `engine-render` and `engine-cli` suites also pass with `VK_ICD_FILENAMES` pointing at lavapipe.

**Implementation notes**:
- The backlog's literal fix, baking a ground colour into the prefiltered maps, would have fixed the day but kept a lit ground at dusk, and re-prefiltering every tick to follow the sun isn't affordable. Splitting the ground out as a per-frame uniform, with a lobe table measured through the prefilter itself, keeps it exact and cheap.
- Under a very blue sky, a brown albedo gives only a mildly warm ground, since the ground is lit by that sky. The CLI tests use a deliberately saturated albedo for that reason.
- The rocks still show glossy streaks where they reflect the sky above (the scans' roughness 0.3–0.5). That's left to the play-test as a separate look call, unchanged here.

## Phase 42 — Second vertical slice scaffold: the alley — **done** (2026-12-02)

**Goal**: with the campsite finished at M4, start a second, larger vertical slice that pushes the engine where the campsite never did: night, many lights, an enclosed space, a scene assembled from modular kits. The user chose the setting (a back alley from Poly Haven's CC0 "hidden_alley" collection), the time of day (dusk into night) and the gameplay (a small errand plus ambient life, from M3). See [ADR-0047](decisions/0047-the-alley-as-the-second-vertical-slice.md).

- **The first-person controller is an engine built-in.** The campsite's `FirstPerson`/`FirstPersonCamera` and their two systems moved unchanged (`git mv`) into a new crate, `engine-controller`, registered by `engine_cli::registry` under the same names, so the stock `engine`, `engine-mcp` and every game load a first-person scene. The campsite dropped its copy; its scene didn't change. Closes *campsite P14*. — **done** ([ADR-0046](decisions/0046-shared-first-person-controller.md))
- New `games/alley` crate: `engine_cli::Game` with the default scene, the store, a 1280×720 default, `alley mcp`, and `NOTES.md`; `main` is one line. No game components or systems yet: the controller is the engine's and the rest is scene data. — **done**
- Assets: `assets-src/polyhaven.toml` (16 Poly Haven assets: the two modular facade kits, three lamps, the gate, the shutter, barriers and clutter at 1K, `asphalt_02`, and `qwantani_dusk_2_puresky` at 2K) and `assets-src/audio.toml` (a CC0 Freesound city-night recording cut into a 96 s loop). ~78 MB downloaded, a ~190 MB store, gitignored like the campsite's. — **done**
- `assets-src/facades.py`: imports each facade kit, maps the importer's `imported_<n>` parts back to their glTF nodes and materials, keeps one copy of each 3 m module, cancels its catalogue position, and lays the walls out from per-storey token tables into `scenes/facades.toml` (three prefabs, 424 parts, plus one box collider per wall). — **done**
- `scenes/alley.toml` + `scenes/props.toml`: a 6 m × 42 m alley (apartments on the west, 3 storeys; the factory on the east, 4), a brick end wall with the iron gate, barriers and a pole lamp at the mouth, four wall lamps, a floodlight over the graffitied roller shutter, a covered car and clutter; dusk sky at `map_intensity` 0.15 with `ground_albedo`, a faint moon as the only shadow caster, warm point lights as prefab parts at each lamp's bulb, emissive lamp glass and eight lit windows, bloom, and the city loop. 498 entities, 475 drawables. — **done**
- `games/alley/ROADMAP.md`: milestones M0–M4 with "Unblocked when" lists, and an 18-item pain-point log from this phase, triaged into `/ROADMAP.md` (a new "Unblocks alley M1" group: alpha modes and cutout, `KHR_texture_transform`, spot lights, spot and point shadows, cascades, local light probes; most moved from the rendering backlog), the game, or accepted. — **done**
- The slice loop is now written once, in `games/README.md`, as ADR-0027 asked of a second game. — **done**

**Definition of done**:
- Baseline screenshots in `games/alley/screenshots/` (1280×720, tick 60), reviewed: `2026-12-02-baseline.jpg` (`alley render`, the start looking north), `-gate` (halfway, toward the gate), `-lamp` (up at a wall lamp), `-mouth` (back toward the barriers). The kits assemble cleanly into two continuous facades with doors, windows, garage doors, trims and crowns; the lamps light their walls; the dusk band glows over the gate. The most visible problems: the alley is lit as evenly as an open square (P1, high: IBL sees the whole sky from the canyon floor, so the sky was dimmed to 0.15 to let the lamps show), milky opaque window glass (P5), omnidirectional, shadowless lamps (P6, P7), and moon shadows ending ~26 m out (P18).
- The controller lift: the campsite's `render` PNG and `inspect --ticks 120` JSON are byte-identical before and after, and all its tests pass with only their imports changed. New `crates/engine-cli/tests/first_person.rs` loads a first-person fixture scene through the stock `engine inspect`: the body settles, the camera sits at the 1.665 m eye looking along the authored pitch.
- New `games/alley/tests/cli.rs` (the default scene and the controller in `inspect`, every meshed entity but the street a prefab instance, each lamp's light as its prefab's part at the bulb with only the moon casting shadows, `run`, `test` passing its determinism check, the error envelope, `alley mcp`, and every fetched asset credited in `NOTES.md`) and `tests/walk.rs` (the start; a jog from the start reaches the shut gate; both walls hold the player at three points each; the mouth is closed; the car blocks). No GPU or store needed; CI runs them as is. `tests/play.rs` is the usual ignored windowed smoke test.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- The facade kits' glTFs are catalogues: every module sits at its own spot in a display grid, a metre apart vertically, and the importer bakes those spots into the meshes and drops the node names (P2). The generator relies on the importer's order (the default scene's nodes depth-first, then primitives) and checks the counts match.
- `modular_chainlink_fence` was dropped: its glTF requires `KHR_texture_transform` (P4). The fire escape and gutters are kits too and were left for M2 (P3). `street_rat`'s glTF has no rig (P16).
- With the sky at full intensity the scene read as overcast day at every exposure tried (−1 to +1.5); the lamps only registered with the map at 0.15 and exposure +0.5. That's P1's measure, and why local light probes are in M1.
- Not play-tested in a window here; that's the user's.

## Phase 43 — Alpha modes on import + alpha cutout — **done** (2026-12-03)

**Goal**: the first item in "Unblocks alley M1" (*alley P5*): glass that isn't milky, the aircon grille's holes, and a cutout the chain-link fence can use. Import glTF's alpha, draw `MASK` as a cutout in both passes, and give `BLEND` an honest stand-in until sorted blending exists. See [ADR-0048](decisions/0048-alpha-modes-cutout-and-a-blend-stand-in.md).

- **Checked first: the alley's glTFs carry no alpha at all.** Every glass, grille and wire material is `BLEND`, but its base color is a JPEG. Poly Haven exports the merged diffuse+alpha image under the name `<diffuse>-<alpha>` and points it at the plain diffuse (for the aircon, at the opacity map, so the grille's color was its own opacity map). Measured over each glass's UV footprint, alpha is ~0.62 (apartments), ~0.53 (factory, a third under 0.5), 0.25 (street lamps), 0.84 (floodlight); the grille and the fence's wire are binary. So a cutout at 0.5 would leave one kit milky, speckle the other and delete the lamps' glass, and "opaque with alpha kept" is the M0 look. The stand-in became "blended over black", and the missing maps are restored by the fetch tool. — **done**
- `Material.alpha_mode` (`"opaque"`/`"mask"`/`"blend"`), `alpha`, `alpha_cutoff`: glTF's, in the scene format, `inspect`, scripts (re-read every frame) and import fragments (non-opaque materials only). Bad values are `RENDER_INVALID_MATERIAL` naming the field; an unknown mode is `SCENE_COMPONENT_ERROR`. — **done**
- Renderer: the PBR fragment is `shade()` plus three entry points and one static and skinned pipeline per mode. Mask writes a sample mask from Castaño's sharpened alpha-to-coverage (glTF's `alpha >= cutoff` at one sample); a new `shadow_cutout_shader.wgsl` discards under the cutoff in the shadow pass; `mipmap::preserve_alpha_coverage` rescales a cutout's base-color mips to keep level 0's coverage (the cutoff is in the texture cache key). Blend draws opaque with the whole shaded color times alpha. — **done**
- `tools/asset-fetch/polyhaven.py`'s `restore_alpha`: for each non-opaque material whose base-color image is named `<diffuse>-<alpha|opacity>`, fetch both maps, merge an RGBA PNG, give that material a new texture (opaque materials sharing the atlas keep theirs), and import the repaired `<id>.alpha.gltf`. Needs Pillow, only for assets that need it. — **done**
- The alley: `facades.py` imports the repaired kits, so the 77 facade glass parts are `"blend"`; unlit panes get `color = [0.4, 0.4, 0.4]` (the M1 list's dark glass), lit ones keep `LIT`, now scaled by the glass's alpha. The aircon prefab's grille has its restored texture and `alpha_mode = "mask"`. The lamps' and floodlight's glass stay opaque and emissive, as tuned at M0. — **done**
- Glass that shows what's behind it, two-sided cutouts (`doubleSided`), and translucent shadows — **not done, on purpose** (sorted blending is in the rendering backlog). See the ADR.

**Definition of done**:
- New `render_alpha.toml`/`.golden.png` (256²): a grille cutout (`tools/asset-gen/generate_grille.py`, round holes with a soft alpha edge, tiled 4×3) whose shadow carries the holes, and a blend pane at alpha 0.3 beside the same pane drawn opaque. Reviewed at 512². radv and lavapipe differ by at most 30 on 90 of 65 536 pixels, inside the golden tolerance.
- All 21 existing golden scenes render byte-identically to the previous binary at 64² and 256², and the campsite's `render` is byte-identical (it has no alpha materials).
- New `crates/engine-cli/tests/alpha.rs`, through `engine import`/`render`/`inspect`: a half-transparent card as a cutout changes about half the pixels the same card drawn opaque changes, and none it doesn't, seen directly and, separately, only through its shadow (that test fails with the cutout shadow pipeline turned off); a blend card is black at alpha 0 and between black and opaque at 0.5; a script switching a card to a cutout under its cutoff at tick 10 leaves the frame as if it weren't there; `inspect` round-trips the fields; seven bad inputs fail with the right code, naming the field; glTF alpha lands in the fragment and renders.
- `engine-render` tests: a cutout under its cutoff is byte-identical to no mesh at all, shadow included, and at the cutoff to opaque; blend at alpha 1 is byte-identical to opaque; a reused context follows mode and cutoff changes, each frame byte-identical to a fresh context's; invalid values are structured errors. Unit tests: coverage-preserving mips (thin dots keep coverage where the plain chain erodes them; holes stay open where it fills them; trivial cases untouched), the cache key, the serde forms. `engine-assets`: a `MASK` fixture's mode, cutoff, factor and RGBA texel alphas; `BLEND` and opaque defaults.
- The alley: `tests/cli.rs`'s `window_glass_is_translucent_and_grilles_are_cutouts` (fails on the M0 scene). Before/after renders of the four baseline views and close views of glass and a grille: `games/alley/screenshots/2026-12-03-m1-alpha-{start,gate,lamp,mouth,glass,grille}-{before,after}.jpg` (before: the previous binary and scene). Unlit panes now read as dark glass with the sky's reflection; the grille shows the fan through its mesh (before, the fan was painted from the opacity map).
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- The sharpened coverage first gave half coverage at exactly the cutoff with a constant alpha (`fwidth` 0), which contradicts glTF's `alpha >= cutoff`. A zero rate of change is now a plain step.
- Castaño's closest-coverage scale can be "no coverage at all" when a feature's texels share one alpha, which is exactly the erosion it exists to stop. A level now keeps a partial coverage whenever one is reachable, and of equally close scales the one nearest 1 wins (the first version needlessly halved a fully opaque chain's alpha).
- Through the blend stand-in alone, the apartments' panes were darker but still a grey film: the scan's glass albedo (~0.34 at alpha 0.62) is a dusty film even over a black room. The darker color factor on unlit glass is a game look value for the play-test.
- Not play-tested in a window here; that's the user's.

## Phase 44 — KHR_texture_transform on import, and double-sided materials — **done** (2026-12-03)

**Goal**: the second item in "Unblocks alley M1" (*alley P4*): the chain-link fence imports, and stands at the alley's mouth seen from both sides. Accept `KHR_texture_transform` and map it onto the material's one UV transform ([ADR-0028](decisions/0028-material-uv-transform.md)), and honor glTF's `doubleSided`, which ADR-0048 left for later. See [ADR-0049](decisions/0049-texture-transform-rotation-and-double-sided-materials.md).

- **Checked first: what the fence uses.** Only the wire's material has the extension, on all three of its textures, with one shared transform: scale 4, offset (−4, 1), and a **quarter-turn rotation**, which scale and offset can't express. No `texCoord` overrides. The extension is in `extensionsRequired`. Both materials are `doubleSided`, as is nearly every Poly Haven glTF in both games (Blender's default). — **done**
- `Material.uv_rotation` (radians, KHR_texture_transform's sign as the Khronos reference renderer evaluates it; the extension's README snippet has the opposite sign), applied between scale and offset. It's in the scene format, `inspect`, scripts and import fragments. Non-finite values are `RENDER_INVALID_MATERIAL`. The normal map's tangent frame turns with it (`[T B] · S⁻¹ · Rᵀ` in `shade()`). Unrotated materials take the previous arithmetic exactly. — **done**
- Import: the gltf crate's `KHR_texture_transform` and `extensions` features. A material's textures must share one transform, which lands in the fragment (`uv_scale`, `uv_rotation`, `uv_offset`, each only when it isn't the identity's); otherwise the new `ASSET_GLTF_TEXTURE_TRANSFORM`, with every texture's transform in `context` (`CliError::from_asset_error` now carries an asset error's context). A non-positive scale is the same code, and a texture reading a UV set other than TEXCOORD_0 is `ASSET_GLTF_UNSUPPORTED` (it used to be silently sampled with TEXCOORD_0). — **done**
- `Material.double_sided`: glTF's `doubleSided`, imported faithfully (`double_sided = true` in the fragment). Main-pass pipelines with no culling, per alpha mode and skinning, built on first use. Shadow pipelines indexed `[double_sided][cutout][skinned]`. Back faces lit with the shading normal (normal map included) and the geometric normal reversed, gated on the material's flag. — **done**
- The alley: the fence (`chainlink_fence` in `props.toml`: four posts and three of the kit's 2 m panels squeezed 5% to fit between the walls' dados, the wire a cutout per P22, every part double-sided) replaces the invisible box at the mouth, with a collider part as tall as the box was. Added to the manifest and the credits. `facades.py` drops `double_sided` from the wall kits, which are only seen from the alley, so regenerating `facades.toml` leaves it byte-identical. `check_layout.py` caught the first placement's east post 5.5 cm into the factory's garage dado (10 cm proud), so the fence's east end moved in. — **done**

**Definition of done**:
- New golden `render_two_sided.toml`/`.golden.png` (256²): the uv_tile texture on a panel at scale 2×1, rotation 0.6 and a quarter-tile offset, and two double-sided grille cutouts, one facing the camera and the sun, one turned away, lit alike and both casting holed shadows. Reviewed at 512². radv and lavapipe differ by at most 41 on 144 of 65 536 pixels, inside the golden tolerance.
- All 21 existing golden scenes render byte-identically to the previous binary at 64² and 256², and the campsite's `render` and the alley's start view are byte-identical.
- `crates/engine-cli/tests/uv_transform.rs`: quarter turns, a half turn, scale and offset with rotation, and the fence's own transform, against the reference renderer's formula with a one-quadrant texture. A quarter-turned normal map tilting toward +u lights like an unrotated one tilting toward +v (that test fails with the tangent rotation turned off). `engine import` of a transformed glTF gives a fragment that renders, and a mismatch fails with `ASSET_GLTF_TEXTURE_TRANSFORM` and per-texture `context`. `inspect` round-trips the rotation; `nan` and a string fail at load.
- New `crates/engine-cli/tests/double_sided.rs`: a card turned face-down, single-sided, is byte-identical to no card, both seen directly and through its shadow. Double-sided, plain and as a cutout, it matches the face-up card within 2 levels per channel in both views (fails with the normal flip, or the shadow pass's culling, put back). Its normal map is reversed: turned over, a +u tilt lights like a face-up −u tilt. `inspect` round-trips the flag, and a non-boolean fails at load.
- `engine-assets`: a fixture requiring the extension imports with its transform and `doubleSided`; different transforms (including a texture without one), a mirroring or zero scale, and another UV set are structured errors. `engine-render`: a non-finite rotation is `RENDER_INVALID_MATERIAL`; a reused context follows `double_sided` and `uv_rotation` changes, each frame byte-identical to a fresh context's.
- The alley: `tests/cli.rs`'s `the_mouth_is_fenced_with_a_double_sided_chain_link_cutout`. Before/after renders `games/alley/screenshots/2026-12-03-m1-fence-{start,mouth,inside,outside}-{before,after}.jpg` (before: the previous binary and scene; the start view is unchanged, byte for byte).
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- The barriers and the corner lamp already leave no gap a 0.3 m-radius capsule fits through, so no walk test reaches the fence's collider; the alley test pins it through `inspect` instead.
- From the far end of the alley (~19 m), the wire is a faint haze between the posts and rails: a wire about a texel wide at 4× tiling keeps its coverage through the mips but little contrast. A look call for the play-test (alley P24).
- Not play-tested in a window here; that's the user's.

## Phase 45 — Spot lights — **done** (2026-12-03)

**Goal**: the third item in "Unblocks alley M1" (*alley P6*): a `spot` `Light` kind with a direction and inner and outer cone angles, through the light list ([ADR-0030](decisions/0030-storage-buffer-light-list.md)) and the shaders, so the alley's floodlight throws a cone and its lamps stop lighting the wall above them. See [ADR-0050](decisions/0050-spot-lights.md).

- **Checked first: what lights meshes.** One fragment stage, `pbr_fragment.wgsl`, shared by the static and skinned shaders (each declares `GpuLight`). Particles and the sky are unlit. The point light's falloff is already glTF's, with intensity as candela. — **done**
- `LightKind::Spot { direction, range, inner_cone_degrees, outer_cone_degrees }` (`type = "spot"`, half-angles in degrees, defaults 0 and 45). glTF's cone: `clamp(cos θ · scale + offset, 0, 1)²` times the point falloff, scale and offset precomputed in `f64`; intensity on the axis, unnormalized. — **done**
- A light's `direction` is in its entity's frame: spot and directional directions are turned by `Transform.rotation` (skipped for the identity, so hand-placed lights are untouched), and a prefab's light turns with its instance. — **done**
- `GpuLight` is four `vec4`s (64 bytes; 64 KiB at the cap), with `spot_dir` and two reserved floats for the next item's shadow slot. The spot branch nests inside the point branch, so the other kinds' arithmetic is unchanged. Spots are left out of the ground's direct light. — **done**
- `RENDER_INVALID_LIGHT` (`context.entity`) for every light: non-finite or negative color or intensity, a non-positive range, a zero or non-finite direction, and a spot's `0 < outer ≤ 90`, `0 ≤ inner ≤ outer`. `Light` loads through a flat struct with `deny_unknown_fields`: a misspelled key, another kind's key, a missing one or a `null` (TOML `nan`) is `SCENE_COMPONENT_ERROR`. A spot shadow caster is `RENDER_UNSUPPORTED_SHADOW_CASTER`. — **done**
- `KHR_lights_punctual` import: not done, logged in the assets backlog (no asset has it, and light units aren't physical, *alley P13*). — **logged**
- The alley: the floodlight is a spot aimed 40° below the horizontal out of its wall (60° cone, full out to 30°, intensity 45); the wall and pole lamps are spots straight down with an 85° cone (full out to 55°) under the lanterns' caps, no extra point light. — **done**

**Definition of done**:
- New golden `render_spot_light.toml`/`.golden.png` (256²): a soft warm spot (0°/30°) and a hard-edged cool one (22°/26°), each landing on a floor and climbing the wall behind, the wall above them dark. Reviewed at 512². radv and lavapipe differ by at most 1 level.
- All 21 existing golden scenes render byte-identically to the previous binary at 64² and 256², and so do the campsite's `render` and the alley's start view with its M0 lights.
- New `crates/engine-cli/tests/spot_lights.rs`: seen from above, a spot matches a point light of the same intensity within 1 level inside its inner cone, is byte-identical to the unlit frame past its outer cone, and falls monotonically between; a spot on a wall aimed down and out leaves the wall above it byte-identical to unlit, where a point light lights it (P6); a spot that's a prefab part matches a hand-placed spot with the turned direction within 1 level; `inspect` shows the cone and its defaults; a Lua script widens a cone, and widening it past 90° fails the render with `RENDER_INVALID_LIGHT`; eleven bad tables fail with their codes.
- `engine-render`: spot packing, the cone's ramp (1 at inner, 0 at outer, finite for equal angles), rotated directions, every invalid value, and strict loading (unknown, misplaced, missing and `null` keys).
- The alley: `tests/cli.rs` checks every lamp's light is a spot aimed down and the floodlight's direction is in its prefab's frame. Before/after renders `games/alley/screenshots/2026-12-03-m1-spot-{start,flood,lamp}-{before,after}.jpg` (before: the previous binary and scene).
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- The pools read faintly: the sky's image-based fill still lights the street (P1), so the floodlight's intensity went up from 30 to 45 and the start view is a little darker overall. A look call for the play-test (alley P27).
- The work was paused once mid-way (a usage limit) and resumed from the uncommitted tree.
- Not play-tested in a window here; that's the user's.

## Phase 46 — Shadows from spot and point lights — **done** (2026-12-03)

**Goal**: the fourth item in "Unblocks alley M1" (*alley P7*): the lamps and the floodlight cast shadows, so lamplight no longer passes through the car and the bins. Shadow maps for more than one light, spot lights first, then point lights, within a budget. See [ADR-0051](decisions/0051-shadows-from-spot-and-point-lights.md).

- **Checked first: the directional path and the seam.** One caster, directional only; ADR-0050's two reserved `GpuLight` floats; eight shadow pipelines (sidedness × cutout × skinning) with a pooled per-entity uniform; no culling (the alley draws 479 shadow casters); the lighting group the only place for new bindings. The alley's lights all sit inside their lanterns' glass. — **done**
- One `Depth32Float` 2D array, a 512² layer per view (lighting binding 8), the views' matrices and biases in a storage buffer (binding 9). A spot up to 60° takes one perspective view; a wider spot the cube faces its cone reaches; a point light six, as layers, picked in the shader by the receiver's major axis and a face mask. `GpuLight.range.w` is the slot, `spot_dir.w` the mask. The array grows on demand and rebuilds the lighting bind group. — **done**
- Biases in texels at the receiver's depth: a 2.5-texel normal offset × sin θ and 1.5 texels toward the light along the receiver's ray, chosen by a sweep over floors and walls at grazing angles (1.5/1.5 left 3-level acne). The sun's PCF kernel, each view 5 texels wider than it's used for the seams. — **done**
- Budget: 32 local views (`RENDER_SHADOW_BUDGET_EXCEEDED`, `context.views`/`budget`/`casters[{entity, type, views}]`); still one directional caster (`RENDER_MULTIPLE_SHADOW_CASTERS`, now with `context.casters`/`max`). `RENDER_UNSUPPORTED_SHADOW_CASTER` is gone. — **done**
- Culling in every shadow view, the sun's included: bounding spheres from each mesh's AABB against the view's frustum and a spot's cone. The alley: 12 474 → 1 340 shadow draws, 78 → 17.0 ms a frame (11.6 ms before shadows). — **done**
- `MeshRef.casts_shadow` (default true; the backlog's per-object opt-out), in every shadow view; `MeshRef` rejects unknown keys. — **done**
- The alley: every lamp and the floodlight cast shadows (26 of 32 views); the lanterns' frames, glass and bulbs and the floodlight's glass and bulb opt out. — **done**

**Definition of done**:
- New goldens (256²), each reviewed at 512²: `render_spot_shadow` (a narrow spot's one view, a wide spot's five faces), `render_point_shadow` (a point light in a closed room, a cube along each axis, four shadows in view), `render_cutout_local_shadow` (grille holes as pools of light from a spot and, through a double-sided grille from behind, a point light). radv and lavapipe agree within 6, 6 and 10 levels.
- All 23 existing golden scenes render byte-identically to the previous binary at 64² and 256², and so do the campsite's `render` and the alley's start view with its M0 scene.
- New `crates/engine-cli/tests/local_shadows.rs`: a point light's shadow lands in each of six directions (each from its own face); a shadow across a cube-face seam has no gap at five points across it; a shadow-casting point light, grazing spot or wide wall spot with nothing in the way changes no pixel on a floor or a wall (fails at the old bias); an opted-out mesh casts nothing from a spot or the sun; a cutout under its cutoff casts no local shadow; a Lua script switching `casts_shadow` renders as the authored scene; `inspect` shows both flags, and a misspelled or mistyped opt-out fails to load; 33 views fail with the budget's context, 32 render. `render.rs`: the budget fixture's error, the three goldens.
- `engine-render`: views, slots and masks in light order; each view holds its cone or face inside the guard band; the budget's boundary; frustum, cone and bounding-sphere culling; `MeshRef`'s default and strict keys; a reused context going from no local shadows to a spot's, a spot's and a point's, and back, byte-identical to a fresh context each frame.
- The alley: `tests/cli.rs`'s `every_lamp_has_its_light_and_every_light_casts_shadows` and `the_lamps_shadows_fit_the_budget_and_their_lanterns_cast_none`. Before/after renders `games/alley/screenshots/2026-12-03-m1-localshadow-{start,flood,lamp,car,bins}-{before,after}.jpg` (before: the previous binary and scene).
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- The first version left `shadow_caster_index` set for any caster, so a scene's last local caster was shaded through the sun's (identity) matrix and showed no shadow; with a second local caster after it the first worked, which made it look like a texture-layer bug for a while. Only a directional caster sets it now, and the unit test checks it stays −1 for local casters.
- With the lanterns' frames casting, each lamp threw hard, metre-long wedges across the street: a point light a few centimetres from a bar. The frames opt out until a source can have a size (*alley P28*).
- Under the lamps the shadows read faintly in the full views: the sky's image-based fill still lights the street (P1, P27).
- The cutout golden first framed the grille cards too; their own hole edges under MSAA differed between radv and lavapipe by up to 150, so the camera now looks only at the shadows.
- Not play-tested in a window here; that's the user's.

## Phase 47 — Cascaded shadow maps — **done** (2026-12-03)

**Goal**: the fifth item in "Unblocks alley M1" (*alley P18*, *campsite P17*): replace the sun's one fixed 26 m-radius volume with cascades, each texel-snapped. See [ADR-0052](decisions/0052-cascaded-shadow-maps.md).

- **Checked first: the old volume and its bias.** A ±26 m box (±30 m deep) around the camera's look-at target, centre snapped to texels (campsite P29); a fixed NDC depth bias (9 cm) plus a 1.5-texel normal offset. In the alley the moon's high south-west angle stretched the box along the street, so it already reached the gate from the start; P18's far end was mostly shadowed. — **done**
- Four 2048² cascades in one depth array (lighting binding 1), split at λ = 0.75 to `Camera.shadow_distance` (new, 100 m by default, `RENDER_INVALID_SHADOW_DISTANCE`), each sphere-fitted and texel-snapped (depth too), 5 guard texels, 200 m of caster reach. Selected by view depth, blended over the last 10% of each slice, the last fading out. — **done**
- Biases in each cascade's texels: 2.0 × sin θ along the normal, 2.0 toward the light, from a sweep at 2°–80° (1.5/2.0 left 2–3 levels of acne). — **done**
- Every shadow draw's uniforms in one dynamic-offset buffer a frame: the alley's start view 17.1 ms before, 22.5 ms with cascades and a buffer per draw, 14.9 ms with one buffer (2 493 shadow draws, from 1 340). Lavapipe 2.17 → 2.33 s. — **done**

**Definition of done**:
- New `crates/engine-cli/tests/cascaded_shadows.rs`: a pillar 60 m out shadows the ground (not with `shadow_distance = 40`); a one-pixel camera step over shadowed ground in each cascade moves the image by exactly a pixel (19 levels off with snapping removed); a shadow strip crosses every split with no jump and no darkening beside it (fails with spheres fitted too small); no acne at 2°–20° from eye height and from 30 m; `inspect` shows the setting, bad values fail with context, a mistyped one fails to load; a script changing it renders as authored.
- `soft_shadows.rs`'s penumbra test renders at 720² (at 128² a cascade texel is under a pixel). `engine-render`: splits, guard band, constant texel size, a world-fixed grid, bit-identical matrices for a sub-texel move, and a reused context byte-identical to fresh ones as the camera moves, the distance changes and the sun stops and starts casting.
- Twelve goldens moved, only at sun-shadow edges (sharper), each reviewed by eye and listed in the ADR; the rest are byte-identical. radv and lavapipe both pass.
- Before/after renders: `games/alley/screenshots/2026-12-03-m1-cascades-{start,gate,long}-{before,after}.jpg` and `…-start-moon20x.jpg`; `games/campsite/screenshots/2026-12-03-cascades-{standard,distant}-{before,after}.jpg`.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- The cascades first made the alley a third slower: one pooled `write_buffer` per shadow draw. Batching every draw's uniforms behind a dynamic offset made it faster than before the cascades.
- In the alley the moon still lights the street: the facades are one-sided shells and single-sided casters cull back faces in the shadow pass (ADR-0049), so the moon, seeing their backs, shines through the west wall. Logged as *alley P31*; with culling off the wall shadows the whole street.
- Not play-tested in a window here; that's the user's.

## Phase 48 — Two-sided shadows from one-sided meshes — **done** (2026-12-03)

**Goal**: pulled into "Unblocks alley M1" ahead of local light probes (*alley P31*), so the probes are judged with the west wall's shadow in place. The alley's facades are one-sided shells, and single-sided meshes cull back faces in the shadow pass (ADR-0049), so the moon, behind the west wall, shone through it onto the street in window-shaped patches. The fix is a per-mesh option to cast from both sides, as Unity's "Two Sided" and Unreal's "Shadow Two Sided" do. See [ADR-0053](decisions/0053-two-sided-shadows-from-one-sided-meshes.md).

- **Checked first: what culls.** The shadow pass's eight pipelines, `[sidedness][cutout][skinned]`, already had no-culling variants for double-sided materials, used by every view (cascades and local views alike). P31's scratch build with culling off shadowed the whole street. — **done**
- `MeshRef.two_sided_shadow` (default `false`) beside `casts_shadow`: a shadow draw is two-sided if its material is double-sided or its mesh sets the flag. Main pass unchanged. No extra bias (a lit surface's back faces are never nearer the light than its front faces). — **done**
- The alley: `facades.py` emits `two_sided_shadow = true` on all 418 parts of the three wall prefabs; `facades.toml` regenerated. No prop needs it. — **done**

**Definition of done**:
- New golden (256², reviewed at 512² and 1024²): `render_one_sided_shadow`. It shows two one-sided walls lit from behind by a low sun and a spot: the flagged wall shadows the ground beyond it, the other lets both lights through. radv and lavapipe agree within 2 levels.
- All 25 existing golden scenes render byte-identically to the previous binary at 64² and 256², and so do the campsite's `render` and the alley's start view with its previous `facades.toml`.
- New `crates/engine-cli/tests/two_sided_shadows.rs`:
  - A one-sided wall with its back to the light shadows the ground beyond it from the sun near the camera, from the sun 40 m out (a far cascade), from a spot and from a point light, as dark as the same wall turned to face the light. Without the flag the light shines through.
  - Lit from the front, a wall and a closed cube render byte-identically with and without the flag: the sun at 5°, 30° and 70°, and a spot (no acne).
  - A double-sided material is unchanged by the flag. A cutout under its cutoff casts nothing through the two-sided pipeline, and an opaque one casts.
  - A script switching the flag renders as the authored scene.
  - `inspect` shows it, and a typo or a non-boolean fails to load.
  - With the flag ignored in the renderer, three of the five tests fail.
- `engine-render`: `MeshRef`'s default, round trip and bad value. The alley: `tests/cli.rs`'s `the_walls_cast_shadows_from_both_sides`.
- Before/after renders: `games/alley/screenshots/2026-12-03-m1-twosided-shadow-{start,gate,long}-{before,after}.jpg`, and the same at 20× moon, `…-{start,gate,long}-moon20x-{before,after}.jpg`.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- Frame time is unchanged within noise. On radv, the alley's start view went from 14.08 to 14.14 ms, the gate view from 13.85 to 13.87 ms, and the long view from 13.73 to 13.78 ms. On lavapipe it went from 2.26 to 2.29 s.
- Besides the street and the car, the west facade's own south-facing reveals and its plaster's normal-mapped glints went dark too. The moon had reached them only through the wall.
- A zero-thickness caster leaks a one-texel line of light at its base, through the receiver's depth bias. The same plane facing the light shows the identical line, so the flag doesn't add it. It isn't visible in the alley.
- Not play-tested in a window here; that's the user's.

## Phase 49 — Local light probes — **done** (2026-12-03)

**Goal**: the last engine item blocking alley M1 (*alley P1*). Image-based lighting saw the whole sky from the bottom of the alley's 6 m street, so the alley was lit like an open square and its sky had to be dimmed to 0.15. Light probes captured inside the scene, placed as boxes and blended by position, light the street and walls from what they see. See [ADR-0054](decisions/0054-local-light-probes.md).

- `LightProbe { size, blend_distance, box_projection }`: an axis-aligned box centred on its entity's position, a blend distance per axis (default none), box projection on by default; at most 16 (`RENDER_TOO_MANY_LIGHT_PROBES`), bad values `RENDER_INVALID_LIGHT_PROBE` (size, blend, rotation, scale, position), unknown keys `SCENE_COMPONENT_ERROR`. Registered in `engine_cli::registry`, so `inspect` shows it and scripts can change it. — **done**
- Capture on the GPU (six 128² faces a probe, both layers at once through the mesh shaders' new `fs_capture*` entry points, the sun's shadow refitted to the probes), two passes, read back, prefiltered and SH-projected on the CPU by ADR-0031's code, now generic over the channel count (`CubeLevel<N>`), one thread per probe. — **done**
- Each probe: a local layer (lights, shadows, emission), its sky visibility (alpha) and a bounce layer (lit by a unit sky); two 64² cubes in a cube array (binding 11), SH in a storage buffer (binding 10). Per frame the environment, crossfade and ground included, comes in through the visibility, and the sky's brightness scales the bounce: no capture reads the environment. — **done**
- The capture cache key (`probe_capture_key`): every input of a capture, compared whole, not the camera or the environment. `MeshRef.in_light_probes` (default `true`) keeps a mesh out of captures. — **done**
- Shader: `image_based_lighting` split into the environment's inputs, probe gathering (box weights, box projection onto the inner box) behind a uniform `probe_count > 0` branch, and `ibl_apply`; `shade` into `surface_at` and `direct_light`, shared with `shade_capture`. — **done**
- The alley: eight probes (four along it, low and high), the sky at `map_intensity = 1`, the moon 0.15 → 1.0, exposure +0.5 → −1.75 (the sky 1.4× as bright on screen), the lamps 25 → 150 and the floodlight 45 → 260, their glass and bulbs and the lit windows (`facades.py`'s `LIT`) raised ~4.8× to look as they did. — **done**

**Definition of done**:
- New goldens (256², reviewed at 512²): `render_light_probes` (a room with a window, seen through its one-sided front wall, lit by its probe; the ground outside by the sky), `render_light_probe_blend` (two probes crossfading), `render_light_probe_parallax` (a polished floor reflecting a glowing panel straight below it). radv and lavapipe agree within budget (at most 10 pixels over 2 levels, one MSAA corner pixel at 43).
- All 27 existing golden scenes render byte-identically to the previous binary at 64² and 256², on radv and on lavapipe; so do the campsite's `render` and the alley with its previous scene files.
- New `crates/engine-cli/tests/light_probes.rs`: the room is far darker inside with its probe (back wall, floor, ceiling under 60%), and the ground outside the box is byte-identical to no probe; two probes crossfade (steps under 6 levels across a 30+ level change, where hard-edged boxes step by 30+); the box-projected reflection lands under the panel (within 6 columns), the unprojected one doesn't; two renders are byte-identical; a script growing a probe renders as the authored one; `inspect` shows the defaults; typos, a scalar blend, a missing size, a flat box, a too-wide blend, a rotation and a 17th probe all fail with their codes.
- New `crates/engine-render/tests/light_probes.rs`: through one reused `RenderContext`, a brighter sky, a dimmer sun, a moved unseen mesh, a smaller probe, no probe and the base again each render byte-identically to a fresh context (dropping the lights from the key makes it fail); the sky's intensity relights a probe with no recapture.
- Unit tests: cube texels' solid angles sum to 4π; a probe in the open sees visibility 1 and nothing else; a closed one sees its surfaces; sky above and ground below give visibility 1, 0 and ½; clamping; deterministic prefiltering; capture faces line up with the cube once mirrored; the readback mirrors rows; probe volumes, validation, the budget; the capture key holds the probes, seen meshes and lights and not the camera, the environment or unseen meshes.
- Before/after renders: `games/alley/screenshots/2026-12-03-m1-probes-{start,gate,lamp,flood,long}-{before,after}.jpg`.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- The alley's capture takes ≈ 0.19 s on radv (eight probes, two passes; the CPU prefilter ~45 ms a pass), 2.7 s on lavapipe. A frame goes from 14.57 to 14.73 ms on radv (medians of 30 frames, three runs), 2.28 to 2.37 s on lavapipe.
- In the alley a low probe sees the sky with visibility ~0.3 straight up and ~0.05 facing a wall.
- A single blend distance was tried first: a room split into two probes went bright at its side walls, where the weight fell off toward the box's faces. Hence one per axis, and box projection onto the inner box.
- With the sky at full brightness the alley at dusk still reads as dusk: the probes halve the street's sky fill and the lamps carry the lower street, but the step to night is the fade (game-side).
- Not play-tested in a window here; that's the user's.

## Phase 50 — Alley night sky and the dusk-to-night fade — **done** (2026-12-03)

**Goal**: the last game-side piece of alley M1. A night HDRI, and a fade from dusk to night over a few minutes from the start that the light probes (ADR-0054) can follow without recapturing every frame (*alley P32*).

- Night sky: `qwantani_moon_noon_puresky` (2K, CC0), the same plateau as the dusk map, a clear night with stars and the full moon; `[environment] map_b`, `map_b_intensity = 0.08`, `map_b_rotation = -89.5` (its moon at the moon `Light`'s azimuth, 126°). Fetched by `assets-src/polyhaven.toml`, credited in the alley's `NOTES.md`. — **done**
- `Nightfall` (alley, `src/nightfall.rs`, on the moon; system `nightfall`): `duration` 180 s, `start`, `exposure` −1.75 → −1.5 (linear), `moon_color`/`moon_intensity` 1.0 → 0.4 in `moon_steps` (3) discrete steps, evenly in stops; `map_blend` so the sky's brightness falls evenly in stops from `map_intensity` to `map_b_intensity` (`(1 − r^p)/(1 − r)`); `elapsed`/`progress` dumped. A pure function of the tick, like the campsite's `DayCycle`. — **done**
- `LightsOn { at }` (alley): an entity's `Light` and glow are off until `at` seconds into the fade, then as authored (kept the first tick). On every part of the lamp prefabs: the pole lamp at 6 s, the wall lamps at 10 s. — **done**

**Decision — not an engine built-in.** The brief allowed moving the campsite's `DayCycle` into the engine, as the first-person controller was (ADR-0046). It isn't, so no ADR: the two share progress from the tick, a crossfade and an exposure ramp, a few lines; the campsite moves its sun every tick and drives its fire's glow, while the alley must hold its light still for the probes, steps it, and switches lamps. A built-in now would be a keyframe format generalized from two unlike cases. Logged as *alley P34* (accepted), to revisit when a third game wants one.

**Definition of done**:
- `games/alley/tests/nightfall.rs`: night at exactly 10 800 ticks and held, progress, exposure and `map_blend` monotonic; every `Light` and glow (the capture key's inputs the fade touches) changes only at ticks 360, 600, 3600, 7200 and 10 800; lamps off before their time and on at their authored values after; the middle (sky halfway in stops, the moon one step down); two runs identical; bad `Nightfall` values fail with `SCENE_COMPONENT_ERROR`. `tests/cli.rs`: `inspect --ticks 5400` shows `progress` 0.5 and the expected `map_blend`.
- Renders of the start, gate and lamp views at 1, 12, 90 and 180 s: `games/alley/screenshots/2026-12-03-m1-night-{start,gate,lamp}-{dusk,lampson,middle,night}.jpg`.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- Probe recaptures (ADR-0054's key holds the lights and every seen mesh's emissive, not the environment or the camera): the first frame, then five in the whole fade, each ~0.2 s on radv. `map_blend` and the exposure move every tick and cost nothing.
- The night map's moon is 61° up, the scene's moon `Light` 40°; the map's moon and its aureole are taken out of the sky (ADR-0042) and the disc drawn at the light, so only azimuth needed matching. Moving the light up to 61° would have moonlit half the street.
- Measured on the 2K maps (irradiance on an upward plane over π): dusk ≈ 1.1, night ≈ 1.6 (a long exposure), so the night's darkness is `map_b_intensity`.
- Tuned by eye: an end exposure of −1.0 lit the walls brighter than dusk; −1.75 left the sky black. −1.5 with the night sky at 0.08 keeps a deep blue strip with stars.
- The default `alley render` (tick 60) is now dusk with the lamps not yet on.
- Not play-tested in a window here; that's the user's.


## Phase 51 — Frustum culling + instanced drawing — **done** (2026-12-04)

**Goal**: the first engine item blocking alley M2 (*alley P12*). Every drawable was a draw call of its own in the main pass, with no culling, and each shadow view and capture face drew its casters one by one. The alley's 479 drawables, mostly repeated facade-kit modules, made 479 main draws and 2,395 shadow draws over 34 views a frame, and M2 adds hundreds more modules. See [ADR-0055](decisions/0055-frustum-culling-and-instanced-batches.md).

- One group 0 for every mesh pipeline (`draw_bindings.wgsl`): the view and the material as uniforms at dynamic offsets, the frame's model matrices and each view's visible list as storage buffers, `models[visible[instance_index]]` in the vertex stage. It replaces the per-entity uniform pool and the shadow uniform buffer. — **done**
- Material factors stay uniform, so the fragment stage's branches and derivatives keep their uniformity. Drawables batch when pipeline, mesh, textures, joints and the factors' bits all match. A depth-only shadow ignores the material, so every caster of a mesh is one batch. — **done**
- Batches in first-use order, instances in drawable order, numbered per frame (`batch.rs`); hash maps only look classes up. — **done**
- Culling per view, against the view's own frustum: the camera (new), each shadow view and a spot's cone, each capture face. Mesh bounds are now an axis-aligned box from upload; in the world, both its sphere and its world-axis box, culled only when one is wholly outside a plane. Skinned meshes are never culled. — **done**
- The light probes' capture uses the same path, with its own draw buffers. — **done**
- `RenderStats` (`drawables`, and `views`/`draws`/`instances`/`culled` for `main`, `shadow` and `probes`): `stats` in `engine render --format json` and `weft_render`, a summary in the human output, `RenderContext::last_stats()`. — **done**

**Definition of done**:
- All 30 goldens pass. A stricter check against the previous binary: all 32 renderable fixture scenes (128×96), the campsite and the alley's side and downward views at dusk and night are byte-identical on radv. The 32 fixtures are byte-identical on lavapipe too. Two runs of everything are byte-identical.
- The alley's start, back and upward views (dusk and night) differ in 13–138 pixels of 921,600, by at most 23 levels: the draw order across batches now decides exact depth ties between overlapping kit pieces. With one batch per drawable (and everything else new) the start and back views are byte-identical, so order is the only cause. Not committed as screenshots: nothing visible changed.
- New `crates/engine-cli/tests/culling_and_instancing.rs`:
  - Four grey cubes, a red one, a sphere and a ground, plus two cubes behind the camera: 9 drawables, 4 main draws of 7 instances, 2 culled; at most 3 draws per cascade; the same counts and pixels on every run.
  - A cube out of the camera's view, 6 m to the side, still shadows the ground under the camera (more than 25% darker than without it), and the main pass culls it.
- `batch.rs` unit tests: batch order and instance ranges, the material table's deduplication, world bounds of a rotated and scaled box, box-versus-frustum culling (a thin wall whose sphere reaches the frustum and whose box doesn't). `engine-mcp`'s tool test reads `stats` from `weft_render`.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- Measured on the alley at 1280×720, medians of 30 frames on a reused `RenderContext` (15 on lavapipe), offscreen with readback, with a temporary bench example since deleted:

  | | before | after |
  |---|---|---|
  | main draws | 479 | 89 (360 instances, 119 culled) |
  | shadow draws, 34 views | 2,395 | 859 |
  | capture face draws per pass, 48 faces | 4,479 | 1,451 |
  | radv, 1280×720 | 15.3 ms | 10.4 ms |
  | radv, 64×64 (the cost that doesn't scale with pixels) | 8.8 ms | 3.7 ms |
  | lavapipe, 1280×720 | 2.43 s | 2.26 s |

- Lavapipe barely moves: it's bound by fill, not draws.
- Material factors are uniform because of WGSL uniformity, not for speed: read per instance, they would make the `textureSample`s and `fwidth` under branches on them non-uniform, which naga rejects. Decided up front; not tried.
- Not play-tested in a window here; that's the user's (P12's "is the frame rate smooth").

## Phase 52 — Nested prefabs (kits) and library includes — **done** (2026-12-04)

**Goal**: the second engine item blocking alley M2 (*alley P3*). Prefabs were flat ([ADR-0035](decisions/0035-load-time-prefabs.md)): a part couldn't place another prefab, and a library couldn't include another. So the alley's walls are single prefabs with one part per module piece, each part repeating its piece's mesh and material hashes: 422 parts holding 58 distinct pieces, in a 2,578-line generated `facades.toml`. A kit should be a prefab library, one prefab per module, and a wall a prefab placing modules. See [ADR-0056](decisions/0056-nested-prefabs-and-library-includes.md).

- A part with `prefab = "<name>"` places that prefab. Its `components` and `parts` are overrides on it, under the same rules as an `[[entity]]` instance, to any depth. There's no prefab-level `prefab` (no variants). — **done**
- Entities are named by path (`<instance>/<part>/<subpart>`), depth first in part order. A nested prefab without parts is one entity named after the part. Overrides address any leaf with `[entity.parts."<path>".components.<C>]`, which also works in a part's `parts` inside a definition. A path must name a spawned entity, and the error lists every valid one. — **done**
- Precedence at every level: the instance, its per-path override, the nested part's overrides, the placed prefab's layers, and the outer prefab's shared components last. `Transform` composes through every level, outermost first. A shear names the leaf and the prefab chain. — **done**
- `ScenePrefab` is the innermost prefab (where the mesh and material are defined). — **done**
- A library's own `prefab_files` resolve against that library's directory, normalized lexically. Each file is read once per scene, so diamonds work and a file listed twice is no longer a duplicate. `load_with_files` returns every file read, once each. — **done**
- New `SCENE_PREFAB_CYCLE` and `SCENE_PREFAB_INCLUDE_CYCLE` (`context.chain`). `SCENE_UNKNOWN_PREFAB` from a nested part carries `in_prefab`/`part`, `SCENE_PREFAB_ERROR` carries `part` (a path), and the read/parse errors for an included library carry `included_from`. Every prefab is checked at load, used or not: nested references, cycles, nested overrides. — **done**
- `run --watch` watches every included library. `package` copies them, with the scene's directory compared in the same normalized form, so a library's `../` that stays inside the scene's directory packages and one that escapes is `PACKAGE_UNPORTABLE_PATH`. — **done**

**Definition of done**:
- Every existing scene dumps byte-identically before and after (`inspect --format json`): all 51 fixture scenes (error outputs included), the sandbox, the campsite at 1 and 30 ticks, and the alley.
- New fixture `crates/engine-cli/tests/fixtures/scenes/kit_alley.toml`, modelled on the alley's facades. `kit/modules.toml` has three modules whose shared `Transform` cancels a catalogue position. `kit/facades.toml` includes it and defines a wall placing a module per storey and column, plus a collider part, with one window lit by an override in the definition. The scene places the wall twice, turned to face each other, and lights another window from the scene. That's 23 entities, and the headless render shows both walls, their doors, three lit windows and one unlit one, in 6 instanced draws.
- `crates/engine-scene/tests/prefabs.rs`, 12 new tests:
  - path naming and `ScenePrefab`;
  - `Transform` through three levels with a rotation and scale;
  - a nested kit dumping identically to the same entities written flat;
  - overrides at depth and their precedence;
  - override paths that aren't leaves;
  - nested-part checks on unused prefabs;
  - prefab cycles (three-long and self);
  - a shear deep in a kit;
  - includes relative to the including file, with a `../` and a diamond;
  - include errors with their chain, and duplicates across includes;
  - include cycles (two files, self, the scene);
  - determinism.

  Three older tests changed with the rules: a file listed twice now loads, a library's `prefab_files` is no longer a parse error, and a part's `prefab` is no longer a parse error (an unknown one is `SCENE_UNKNOWN_PREFAB`).
- `crates/engine-cli/tests/prefabs.rs`: the kit fixture through `inspect` and `test`, and the new error envelopes (`chain`, `in_prefab`/`part`, `included_from`, a nested part's path). `watch.rs`: editing a library two includes deep reruns the scene, and an edit that makes an include cycle is reported while watching continues. `package.rs`: transitively included libraries are carried (one reached by `../` inside the scene's directory), and the packaged binary expands the nesting. A library escaping the scene's directory is `PACKAGE_UNPORTABLE_PATH`.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- Expansion collects layer references per leaf (`Leaf { path, prefab, chain, layers, frames }`) and flattens once at the end with the unchanged `layer`/`compose`. A flat instance builds exactly the layer and frame lists it did before, which is why the dumps are identical by construction, not just by test.
- Every prefab's leaf paths are computed once at load, after the cycle check. They drive both override validation and the error's list of valid paths.
- Converting the alley's facades (and `facades.py`) to a kit is game-side M2 work, after the import names parts after their glTF nodes (*alley P2*).

## Phase 53 — Import names parts after their glTF nodes (kits as prefab libraries) — **done** (2026-12-04)

**Goal**: the third engine item blocking alley M2 (*alley P2*). `engine import` named a multi-part glTF's entities `imported_0`, `imported_1`, ... and baked every node's catalogue position into its mesh, so `games/alley/assets-src/facades.py` walked the glTF in the importer's order to learn which part was which module, then cancelled each position with a `Transform`. With nested prefabs (phase 52), a kit should import as a prefab library with little or no generator code. Three nearby backlog items were folded in, since they serve the same conversion: one prefab from a multi-part file (*campsite P21*), the CLI's JSON matching `weft_import`'s (*campsite P9*), and mesh bounds (*campsite P19, alley P8*). See [ADR-0057](decisions/0057-import-names-parts-after-gltf-nodes.md).

- Every glTF part is named after its node. The fallbacks are the node's mesh's name, then `node_<index>`. Names are sanitized to `[A-Za-z0-9_-]`, and `_<material>` is appended when a mesh has several primitives, after stripping the prefix all the file's material names share. Duplicates get `_2`, `_3`, ... in walk order. The result is deterministic, and `ImportedPart` carries the names, the raw glTF names, the node's world transform and the stored mesh's bounds. — **done**
- `--prefab <name>` (MCP `prefab`): one `[prefab.<name>]` with a part per glTF part, or with the components directly for a one-part file. The meshes are the default import's. — **done**
- `--kit` (MCP `kit`): one `[prefab.<node>]` per mesh node, each mesh in its node's own space (`engine_assets::MeshSpace::Node`, via `import_gltf_with`), with its primitives as parts named after their materials and a comment giving its bounds and its position in the file. A module sits at its own origin, and copies differing only in placement store once. — **done**
- `--prefab` and `--kit` together, either one on a file that isn't glTF, or a bad prefab name is `IMPORT_INVALID_OPTIONS` (`context.options`), checked before anything is stored. — **done**
- `ImportResult::to_json` is the one JSON shape: `weft_import` returns it, and `engine import --format json` returns it plus `out`. The CLI's JSON gains every hash, and both gain `parts[]` (`name`, `node`, `primitive`, `prefab`, the raw names, `mesh_hash`, `bounds`, `node_transform`). — **done**

**Definition of done**:
- Default imports store exactly what they did. Every glTF in the repo was imported with the previous and the new binary into fresh stores: the two games' 29 fetched Poly Haven files (both kits and their alpha-restored copies among them) and 17 fixtures, 43 imports and 3 deliberate errors. Every referenced hash is identical. `default_imports_keep_their_mesh_hashes` pins fixture hashes from the old importer.
- The real consumer: `engine import modular_factory_facade.alpha.gltf --kit` gives 192 prefabs (263 parts, 247 distinct meshes). `wall_window_centered_small_01` is a one-part prefab with bounds [-3, 0, -0.2] to [0, 3, 0], the bottom-right-corner origin `facades.py` assumes. `door_garage_door_01` has the parts `windows`, `garage` and `brick_doors`, and every window's parts are `windows` and `windows_glass`. The apartments kit's multi-material modules strip the same way (`objects`, `glass`, `trim_01`). The props' parts read as what they are (`large_iron_gate_left_door`, `metal_trash_can_lid`, `security_light_light_bulb`).
- New fixture `crates/engine-assets/tests/fixtures/kit.gltf`: six translated (one also rotated) nodes, two-material meshes with a shared `kit_` prefix, a dotted name that collides after sanitizing, and mesh-name and index fallbacks.
- `crates/engine-assets/tests/import.rs`: naming with each fallback, sanitizing and dedup; a one-material file keeping its names whole; pinned default hashes; node space (every copy one hash, equal to the identity node's model-space hash, unit bounds, names independent of the space, rotation reported); model-space bounds agreeing with the stored mesh. Unit tests for `sanitize` and `dedupe`.
- `crates/engine-cli/tests/import.rs`: the JSON's hashes and `parts`; a `--kit` fragment saved as a library and placed by a scene (`inspect` shows `w/frame`, `w/glass`, `t`); a `--prefab` fragment with the default's hashes, placed the same way, and a one-part prefab without parts; four `IMPORT_INVALID_OPTIONS` cases storing nothing. The multi-mesh test now expects `MeshA`/`MeshB`. `crates/engine-mcp/tests/tools.rs`: `weft_import` with `kit`, `parts[].bounds`, and the conflict error.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- Naming is one pass after the import (`engine_assets::naming`), over parts grouped by node, so the import loop only records raw names and primitive counts.
- The default entity fragment is the old emitter with `component_tables` factored out for the three layouts. Apart from the names it's byte-identical, except that the multi-part header comment now points at `--prefab`.
- Converting the alley's facades to a module library (and retiring `facades.py`'s node walk) is game-side M2 work, now unblocked.

## Phase 54 — Alley walls as a kit: module libraries, hand-written walls, gate piers and end caps — **done** (2026-12-04)

**Goal**: game-side alley M2 work, now that nested prefabs (phase 52) and kit imports (phase 53) exist. The walls were a 2,544-line generated `facades.toml` of flat parts from `assets-src/facades.py`, which walked the kits' glTF nodes and cancelled their catalogue positions (*alley P2, P3*). A kit should be a prefab library and a wall a prefab placing modules. Then *alley P20*: piers at the end wall's gate opening, and end caps on the trims.

- **The fetch writes kit libraries.** `tools/asset-fetch/polyhaven.py` imports a model a second time with `engine import --kit` when its manifest entry has an `[asset.kit]` table: `out` (the library, relative to the manifest), `prefix` (prepended to every prefab name), `arm_occlusion` (the ARM map named as the occlusion map too, ADR-0043), and `components` / `parts.<name>.components` (component fields merged into every part, or into parts of that name). It re-emits the import's fragment with the settings applied and the import's bounds comments kept, and fails if a `parts` entry names no part. The alley's two facade kits write `scenes/kit/apartments.toml` (147 modules) and `scenes/kit/factory.toml` (192), 2,268 generated lines, committed because tests load the scene without the store. — **done**
- **The walls are hand-written.** `scenes/walls.toml` (425 lines, 72 of them comments): 26 bay prefabs (a wall module, its window or door, its dado or sill band; `_lit` variants override the glass), two roofline prefabs, the three walls at one line per bay (134 placements), and the colliders. `facades.py` and `facades.toml` are deleted. No generator is kept: the bays make each wall a short table, and a repeat construct isn't needed yet (ADR-0056's revisit). — **done**
- **`check_layout.py`** reads meshes through `engine import --format json`'s `parts` (bounds, node, material) instead of glTF transforms, and checks each wall at the origin in a scratch scene, the end wall included. — **done**
- **P20.** The end wall's sides are full-width plain modules ending 5 cm short of the opening, their outer halves behind the side walls, with the kit's pier, pedestal and cap at each side of the opening; every dado, cornice and crown ends in the kit's mirrored end cap (`_01` past a run's start, `_02` past its end). — **done**

**Definition of done**:
- Equivalence before P20, against the previous scene: the same 510 entities; every wall piece's world box (its mesh's import bounds through its composed `Transform`) within 1 mm of the old one, 416 of 418 within 0.1 mm (the generator rounded positions to 4 decimals); identical materials, shadow flags and colliders; every other entity identical. Renders of the start, gate, lamp, flood and long views at 720 and 10 800 ticks have the same draw, instance and cull counts. 5–24k of 921,600 pixels differ, nearly all by 1 level, and 8–41 per view by more than 8, as single specks. That's sub-millimetre vertex shifts from node-space meshes plus coplanar depth ties (ADR-0055). The same render twice is byte-identical.
- P20 before/after screenshots: `games/alley/screenshots/2026-12-04-m2-kit-{gate,gate-side,crown-mouth,crown-mouth-east,crown-gate,mouth-outside}-{before,after}.jpg`. In the standard views only the end wall changes, plus the roller shutter, whose metal reflects the light probes' captures of the end wall.
- `check_layout.py` finds no z-fighting pairs in any wall (124, 187 and 13 placed modules) and no new prop hits; the piers clear the gate's leaves by 6.6 cm.
- `games/alley/tests/cli.rs`: `the_walls_are_built_from_the_kits_modules`, `the_kit_libraries_are_the_manifests`, `the_gate_opening_is_framed_by_piers` and `the_trims_end_in_end_caps` (the last two fail on the walls before P20); the dado and wall-fixture tests use the new paths (`west_wall/f0c00/window/objects`); 434 wall pieces.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- The kits' material settings go in the manifest, not the wall, because nested prefabs put a module's own content above the outer prefab's shared components (ADR-0056). The module sets `double_sided` and `color`, so a wall can only override them per leaf at every placement (*alley P37*, accepted).
- Prefab names are one namespace and the two kits share module names, so the fetch prefixes them (*alley P36*, scene format backlog).
- Node-space dedup shows: `window_tall_large_01`'s trim primitive is the same stored mesh as the `window_tall_large_06` node, so a hash-to-node lookup should key by the placed prefab, not the hash.
- An entity with no `Transform` in any layer has none in the dump (it renders at the origin). The check script defaults it, and walls.toml writes every placement's `Transform`.
- The factory's sill band has no end piece in the kit and stays cut at the mouth (*alley P38*, accepted).
- Not play-tested in a window here; that's the user's.

## Phase 55 — Alley colliders that fit: per-module solids by composition — **done** (2026-12-04)

**Goal**: game-side alley M2 work, "colliders that fit the shapes (doors and sills, not one box per wall)", and settle the last alley M2 engine item, compound colliders and a collider rotation offset, which were to be built only if per-module boxes weren't enough. Each wall was one box 5 cm in front of its plane, and each prop one shape. No tool said how far either was from what's seen.

- **A fit check.** `games/alley/assets-src/check_layout.py --only collision` rasterizes, top-down on a 1 cm grid, every mesh's surface and every static collider in slabs of the player's capsule (its round ends narrower, nothing under the 9 cm it rides over). It does this standing and at a jump's top (2.2 m). It floods the area the capsule can reach from the start, then reports where in it the body is inside a visible surface, or stopped short of one, by over 3/5/10/20 cm. On the old scene it found invisible walls 10-20 cm out over every door recess, the garages, the shutter's curtain and the car's corners. It also found the body 5 cm into the factory's dado and the gate's pier pedestals and 10 cm into the bins' leaning lids, and the head in the floodlight's glass at a jump's top. — **done**
- **Per-module solids.** New `games/alley/scenes/solids.toml`: 20 prefabs of collider-only box parts (65 boxes), one per module (or wall-with-a-hole module and its door), in the module's frame, each front at the module's front-most surface over the box's span, measured off the glTFs' triangles. Each ground-storey bay in `walls.toml` places its modules' solids next to its modules, so a wall's collision comes from what it's built of; the storeys above 3 m, out of reach, are one box per wall. The generated kit libraries are untouched. — **done**
- **Props refitted.** The shutter is now its curtain and roller box (it was the roller's 0.3 m depth all the way down). The car is three boxes following its rounded plan, the barriers a foot and a sloped-side body, the bins' leaning lids a cross of two boxes, and the gate its bars' 7 cm. The aircon units (feet at 2.19 m) and the floodlight (glass rim at 2.19 m) are new. — **done**
- **No engine change.** Compound colliders and a collider rotation offset are not built: per-module boxes fit within 3 cm, a static shape of several boxes is several collider-only parts, and a part's own `Transform` already turns its box. They go back to the physics backlog, for a moving body of several shapes, with convex hulls for rounded props (*campsite P18; alley P40, P41*). — **done**

**Definition of done**:
- The fit check, after: standing, no body-in-surface or invisible wall over 3 cm on the walls; 3-5 cm at the car's tapered ends and the bins' lids, the rounded props boxes can't follow (*alley P41*). At a jump's top, 3 cm at the window heads, plus the shutter's roller and aircon units, which the head reaches only in the jump's last 2-6 cm. The reachable area is 201.7 → 202.8 m² (the recesses), still within x -2.85..2.99, z -20.62..20.06.
- `games/alley/tests/walk.rs`, driving the shared first-person controller headless, each within 3 cm:
  - plain walls stop the player at their dado;
  - the player steps into every kind of doorway to its leaf, or the double door's handles;
  - a door's jambs bound its opening;
  - walking along both walls with a hand on them, past sills and the boxes' seams, keeps the open-street pace (no ghost edges between boxes);
  - the gate, its pier pedestals and the end wall's dado stop the player at their faces;
  - the bins, cabinet and shutter at their sides, and the round tyres deflect the capsule but never let it in;
  - slanted jogs every 1.5 m along both walls never get further than the garage's door (0.29 m behind the wall plane).

  The street-to-gate, mouth and car tests still pass. `the_walls_hold_the_player_in` became `the_walls_stop_the_player_at_their_dado`, since its z = 1.5 points are doorways now.
- Cost: 19 → 160 colliders (130 for the walls) and 526 → 670 entities. A jogging player's tick goes 33 → 79 µs, and pressing a wall 45 → 108 µs (release, all systems, ~0.5% of a 60 Hz frame); `alley run` with no input goes 7 → 17 µs a tick. Skipping fixed bodies in `physics_step`'s pose write-back saves only ~5 µs of that, so most of it is rapier's step (*alley P42*).
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- The solids are hand-written beside the generated libraries, not generated from them. A module's collision is a judgement about what's in reach and what the capsule notices: the factory's 10 cm dado holds it off every frame flatter than that above it, and the apartments' window sill (8 cm, 0.45 m up) keeps it out of the recessed glass. Mesh bounds alone get it wrong: a door module's bounds box fills its recess, and the aircon's reaches down its cable (*alley P40*).
- A capsule of radius 0.3 can't get into a 20 cm doorway past its jamb's corner. Jogging along inside one glances off the jamb and slides out, and a handle within a radius of its jamb can't be met square. The walk tests aim at spans the capsule can actually reach.
- One fixed rapier body per collider entity, 159 of them, is fine here; whether one fixed body per wall would be cheaper is the open question for the other kits (*alley P42*).
- The shutter's collider is now two parts. M3's rolling shutter moves only its curtain.
- Not play-tested in a window here; that's the user's (questions in the alley roadmap's M2 notes).

## Phase 56 — Alley: the fire escape, gutters, downpipes and poles from their kits — **done** (2026-12-04)

**Goal**: game-side alley M2 work, "the collection's other kits" (*alley P3*). The walls were built from the facade kits' modules (Phase 54), but the back of a real alley's buildings also has a fire escape, gutters and downpipes, and overhead lines, which Poly Haven has as three more kits.

- **Fetched as kits.** `modular_fire_escape`, `modular_metal_gutter` and `modular_electricity_poles` are in the alley's manifest with `[asset.kit]` tables, giving `scenes/kit/fire_escape.toml` (7 modules), `gutter.toml` (12) and `poles.toml` (43). The fetch (`tools/asset-fetch/polyhaven.py`) gained `exclude`, node-name prefixes to leave out of a kit's library, which drops the pole kit's three ready-built presets; a prefix that matches nothing is an error. Credited in NOTES.md. — **done**
- **Assembled by hand.** New `games/alley/scenes/fittings.toml`, in each wall's frame, with the measured kit facts in its header (*alley P43*): the gutter as 3 m bays (kit pieces scaled 0.993, couplers, hooks every 1.5 m, end caps, outlet bays) under both cornices; three downpipes per wall at bay joints clear of the windows, doors, lamps and aircon units, sections stacked from the outlet to a shoe on the street; and the fire escape on the factory, landings at 6 and 9 m, the stair scaled 0.727 in y to fit 3 m storeys, and the drop ladder stowed with its foot at 2.38 m. New `scenes/poles.toml` assembles two poles from the pole kit's pieces as its first preset does, at 1.5 times; new `assets-src/wires.py` writes `scenes/wires.toml`, five sagging wires of stretched cubes between the insulators (*alley P44*). — **done**
- **Colliders** in `scenes/solids.toml`: a downpipe is a cylinder and two boxes for its shoe, a pole a cylinder. The fire escape is out of a jump's reach (2.215 m) and has none, so the player can't climb out by it. — **done**
- **`check_layout.py` check 4, fittings**: each wall placed with its fittings, flagging any fitting point behind the wall's visible surface (fixings may go 10 cm in) or any front face within 5 mm of it, and the overhead line's clearance. It caught the gutter's straps grazing the apartments' cornice moulding. — **done**

**Definition of done**:
- `check_layout.py`: walls 0 fighting pairs, fittings 0 into or touching either wall, the line's lowest point 5.74 m with nothing but its poles within 30 cm. Collision: the only new findings are the downpipes' shoe boxes' corners, 3 cm proud of the round shoe (the kind of *alley P41*). The reachable area is 202.8 → 201.6 m².
- Tests, all loading the scene without the store or a GPU:
  - `the_fire_escape_is_built_from_the_kits_modules`: seven kit modules, no colliders, decks' tops at 6.00 and 9.00 m, nothing below 2.3 m, all in front of the wall.
  - `the_downpipes_reach_the_ground_and_their_gutters`: six pipes, each with its shoe at the street, sections without gaps, the top one inside its gutter's outlet, and a solid.
  - `the_fittings_keep_clear_of_windows_doors_lamps_and_each_other`: pipes off every window and door module and 0.4 m from every lamp; the fire escape off the pipes; every wire's ends within 1 cm of its insulators' eyes; the line above everything kit-built under it.
  - The world boxes come from the import's bounds comments in the kit libraries, through each entity's composed `Transform`. `the_kit_libraries_are_the_manifests` covers the five kits and `exclude`.
  - `walk.rs`: `the_downpipes_stop_the_player` at the shoe; the wall-slide stretch and the gate jogs now start past the pipes in their way.
- Shadows: everything but the wires casts; still 34 shadow views. Start view at tick 720: 495 → 875 drawables, 96 → 128 main draws (370 → 619 instances), 915 → 1,109 shadow draws (2,468 → 3,639 instances), 1,563 → 2,099 probe-capture draws.
- radv (RX 9060 XT), medians of 30 frames on a reused context with a temporary bench since deleted: 10.3 → 11.1-11.7 ms at 1280×720, 3.7 → 4.6 ms at 64×64.
- 670 → 1,070 entities, 160 → 180 colliders.
- Screenshots, dusk (tick 720) and night (10800), with befores: `games/alley/screenshots/2026-12-04-m2-kits-{start,gate,long,fireescape}-{dusk,night}[-before].jpg`.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- No engine change. A cable primitive is in the rendering backlog (*alley P44*); the 70 wire segments share a mesh and material, so they instance into one draw a view.
- Colliders don't scale, so the 1.5× pole keeps its solid in an unscaled part beside the scaled kit.
- The let-down ladder first stood in the walkway, 1.47 m out at 0.52 m: in the way, and a way up. Stowed, it's scenery.
- Not play-tested in a window here; look questions are in the alley roadmap's M2 notes.


## Phase 57 — Alley: the mouth onto a cross street, solid corners and a yard past the gate — **done** (2026-12-04)

**Goal**: game-side alley M2 work, the last item: "the alley's mouth opening onto a street with something across it rather than a haze" (*alley P9*), with the open shells seen from past the fence (*alley P26*). The pure sky has no ground, so past the barriers and through the gate's bars its lower half showed as a lilac haze, and the walls ended in cut trims.

- **The cross street.** New `games/alley/scenes/street.toml` builds a city block from the facade kits' module prefabs, reusing `walls.toml`'s bay prefabs in column stacks. The alley's buildings run 42 m along the cross street each way, three buildings stand across it (90 m; the middle apartments have a lit shop at street level and lit windows overridden per instance, warm and a few cold), and two end buildings close the street at both ends. The sidewalks and curbs are built-in cubes in Poly Haven's `concrete_pavement`, which is new in the manifest and credited. — **done**
- **Corners.** The walls' mouth ends are the kits' corner piers (wall, dado, cornice and crown pieces for both kits), turned onto the street, replacing the end caps there. The factory's cut sill band now ends inside its pier (*alley P38*, closed). The gutters at the mouth are shortened to the piers, and the fence moved 22 cm out to clear them. — **done**
- **Past the gate**: a yard enclosed by a three-storey factory back with a lit door and two side wings. — **done**
- **Light.** Six street lamps (75° cones) and a yard lamp. The alley's lamps and floodlight take 30 of the 32 local shadow views, so these don't cast shadows. Each is range-limited to 10 m and placed so no unshadowed light reaches the alley's volume (*alley P49*). They switch with the alley's `LightsOn` ticks, so there are no extra probe recaptures. No probes outside: the open street's sky lighting is already right, and the alley's eight are unchanged. — **done**
- **`check_layout.py`** places the street's buildings with the walls, rotating the turned ones, and ignores coincident surfaces hidden behind a nearer one. Props: it counts the built-in cube and treats the sidewalks as ground. — **done**

**Definition of done**:
- `check_layout.py`: walls 0 fighting pairs, fittings 0, props unchanged, collision unchanged (201.6 m² reachable).
- Tests: `the_mouth_turns_its_corners_onto_the_cross_street`; `past_both_ends_the_horizon_is_buildings_not_sky`, a ray cast from 21 eye points down the alley every 2° of azimuth, at 0, 1 and 3° down, that must hit a building's module box or the ground within 50 m (it fails on the old scene); `unshadowed_lights_stop_short_of_the_alley`, sampling the alley's volume on a 25 cm grid; `walk.rs`'s `the_player_cannot_leave_the_alley`, jogging and jumping at the mouth and the gate, straight on and into the corners. The light-count tests now cover the street's lights (14 in all, 7 unshadowed; 12 on by 150 s).
- Cost: 1,070 → 2,373 entities, 875 → 2,167 drawables, 180 → 186 colliders. Shadow views stay at 34.

  At tick 720, before → after:

  | view | main draws | main instances | shadow draws | shadow instances |
  |---|---|---|---|---|
  | start | 128 → 134 | 619 → 799 | 1,109 → 1,290 | 3,639 → 6,379 |
  | gate | 96 → 103 | | 1,089 → 1,258 | |
  | long | 131 → 144 | | 1,073 → 1,263 | |
  | mouth | 36 → 81 | | | |
  | outside | 138 → 153 | | | |

  Probe draws go 2,099 → 2,874.
- radv (RX 9060 XT), medians of 30 frames on a reused context with a temporary bench, since deleted:

  | view | 1280×720 |
  |---|---|
  | start | 11.8 → 14.7 ms |
  | gate | 11.2 → 13.9 ms |
  | long | 11.3 → 14.9 ms |
  | mouth | 10.1 → 14.1 ms |

  At 64×64 the start view goes 4.7 → 6.8 ms. With every kit module's shadows off it is still 10.2 → 12.8 ms, so the extra time is per-drawable CPU work (~1.6 µs per drawable per frame), not GPU draws. That's filed as an engine item (rendering backlog, *alley P46*).
- Screenshots, dusk (tick 720) and night (10800), with befores: `games/alley/screenshots/2026-12-04-m2-mouth-{mouth,gate,start,long,outside}-{dusk,night}[-before].jpg`.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- No engine change. New backlog items: cheaper static drawables (*alley P46*, rendering), and one override for every leaf of a multi-part instance (*alley P47*, scene format: an instance's `components` are rejected on a prefab with parts).
- The kits have no shopfront (*alley P48*); the shop is lit large windows and a lit door.
- Every new piece is seen from some view (the frontages only from outside the fence and in the long view), and frustum culling already drops what a view can't see, so nothing was cut.
- Not play-tested in a window here. The M2 play-test list is in the alley roadmap's M2 section.

## Phase 58 — Cheaper static drawables: kept across frames — **done** (2026-12-04)

**Goal**: the last engine item blocking alley M2 (*alley P46*). With the cross street, the alley has 2,167 drawables, and a frame took 14.7 ms on radv at 1280×720. Every frame re-gathered, prepared, classified and culled every drawable for every view (the camera and 34 shadow views). None of them move. See [ADR-0058](decisions/0058-drawables-kept-across-frames.md).

- **Profiled first.** A temporary bench (a reused `RenderContext`, medians of 30 frames, offscreen with readback) with CPU timers per phase and GPU timestamps per pass, on the start view:
  - CPU: gather 0.8, probe key 0.25, prepare 0.6, main classes 0.3, shadow classes, culls and batches 0.8, encode/`finish`/submit 1.5; ~4.3 ms in all.
  - GPU: 34 shadow passes 2.4, the main pass 2.6, bloom and tone map 0.25, and the readback copy 4.5. The copy is a constant 4.49 ms with a reused buffer too: it's transfer to host memory, offscreen only.
  - So the "1.6 µs per drawable" was about a third CPU. The rest was shadow maps redrawn unchanged every frame, plus the readback. — **done**
- **`DrawableCache`** (`drawables.rs`), in the context, synced by `extract_scene`:
  - Each drawable's `Transform`/`MeshRef`/`Material`/`JointPalette` is compared bit for bit with the copy it was built from, in place when the entities are unchanged. Only new or changed drawables are built, validated and prepared.
  - Generations (process-unique numbers) key what's derived: a stamp per drawable, `structure`, `list` and `probe_seen`.
  - A validation error empties the cache. An LRU eviction during prepare re-prepares everything. — **done**
- **Frame tables** (models, material table, main and shadow classes, bounds) are rebuilt only when the list changes. They're numbered in first-use order through per-drawable interned ids (`DrawIds`), so a rebuild is array work, 0.08 ms on the alley. — **done**
- **View memos**: each view keeps the drawables that pass it. If its view (bits) and the entities are unchanged, only drawables stamped since are tested again, and its batches are replayed while the tables hold. — **done**
- **Shadow layers kept**: a layer records the view, the cone and its casters' stamps it last drew. A matching frame skips the pass. A probe capture or a reallocation clears the record. — **done**
- **The probe capture key** is the probes, `probe_seen` and the lights, in place of every seen drawable's bytes. — **done**
- **Passes skip redundant state** (pipeline, bind groups with offsets, vertex and index buffers). — **done**

**Definition of done**:
- Output: all goldens pass. The alley's start, gate and long views at ticks 720 and 10800 (`alley render`) are byte-identical to the previous binary, and so are their `stats`. In the bench, a reused context's last frame equals a fresh context's render, for the still camera, the moving camera and a moving caster.
- New `crates/engine-render/tests/kept_drawables.rs`:
  - One world, changed between frames of one reused context: a cube moved, turned, recolored (split off its batch, then merged back), its mesh changed, a caster stops casting, a component added elsewhere (the query reorders), a despawn, a spawn, `-0.0` for `0.0`, the camera, a spot light moved, switched off and on. Every frame must equal a fresh context's render, with equal `stats`. It fails if change detection is skipped, or if shadow layers are kept regardless of their casters.
  - An invalid material fails every frame until it's fixed, then draws as a fresh context does.
- `gpu::tests::kept_shadow_maps_are_drawn_again_only_when_their_casters_change`: 10 passes on the first frame, none on an unchanged one, and between 1 and 9 after a caster moves.
- The probe-key unit test now changes one world step by step and checks which changes recapture.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- radv (RX 9060 XT), 1280×720, medians of 30 frames on a reused context, offscreen with readback (temporary bench, since deleted):

  | view | before | after |
  |---|---|---|
  | start | 15.2 ms | 8.6 ms |
  | gate | 14.5 ms | 8.2 ms |
  | long | 15.3 ms | 9.0 ms |
  | start, 64×64 | 6.9 ms | 1.2 ms |
  | start, camera moving 1 cm a frame | | 10.7 ms |

  Paired runs later, with another process loading the CPU: start 17.0 → 9.3, gate 16.1 → 8.7, long 17.0 → 9.5. Camera moving 17.0 → 11.5, one caster moving 16.9 → 10.6, both 16.9 → 11.7. Lavapipe: 4.46 → 3.90 s (fill-bound).
- A static frame now costs ~0.75 ms of CPU and no shadow pass. Moving the camera redraws the cascades its snapped centres moved (1.5 ms GPU) and re-culls the camera and cascades (0.3 ms). What's left is the main pass (2.6 ms) and, offscreen only, the readback (4.5 ms). In a window the start view should take ~4 ms still and ~6–7 ms walking.
- `stats` is unchanged in meaning: a kept shadow view still counts its batches.
- Not play-tested in a window here. P12 and P46 close at the M2 play-test.

## Phase 59 — Moving doors: kinematic bodies follow their Transform — **done** (2026-12-04)

**Goal**: the first engine item blocking alley M3. The shutter's curtain rolls up and the gate's leaves swing with their colliders, the first-person player collides with them while they move, and a big mover doesn't recapture the light probes every frame (*alley P32*). See [ADR-0059](decisions/0059-moving-doors-kinematic-bodies-follow-their-transform.md).

- **What `kinematic_position_based` gave** (ADR-0018): bodies moved only through `PhysicsState` from a Rust system before `physics`. A written `Transform` was overwritten by the write-back next tick, so scripts couldn't move one at all. A fixed body's written `Transform` moved its mesh and left its collider. — **checked**
- **A kinematic body follows its `Transform`.** Before each step `physics_step` compares every body's `Transform` (position and rotation, by bits) with its rapier pose. A kinematic body that differs takes the written pose as its target for the step, so rapier moves it with a velocity, pushing dynamic bodies. A fixed or dynamic one fails with `PHYSICS_BODY_NOT_KINEMATIC`. A body also given a target through `PhysicsState` that tick fails with `PHYSICS_POSE_CONFLICT`, and a non-finite or zero rotation or a non-finite position with `PHYSICS_INVALID_POSE`. — **done**
- **The character against a mover**: rapier's controller already moves the character by a kinematic body's velocity at their contact. That covers a slab pushing a standing player, a door swinging into one, and walking into a door that moves either way, and it doesn't push the player through a wall. A depenetration pass of our own was written, found never to fire, and removed. Tests pin the behaviour. — **done**
- **Light probes: movers stay out** (`MeshRef.in_light_probes = false`). Decided against incremental recapture, which would make a frame depend on the frames before it. — **done**

**Definition of done**:
- `crates/engine-cli/tests/fixtures/scenes/moving_doors.toml` with `scripts/swing_gate.lua` and `scripts/roll_shutter.lua`: two scripts swing a gate leaf 90° about its hinge and roll a curtain up 2.2 m, through where a first-person player stands. `tests/moving_doors.rs`: the poses are as written, and the player is swept round in front of the leaf, 0.36 m from its middle plane (5 cm half-thickness plus the 0.3 m radius). `engine test` passes. A fixed leaf fails with `PHYSICS_BODY_NOT_KINEMATIC` through the CLI.
- `engine-physics` tests:
  - a written pose moves the body, and its collider's offset turns with it;
  - a door written open pushes a dynamic ball, and a swinging door is deterministic;
  - the three errors;
  - the character is pushed ahead of a moving slab, held against a wall by it rather than pushed through, stopped at the face of a slab moving toward or away from it, and swept aside by a swinging door.
- Every existing test passes unchanged.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- Measured on the alley (radv, RX 9060 XT, 1280×720, a reused context, offscreen with readback, release, medians of 15 frames; a temporary bench, deleted), with the shutter's mesh moving 2 cm a frame: out of the probes, 8.5 ms still → 10.7 ms moving; seen by the probes, 185 ms a frame moving, a recapture every frame.
- A script runs after every system, so the step after its tick takes its pose: the collider is a tick behind the mesh for the frame in between.
- A door hinges at its entity's origin, and its mesh needs the same origin. A prefab's parts are separate entities, so a multi-part door writes each part. Parenting is in the ADR's revisit list.
- No game-side change: the alley's shutter and gate are still fixed, and the errand is game work.

## Phase 60 — A visibility switch for drawables — **done** (2026-12-04)

**Goal**: the second engine item blocking alley M3. A game shows and hides a mesh without removing its `MeshRef`: the key picked up, the curtain rolled away, the campsite's pit logs appearing as they're gathered (*campsite P33*). See [ADR-0060](decisions/0060-a-visibility-switch-for-drawables.md).

- **`MeshRef.visible`**, `true` by default. `false` hides the mesh from the camera, every shadow view and the light probes, whatever `casts_shadow` and `in_light_probes` say; those stay per-pass opt-outs under it. A camera-only opt-out (ADR-0059's probe-only stand-in) wasn't added; it would be one more flag under the same switch. — **done**
- **Scripts and systems** write it like any other field; the dump shows it on every `MeshRef`. A marker component was ruled out: scripts can't add or remove components. — **done**
- **The drawable cache** (ADR-0058): a hidden drawable stays in the list, prepared, with no class in any pass (`FrameTables::main_class` is now `Option`). Toggling it rebuilds that one drawable: each view re-tests only it, only the shadow layers that see it redraw, and the probes recapture only if it's in them (`casts_shadow` and `in_light_probes` are built as `visible &&` each). — **done**
- **Campsite**: `EmberLog` lost its `mesh` field; the pit's logs carry a hidden `MeshRef`, and `fire_system` sets `visible` when their slot comes. — **done**

**Definition of done**:
- `crates/engine-cli/tests/fixtures/scenes/visibility.toml` with `scripts/pick_up_key.lua` and `scripts/show_curtain.lua`. `tests/visibility.rs`: the dump shows the key hidden from tick 30 and the curtain shown from tick 60; render stats count 2, 1, 2 meshes in the camera's view and in each cascade at ticks 10, 40, 70, with `drawables` 3 throughout; `engine test` passes.
- `engine-render` tests: a hidden mesh renders byte-identically to the scene with it despawned, shadow included, with the same main and shadow stats; a reused context's frames equal a fresh context's through hiding a cube, moving it hidden and showing it; hiding a mesh the probes don't see doesn't recapture, hiding one they see does (once) and renders as despawned; the capture key changes exactly when a seen mesh is hidden or shown.
- Campsite's tests pass on the converted pit logs, which now show up in `props_are_prefab_instances`.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- `stats.drawables` counts hidden meshes; `stats.main`'s candidates don't, so a hidden mesh isn't counted as culled.
- A hidden mesh is still validated and its assets loaded and packaged: it's in the scene, and showing it is immediate.
- No alley change: the key and the errand are game work.

## Phase 61 — An animated rat — **done** (2026-12-04)

**Goal**: the third engine item blocking alley M3: the rat scurrying along the wall (*alley P16*), with whatever the animation pipeline (ADR-0015) was missing for it. See [ADR-0061](decisions/0061-an-animated-rat-rig-from-skin-weights-and-clip-crossfades.md).

- **What Poly Haven ships**: `street_rat`'s glTF and FBX have no armature, no skin weights and no animation; its .blend has no armature or action either, but the mesh keeps 186 Rigify `DEF-*` vertex groups, and every vertex is weighted. No clip exists in any format. — **found**
- **Conversion**: `tools/asset-fetch/blender_convert.py` opens a .blend, FBX, OBJ or glTF in headless Blender, runs an optional `apply(context)` hook, and exports a glTF with skins and every NLA track as a named animation. `polyhaven.py` gained `[asset.convert]` (`from = "blend" | "fbx"`, `hook`) and `[asset.prefab]` (a one-prefab library with component settings merged in and the clips' hashes listed), and `--blender`. — **done**
- **The rat's hook** (`tools/asset-fetch/rigs/street_rat.py`): the groups merged into 17 joints by their Rigify names, four influences a vertex; each joint placed where its vertices meet its parent's; two looping in-place clips authored procedurally, `scurry` (a 0.3 s half-bound) and `sniff` (2 s); fur and subdivision dropped; the material rebuilt from the .blend's own maps, one-sided. — **done**
- **Import**: every animation is a clip (`ImportedAsset.clips`, `clips` in the JSON, named and deduplicated like parts, `clip_hash` the first; the fragment lists the rest in a comment). A root joint's non-joint ancestors are folded into its rest pose and tracks (a similarity only; otherwise `ASSET_GLTF_UNSUPPORTED`). `STEP` and `CUBICSPLINE` channels fail loudly. 16-bit images import, rounded to 8 bits. — **done**
- **Crossfades**: `Animator.fade`; `animation_step` writes `sampled` and `fading` on the component, and blends the outgoing clip's pose into the new one in local space by a smoothstep. `fade = 0` cuts, as before. — **done**
- **The alley**: `games/alley/assets-src/polyhaven.toml` has the rat (pinned by the .blend's md5), and the fetch writes `scenes/kit/rat.toml` with `in_light_probes = false`. Not placed in the alley yet: its path is game work. — **done**

**Definition of done**:
- `engine-assets` `tests/import_animation.rs`: three animations become `walk_cycle`, `walk_cycle_2`, `clip_2` with the first as `clip_hash`; a one-animation file imports as before; a root under a translated, rotated, uniformly scaled armature node has that node's transform as its rest pose and in its keys; an identity armature node changes no hash; a non-uniform one, `STEP` and `CUBICSPLINE` fail with `ASSET_GLTF_UNSUPPORTED`; a 16-bit PNG imports rounded.
- `engine-anim` `tests/crossfade.rs`: a clip change cuts without `fade`; with one, the first tick is the documented blend, the middle is between the two clips, and after `fade` seconds the new clip plays alone with `fading` cleared; the same switch twice gives identical palettes; writing the same clip again doesn't fade. A unit test: a blend at weights 0 and 1 is its ends.
- `engine-cli`: `fixtures/scenes/animation_crossfade.toml` with `scripts/switch_clip.lua` (a second clip, `wave`, added to the fixture store): the dump shows "bend" at 45° at tick 30, the fade from tick 31, between the two at 37, "wave" alone at 50, and `engine test` passes. `tests/import.rs`: a two-animation file's JSON `clips` and fragment, which loads as a scene.
- `engine-render` `tests/light_probes.rs`: a skinned mesh posed three times through one context recaptures the probes every frame when it's in them and never when it isn't, each frame equal to a fresh context's.
- The rat: the fetch converts and imports it, twice to the same hashes; `alley test` on a stage scene with it passes; renders in `games/alley/screenshots/2026-12-04-m3-rat-*.jpg`.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- The first rat renders hid most of its tail under the floor: the tail rests on the ground in the bind pose, and the clip's per-joint downward tilt took the tip 6 mm below it. The tail's keys now lift it a little.
- Blender writes the .blend's EXR normal and roughness maps as 16-bit PNGs, which is what found the 16-bit gap.
- A third of the way through a 90° key pair, nlerp is at 29.3° (ADR-0015's accepted trade), which the crossfade test allows for.
- The fetch of the whole alley manifest takes about seven minutes with a debug `engine`, nearly all of it importing the facade kits.

## Phase 62 — Spatial audio — **done** (2026-12-04)

**Goal**: the fourth engine item blocking alley M3: sound placed in the space (the city through the gate, the aircon units' hum, the lamps' buzz), attenuated by distance and panned for the listener, with `mix` still offline and deterministic (*campsite P25*). See [ADR-0062](decisions/0062-spatial-audio-one-placement-function-for-mix-and-play.md).

- **One placement function**: `engine_audio::hear(listener, position, spatial)` gives a placed voice's gain, pan and distance. `audio_step` calls it every tick and both backends apply the result, ramped over the tick (gain in decibels, pan linearly): kira's `set_volume`/`set_panning` tweens in `play`, `Mixdown::play_placed`/`place` with `kira::Frame::panned` in `mix`. kira's spatial tracks weren't used: `mix` couldn't share their math. — **done**
- **`AudioSpatial`** (`min_distance = 1`, `max_distance = 50`, `rolloff = "inverse" | "linear"`), validated at load: an entity's looping `AudioSource` follows its `Transform`; its one-shots play where it is when they fire and stay there. `SoundEvent.position` places a one-shot anywhere. Placed clips are mixed down to mono (cached). — **done**
- **The listener** is the scene's one `Camera` (position, facing `target`, +Y up). `Camera`/`Tonemap` moved to `engine-types` so `engine-audio` reads it without the renderer; `engine_render` re-exports them. `AUDIO_NO_LISTENER`, `AUDIO_MULTIPLE_LISTENERS`, `AUDIO_SPATIAL_WITHOUT_TRANSFORM`. — **done**
- **`AudioHeard { gain, pan, distance }`** on every playing placed `AudioSource`, in every command, so `inspect` shows it and `test` diffs it. — **done**
- **Campsite** (P25): the crackle in the pit (full within 2 m, silent past 30 m); `Birdsong.distance`/`height` place each call on a ring around `birds` in the trees (8–25 m out, 3–9 m up; `AudioSpatial` 8–80 m), replacing `quietest`'s random level. The wind stays unplaced. An unlit minute of `campsite mix` peaks at −5.3 dBFS, the calls a few dB to one side or the other. — **done**

**Definition of done**:
- `engine-audio` unit tests: the gain is 1 within `min_distance` and 0 at `max_distance` for both curves, linear is 0.5 halfway, inverse 0.45 at 2 m of a 1–11 m range; the pan is ±1 to the sides, 0 ahead and behind, 1/√2 at 45°, and eases through the centre inside `min_distance`; a camera looking straight down hears everything centred. The mixer pans with kira's law (hard right is √2 in the right channel, nothing in the left), ramps a placed voice −5, −10, −15, −20 dB across a tick toward −20 dB and holds it, and reports a finished one-shot.
- `engine-cli` `tests/spatial_audio.rs` with `fixtures/scenes/spatial_pass.toml`, `spatial_recede.toml`, `spatial_one_shot.toml` (scripts `pass_left_to_right.lua`, `recede.lua`): a tone passing left to right has 10× more energy in the left channel over its first fifth and in the right over its last, and is loudest mid-pass; a receding one stays exactly centred and falls more than 20×; a placed one-shot 5 m right is silent in the left channel; each mixes byte-identically twice; `inspect` shows the pan at both ends and the linear gain at 18–19 m; a placed source without a camera fails with `AUDIO_NO_LISTENER` and a backwards range with `SCENE_COMPONENT_ERROR`. `mix_demo`'s golden WAV is unchanged.
- Campsite `tests/birdsong.rs`: placed calls land on the ring and height range, from both sides; a backwards `distance` fails the load.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- `play`'s ramp isn't heard in this sandbox; the live path is the same values through kira's tweens, compiled and exercised only as far as `play --max-ticks` goes without a device.
- A one-shot fired just before its entity despawns (`engine.play_sound` then `engine.despawn()`) is unplaced: `audio_step` reads its place a tick later.
- No alley change: placing its sounds is game work.

## Phase 63 — Mouse buttons — **done** (2026-12-04)

**Goal**: the last engine item blocking alley M3: the errand's key pickup and the gate or shutter open on a left click, so the engine needs mouse buttons (*campsite P13*). See [ADR-0063](decisions/0063-mouse-buttons-in-input-and-presses-latched-to-a-tick.md).

- **`MouseButton { Left, Right, Middle, Back, Forward }`** in `engine-types`, re-exported from `engine_core`. `Input` holds buttons beside keys: `is_button_held`/`set_button_held`, held-only like keys (edges stay game-side). — **done**
- **`engine.mouse_held(name)`** in Lua, beside `engine.key_held`, exact variant names; an unknown name is a runtime error listing the valid ones. — **done**
- **`engine play`** maps winit's `WindowEvent::MouseInput` (`Other(n)` ignored). `LiveInput` holds what's down, what was pressed since the last tick, and the pending `MouseDelta`; `run_due_ticks` builds each tick's `Input` as held ∪ pressed and inserts it with that tick's motion, and hands the same `Input` to script dispatch. A key or button pressed and released between two ticks (a touchpad tap) is held for exactly the next tick. — **done**
- **Mouse scroll** left out: nothing needs it yet and it needs a unit decision (lines vs pixels); it stays in the backlog. — **deferred**

**Definition of done**:
- `engine-types` unit tests: buttons start unheld and toggle; `Input::union` holds what either side holds.
- `engine-cli` `live::tests::a_press_between_ticks_reaches_one_tick`: a left-click tap and a Space tap inside one frame with no tick reach the next tick only, a right button still down stays held, and the `Input` in `Resources` matches the one handed to `step`. `mouse_motion_reaches_exactly_one_tick` still holds.
- `engine-script` `tests/host.rs`: `engine.mouse_held` sees Left and Middle held (and not a held key) in the `Input` a script is dispatched with; `engine.mouse_held("left")` fails with `SCRIPT_RUNTIME_ERROR` naming the bad name.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- `Input` is now inserted per tick rather than per frame; nothing reads it between ticks.
- The latch applies to keys too, so a key tap shorter than a tick no longer vanishes.
- No alley change: the key, its pickup on a left click and the errand are game work.

## Phase 64 — Alley: the errand, a key, the shutter and the gate — **done** (2026-12-04)

**Goal**: game-side alley M3 work, the first item: the errand, built on the engine's M3 items (moving doors, ADR-0059; the visibility switch, ADR-0060; placed one-shots, ADR-0062; mouse buttons, ADR-0063). A small key in the alley opens the roller shutter; behind it hangs the key to the iron gate, which swings open onto the yard.

- **The errand's components** (`games/alley/src/errand.rs`, system `errand` after `first_person_camera`): `Errand` on the player (reach, keys held, doors opened, done, the current target, the notice and the click edge), `ErrandKey` on each key's parts, `Door` on each moving part (a `slide` or a `swing` about a hinge, the key it needs, its duration, whether it hides once open, its locked sound, and its progress and closed pose), and `ErrandPrompt` on a centred `Text`. Everything is visible in `inspect`. — **done**
- **The click**: a fresh left press casts a ray from the camera to 2 m. A key is hidden (`MeshRef.visible = false`) and its sensor despawned; a door with its key held opens; a door without it plays the rattle at the hit point and says it's locked for 2 s. A prompt under the crosshair says what a click would do. — **done**
- **The movers**: kinematic bodies written each tick with smoothstep easing. The shutter's curtain slides up 2.1 m in 2.5 s and is hidden once up; the gate's leaves swing 70° in 3 s onto the yard. All out of the probes. — **done**
- **Assets**: a fetch hook splits the shutter's curtain from its frame in Blender (`polyhaven.py`'s `[asset.convert] from = "gltf"`, `tools/asset-fetch/hooks/rollershutter_door.py`, *alley P52*); a CC0 iron-gate rattle, cut to one shake by `direct.py`'s new `[asset.clip]`. The keys are built from primitives (*alley P50*). — **done**
- **The yard's south side**, walkable now: the end wall's back and the two buildings' ends facing the yard, with colliders. The shutter opening holds the kit's door, with the gate key on its lever. — **done**
- **`check_layout.py`** checks the yard's new pieces like the other buildings, reads a converted asset's glTF, and skips sensors in the collision check. — **done**
- **The car** is skipped; the rat's path and the placed sounds are the next items. — **deferred**

**Definition of done**:
- `games/alley/tests/errand.rs`: both keys out and both doors shut at the start; a locked door rattles (in `SoundsPlayed`) and says so; a click needs a fresh press; a key out of reach isn't taken; the whole errand driven headlessly through to the yard's back wall; that run's determinism; the yard holds the player in. `errand.rs` unit tests: the slide, the swing about its hinge, exactly one motion. `alley test --ticks 120` passes.
- `check_layout.py`: 0 fighting pairs in every wall and building (the yard's three new ones included), no prop overlaps but the shutter's frame and curtain against the door they stand in front of (loose boxes, fine in the renders), the reachable area at the start unchanged (201.6 m²).
- radv (RX 9060 XT), 1280×720, a temporary bench on a reused context, since deleted: the shutter view 7.15 ms still, 9.48 ms with the curtain moving; the gate view 7.51 → 9.53 ms with the leaves moving. No probe recaptures while they move.
- Screenshots (tick 720): `games/alley/screenshots/2026-12-04-m3-errand-{key,shutter-closed,shutter-open,gate-key,gate-open,yard}.jpg`.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- No engine change. One new engine backlog item: a body without a `Transform` is silently left out of physics (*alley P51*): the yard's colliders, a prefab instance placed without one, didn't collide. It should fail loudly.
- `PhysicsState::cast_ray` hits sensors, so a key's sensor is despawned on pickup rather than left behind.
- The gate's leaves' colliders overlap 7 cm at the middle, so the closed gate has no seam for the capsule to slide into.
- Not play-tested in a window here. The M3 look questions are in the alley roadmap.

## Phase 65 — Alley: the rat along the west wall — **done** (2026-12-04)

**Goal**: game-side alley M3 work, the second item: the rat scurrying along the wall, built on the animated rat (ADR-0061) and the visibility switch (ADR-0060). It runs along the foot of the west wall, stops to sniff, and bolts for cover when the player comes near.

- **The component** (`games/alley/src/rat.rs`, system `rat` after `errand`, then `animation`): `Rat` on the `prefab = "rat"` instance at 2.5×: a path of `[x, z]` waypoints, speeds, `gait`, the `run`/`sniff`/`hide` ranges, `wary`, and its state (`scurry`/`sniff`/`flee`/`hidden`, metres along the path, direction, what's left of the state, heading), all in `inspect`. Every random draw is from the sim's seeded RNG. — **done**
- **Behaviour**: runs a random 1–3.5 m at 0.7 m/s, sniffs 1.5–4 s, turns back at the path's ends after a sniff; faces its way, turning at up to 12 rad/s. Within 2 m of the player it bolts at 1.5 m/s for the end away from them, hides (`MeshRef.visible = false`) for 8–15 s, and comes back out once the player is more than 4 m from that end. — **done**
- **The feet**: `Animator.speed` is the ground speed over `gait` × scale, `gait` = 0.12 m/s being the scurry clip's fore-paw speed in mid-stance at speed 1, measured from the clip; the sniff plays at 1, crossfaded over 0.15 s. — **done**
- **The route**: 20 m along the west wall, 16 cm out, from behind the bins round their alley side, round the downpipe's shoe, past a door, to the mouth and through the gap between the barrier and the wall to behind it. Both ends are the hiding places. — **done**
- **A fixture store** for the CLI tests (`games/alley/tests/fixtures/store`, the rat's skeleton and two clips): `animation` reads clips every tick, so `alley inspect` without the fetched store failed (*alley P53*). — **done**
- **No shadow on the rat**: a skinned mesh is never culled, and its shadow in all 34 shadow views cost 4 ms a frame (*alley P54*). — **done** (game workaround; engine item in the rendering backlog)
- A collider on the rat. Not needed: nothing touches it. — **skipped**

**Definition of done**:
- `games/alley/tests/rat.rs`: the rat placed at 2.5× out of the probes, its path's ends behind the bins and the barrier; rays along every leg at its width and height hit no collider; a minute alone: on the path, at most its speed, facing its way (over 90% of moving ticks within 8°), five or more sniffs, the scurry clip at the gait's speed and the sniff at 1, and a turnaround; bolting from a player on either side, hiding at that end, staying hidden while the player waits by it, coming back facing the other way; the same seed twice is the same rat, another seed differs; the fixture store holds exactly the kit's skeleton and clips; `alley test --ticks 300` passes. `rat.rs` unit tests: the path's geometry, headings and turning, a run and a sniff and a turnaround, a bolt and a hide, bad values failing to load.
- `games/alley/tests/cli.rs` passes with the store moved away (the fixture store instead).
- `check_layout.py`: unchanged from phase 64 (the rat skipped; its path is checked by the test).
- radv (RX 9060 XT), 1280×720, release, medians of 40 frames on a reused context (a temporary bench, deleted): the start view 8.79 ms without the rat, 9.09 ms with it (12.8 ms when it cast a shadow); the sniff close-up 7.26 → 7.55 ms; ~0.01 ms a tick for the `rat` and `animation` systems.
- Screenshots (the game's exposure): `games/alley/screenshots/2026-12-04-m3-rat-{start,sniff,scurry}.jpg`.
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- No engine change. Two engine backlog items: skinned meshes that cull (*alley P54*), and stepping a scene without its animation assets (*alley P53*).
- The scurry clip's stride is small for the rat's size (fore paws sweep 1.2 cm a stride unscaled), so keeping the feet on the ground means 7.8 strides a second scurrying and 17 bolting. A look question for the play-test, with the rat's size (37 cm reads small from the start view) and its shyness.
- A clip switch resets `Animator.time` to 0, so a sniff always starts at its beginning; the crossfade starts from where the scurry was.
- Not play-tested in a window here. The look questions are in the alley roadmap.

## Phase 66 — Alley: the sounds placed in the space — **done** (2026-12-04)

**Goal**: game-side alley M3 work, the last item: sound placed in the alley with spatial audio (ADR-0062). The city heard through the mouth and the gate, the aircon units' hum where they hang, the lamps' buzz once they're on; and, since suitable CC0 recordings were easy to find, the doors opening and the rat squeaking as it bolts.

- **Seven CC0 Freesound recordings** (`games/alley/assets-src/audio.toml`, cut by `direct.py` into five seamless loops and three one-shots, credited in `NOTES.md`): distant night traffic, a far freeway, two air conditioners, an outdoor bulb's buzz, a metal shutter, a gate's hinge, a pet rat. — **done**
- **The city through the openings**: a placed traffic loop out in the cross street past the fence and a far freeway up over the yard past the gate, each full within 6 m. The unplaced city-night bed stays, lowered to 0.2, as the floor under them. — **done**
- **The hums and the buzz**: a `hum` part on the `aircon` prefab (the unit by the shutter overriding its clip with the second recording) and a `buzz` part on both lamp prefabs. `LightsOn` (`src/nightfall.rs`) now starts and stops an `AudioSource` with the light, so a lamp's buzz starts in the tick it comes on. — **done**
- **The doors and the rat**: `Door.open_sound`/`open_volume` played at the click when a door opens (`src/errand.rs`); `Rat.squeak`/`squeak_volume` played where the rat is in the tick it bolts (`src/rat.rs`), with an `AudioSpatial` on the rat. — **done**
- A car passing the mouth. — **skipped** (a user decision, 2026-12-04)

**Definition of done**:
- `games/alley/tests/sound.rs`: every source placed where its thing is and the bed unplaced; each buzz playing exactly while its lamp is on, starting in the tick it switches (6 s, 10 s); walking up the west side to an aircon unit, its `AudioHeard.gain` never falls and it's on the right, the street's gain rises and the far traffic's falls; the street loudest at the fence and the far traffic at the gate, both under 0.2 in the middle; opening the shutter and the gate each play their sound once; the rat squeaks once as it bolts and not again before it's hidden. An ignored test, needing the fetched store, mixes 12 s twice: byte-identical, peak under full scale.
- `alley mix` levels (44.1 kHz, the player placed at each spot, the last 5 s of 15 s): RMS from −22.7 dBFS at the fence (a car passing) and −25.3 at the start to −34.3 in the middle and −29.9 at the gate; the loudest peak −10.4 dBFS. A scripted walk from the fence to the gate: −25 → −37 → −29.5 dBFS RMS over 2 s windows, peak −12.9. Byte-identical run to run.
- `alley test --ticks 300` passes; `check_layout.py` runs as before (the sound parts have no mesh or collider for it to check).
- Gate: `cargo nextest run --workspace` and `cargo test --doc --workspace` pass, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- No engine change. Two engine backlog items in the audio line: a loop's start offset, so copies of one loop don't play in step (*alley P55*), and a listener override for `mix` (*alley P56*: auditioning a spot or a walk took scratch scenes, one with its camera moved by a Lua script).
- The bed's level was chosen from mixes with it at 0, 0.2 and 0.35: alone it's about −38 dBFS RMS at 0.2, two dB under the placed sounds in the middle of the alley; at 0.35 it was louder than them there and cut the openings' contrast with the middle from 9 dB to 7. Whether to keep it is a play-test question.
- Placed sounds have no occlusion, so a hum is heard through its wall; no spot the player reaches is behind one, so it doesn't show.
- Not play-tested in a window here. The M3 play-test list in the alley roadmap merges the errand's, the rat's and the sounds' questions.

## Phase 67 — Components declare what they need — **done** (2026-12-05)

**Goal**: the first engine item blocking alley M4: a physics body without a `Transform` fails loudly instead of being left out of physics (*alley P51*: the yard's walls, collider-only parts in a prefab placed without a `Transform`, let the player through without a word), and everything else silently skipped the same way. See [ADR-0064](decisions/0064-components-declare-what-they-need.md).

- **`ComponentRegistry::require(component, needs)`**: a component declares the companions it does nothing without. `engine_scene::load` checks each expanded entity after its components deserialize and fails with `SCENE_MISSING_COMPONENT` (`context.entity`, `prefab`, `component`, `missing`), with a placement hint for a prefab's entity missing its `Transform`. — **done**
- **The audit**, declared for the built-ins: `RigidBody` and `Collider` need each other and a `Transform`; `MeshRef` needs a `Transform` and a `Material`; `Camera`, `Light`, `LightProbe`, `ParticleEmitter` and `AudioSpatial` a `Transform`; `Animator` a `MeshRef`; `FirstPerson` a `Transform`, `RigidBody` and `Collider`; `FirstPersonCamera` a `Transform` and a `Camera`. Each was skipped by its system's query before. — **done**
- **`PHYSICS_BODY_INCOMPLETE`**: `physics_step` checks every entity with a `RigidBody` or `Collider`, and every registered body, for all three, for entities built or changed in Rust. — **done**
- **No identity default** for an instance placed without a `Transform`: one rule for every entity, no component in the dump that no file wrote, and the error says what to add. — **decided**
- **The alley** declares its own: `ErrandKey` and `Door` need a `Transform`, `ErrandPrompt` a `Text`, `Rat` a `Transform` and an `Animator`. Its yard comment now names the error. — **done**
- Runtime checks in the renderer, audio and controller for Rust-built entities. Nothing builds those at runtime yet. — **deferred** (ADR-0064's revisit)

**Definition of done**:
- `engine-cli` `tests/missing_components.rs`: the yard as it was fails with `SCENE_MISSING_COMPONENT` naming `yard_solids/west`, its prefab, `RigidBody` and `["Transform"]`, and the hint; placed at the origin it loads both walls; each built-in names its missing companions in order (eight cases); a bad value is still `SCENE_COMPONENT_ERROR`; a lone `Material`, `Transform` and `AudioSource` load.
- `engine-physics` unit tests: a Rust-built body missing its `Transform`, `RigidBody` or `Collider` fails the tick with nothing registered; a registered body that loses its `Transform`, or both its `RigidBody` and `Collider`, fails the next one. `engine-scene` unit test: declaration order and merged repeats.
- Every scene in the repo was inspected before and after: the same errors, none new. The alley, campsite and sandbox tests pass unchanged.
- Gate: `cargo nextest run` on the touched crates and the games, clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- The audit found two silent skips in the engine's own tests: `kit_alley.toml`'s directional moon had no `Transform`, so it never lit the fixture (the renderer used its fallback light instead), and the many-lights render test's cube had no `Material`, so it was never drawn. Both fixed; the import and package tests' prefab instances gained a `Transform`.
- No game scene changed: the alley's yard already had its `Transform` (phase 64).

## Phase 68 — Skinned meshes that cull — **done** (2026-12-05)

**Goal**: the second engine item blocking alley M4 (*alley P54*). A skinned mesh was never culled, since its bind-pose bounds don't hold its animation, so the alley's one rat drew into every view. With its shadow on, it redrew all 34 shadow layers every frame (4 ms), so its shadow was off. Then profile the skinned draw itself. See [ADR-0065](decisions/0065-skinned-meshes-cull-by-their-posed-joint-boxes.md).

- **Profiled first.** A temporary bench (the alley at tick 720, the rat animating, a reused context, medians of 30 frames, 1280×720 on radv) with CPU timers per phase. The skinned draw itself costs almost nothing: a frame with the rat's shadow off is 9.1 ms whether the rat is drawn or hidden, 8.7 ms with it frozen. The 4 ms with its shadow on is the 34 shadow layers drawn again in full because a caster they hold changed. The 0.4 ms without it is CPU: the tables rebuilt (0.06 ms) and all 35 views rebatched (0.26 ms) because one drawable changed. — **done**
- **Bounds that hold any pose**: `SkinBounds` (`batch.rs`) keeps a box per joint around the bind-pose vertices it weighs, and the range of the weight sums. Each frame `posed` moves each box by its palette matrix and takes the box around them. A skinned vertex is a weighted sum of points in those boxes, so the bound always holds, for a clip, a crossfade or a palette written by hand. It's widened for weights that don't sum to one. When it can't hold (a missing or projective matrix, a negative weight), the mesh isn't culled, as before. — **done**
- **Kept batches survive a pose**: the frame tables keep their id when a rebuild leaves every class as it was, and a view keeps its batches when the drawables that pass it are unchanged. An animated or moving drawable no longer rebatches every view. — **done**
- **Bind pose padded** and **per-clip bounds at import**: no pad is right for every rig or for root motion, and a crossfade or a hand-written palette isn't any one clip's. — **rejected** (ADR-0065)
- Shadow layers split into a kept static part and a redrawn dynamic part, which would take the rat's remaining shadow cost away. A feature of its own. — **deferred** (ADR-0065's revisit)
- Turning the rat's shadow back on and measuring it in the game. — **deferred** (game-side, alley M4)

**Definition of done**:
- `engine-render` unit tests in `batch.rs`: every skinned vertex of three poses (a bend, a twist, a 10 m reach) is inside the posed box; weights summing to 1.2 and 0.9 are held; a missing matrix, a projective matrix and a negative weight give no bound; a joint no vertex weighs needs no matrix.
- New `crates/engine-render/tests/skinned_culling.rs`: an arm 200 m away is culled from the main view and from every shadow view (`stats` one more culled in each, instances unchanged) and leaves the empty scene's pixels; placed in view, it's drawn and casts. An arm whose bind pose is 200 m away and whose joints carry it to the origin draws as the arm placed there, with equal `stats`. One whose forearm alone reaches into view is drawn, and culled when unposed. One reused context follows a pose out of view, into it, bent three ways and out again, each frame and its `stats` equal to a fresh context's.
- All goldens pass unchanged, and so do the kept-drawables tests and the alley's.
- Gate: `cargo nextest run` on `engine-render`, `engine-cli`, `engine-anim` and `alley`, clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- radv (RX 9060 XT), the alley at tick 720, 1280×720, release, a reused context, offscreen with readback, medians of 30 frames, the rat animating (temporary bench, deleted):

  | view | rat's shadow | before | after |
  |---|---|---|---|
  | start | off | 9.1 ms | 8.8 ms |
  | start | on | 13.1 ms | 10.9 ms |
  | looking away (south) | off | 9.0 ms | 8.3 ms |
  | looking away (south) | on | 12.3 ms | 9.9 ms |

  With its shadow on, the rat is a caster in 7 of the 34 shadow views at the start (6 looking away), and looking away it's culled from the main view too. With its shadow off it now costs ~0.05 ms over the rat hidden.
- What the rat's shadow still costs (~2.1 ms at the start view) is the 7 layers it's in, drawn again in full each frame with all their static casters. Any caster moving every frame costs this. The game-side item can turn it on at that price, or wait for split shadow layers.
- The views' culling and batching on the CPU, with the rat animating: 0.29 → 0.16 ms a frame (0.03 ms with nothing changing). What's left is each view scanning the drawables' stamps for the rebuilt one.
- The alley's scene comment on the rat ("a skinned mesh is never culled") is left for the game-side item, which turns its shadow on.

## Phase 69 — Alley: the rat's shadow back on — **done** (2026-12-05)

**Goal**: the first game-side alley M4 item (*alley P54*). The rat cast no shadow because a skinned mesh was never culled and drew into all 34 shadow views; with skinned meshes culled by their posed joints (phase 68, ADR-0065), turn it back on and measure it in the game.

- **The shadow on**: the rat's instance in `scenes/alley.toml` drops its `MeshRef = { casts_shadow = false }` override, so it casts like every other mesh; the scene comment says why it can now. — **done**

**Definition of done**:
- `games/alley/tests/rat.rs`: the placed rat casts its shadow, alongside the existing checks (out of the probes, visible). `alley test --ticks 300` passes.
- radv (RX 9060 XT), the alley at tick 720, 1280×720, release, a reused context, offscreen with readback, medians of 30 frames, the rat animating (a temporary bench, deleted):

  | view | rat's shadow off | on | rat in shadow views |
  |---|---|---|---|
  | start | 8.8 ms | 11.0 ms | 7 of 34 |
  | looking south, away from it | 8.5 ms | 10.0 ms | 6 of 34 |

- Screenshots, a 10° view from 2.8 m (a scratch copy of the scene, deleted), with befores: `games/alley/screenshots/2026-12-05-m4-rat-shadow-{dusk,night}[-before].jpg` (tick 720, sniffing at z = 8.2; tick 10800, at z = 16). At dusk the shadow is a soft dark patch under its belly, between its legs and at the tail's root, touching the feet, with no acne on the rat or the ground; at night it hardly shows.
- Gate: `cargo nextest run -p alley` (and its ignored tests) passes, and clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- No engine change. The ~2 ms is the shadow layers the rat is in, redrawn in full each frame with their static casters; split static/dynamic shadow layers (ADR-0065's revisit) would take it away. Kept at that price: the frame stays well under budget, and the dusk shadow grounds the rat.

## Phase 70 — Alley: the package and its notes — **done** (2026-12-05)

**Goal**: the rest of alley M4's game-side work: a standalone build someone who has never seen the alley can run, as the campsite's M4 was (phase 40, ADR-0044). `NOTES.md` for a first-time player, the package built and its size checked, and the package run from its own directory with the repo's store out of reach.

- **`NOTES.md`**: a new "What to do" section says the errand in one paragraph (a small key opens the shutter, behind it the gate key, the gate onto the yard) without saying where the first key lies, how a click works (the cross, about 2 m reach, the line under it saying what a click will do), and that the first key is small brass on a red tag. The controls were checked against `engine-controller` and `errand.rs` (Shift jogs only while walking forward, now said). Every credit was checked against Poly Haven's API (names and authors of all 25 assets) and `assets-src/audio.toml` (9 Freesound sounds, CC0, authors and pages); nothing was wrong or missing. `Game::with_notes` already named it. — **done**
- **The package**: `cargo run --release -p alley -- package --out dist/alley` (`/dist/` was already gitignored). — **done**

**Definition of done**:
- Size: 447 files, 291 MB, 226 MB as `.tar.gz`. The binary is 29 MB, `scenes/` (the scene and its 13 prefab files) 0.7 MB, and `assets/` 429 of the store's 2,320 files, 262 MB of its 346 MB. The 1,891 files left out (84 MB) are the kit modules no wall places, named only by the kit libraries; every hash in the scene's own files is in the package, and the rat's second clip with it. What's in: 101 textures as 1K PNG (181 MB), the 9 sounds as WAV (49 MB), the two skies (17 MB) and the meshes. Nothing to trim game-side; the size is alley P15 (PNG instead of the sources' JPEG), already in the assets backlog, now with these numbers.
- Run from its own directory: copied to a scratch directory outside the repo and run with the repo hidden behind an empty tmpfs (`bwrap --tmpfs /home/.../weft`) and another `HOME`, from an unrelated working directory and from the package's own: `render` writes PNGs byte-identical to the repo's at ticks 60, 720 and 10800 (lamps off, on, and the night sky, which the night map from the tick-0 dump proves packaged), `test` passes at 60 and 600 ticks, `inspect` dumps 2,527 entities, `mix` writes 10 s, and `play --max-ticks 120` under `xvfb-run` with lavapipe's ICD exits 0.
- Gate: `cargo nextest run -p alley` (`notes_credit_every_fetched_asset` keeps `NOTES.md` in step with the manifests), clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- No engine change, no fixes needed: the package found nothing missing.
- The build at `dist/alley` is for the M4 play-test, the user playing it in a window; that's not done here.

## Phase 71 — Store JPEG sources as JPEG — **done** (2026-12-05)

**Goal**: the Now item pulled forward before the trail (*campsite P5, alley P15*). Import decoded every texture and stored it as an RGBA PNG, about 2.5× a JPEG source, so the packaged alley was 291 MB, 181 MB of it 101 1K textures. Store a JPEG as itself instead, with the same pixels on screen, and measure the alley's package before and after. See [ADR-0066](decisions/0066-jpeg-textures-stored-as-jpeg.md).

- **JPEG stored as its own bytes**: `store_texture_bytes` (`texture_import.rs`) is the one path for a loose image and for a glTF material's. A JPEG is checked to decode and stored byte for byte; anything else is decoded and stored as an RGBA PNG, as before, with its hash unchanged. — **done**
- **glTF images from their encoded bytes**: `gltf::import`, which decodes every image and drops the bytes, is replaced by `gltf::import_buffers` and `TextureImages`, which reads each image a material uses from a buffer view, a `data:` URI or a file beside the glTF, once per import. — **done**
- **One decode for the renderer**: `decode_texture` sniffs the signature (`TextureFormat`, PNG or JPEG) and decodes to RGBA8. `load_rgba_view` calls it; a blob in neither format is `ASSET_IMAGE_ERROR`. Old PNG stores load as before. — **done**
- **Both games migrated**: the stores rebuilt from their manifests and the download caches, and the scene, prefab and kit files moved to the new hashes (125 textures). — **done**
- Storing every source as-is, PNGs too, and recording the format in a header. — **rejected** (ADR-0066)

**Definition of done**:
- New `crates/engine-assets/tests/texture_formats.rs`: a loose JPEG is stored byte for byte under its own sha256; a JPEG blob decodes to the pixels its PNG re-encoding held; a PNG keeps its old hash (engine-cli's fixture store holds it), loose or in a glTF; a glTF's JPEG is stored as itself from a percent-encoded file path, a `data:` URI and a buffer view in a second buffer; a truncated JPEG fails the import with `ASSET_IMAGE_ERROR` and stores nothing; a blob that's neither is `ASSET_IMAGE_ERROR` naming it; `sniff` reads both signatures.
- New `crates/engine-cli/tests/jpeg_texture.rs`: `engine import` of a JPEG stores the file's bytes, and `engine render` of a cube textured with it is pixel-identical to one textured with its PNG re-encoding.
- Both games' main scenes, 1280×720 at ticks 60 and 900: the old binary on the old store and the new binary on the new store render byte-identical frames. So does the packaged alley at tick 60. All goldens pass unchanged.
- The re-fetch reproduces: the old engine re-imported both manifests into fresh stores holding every hash the scenes name, with the generated kit libraries unchanged. The new engine's re-import writes the new libraries, and its JSON maps each changed hash one to one (every one a PNG that became a JPEG).
- Measured (`<game> package --format json`, release):

  | | before | after |
  |---|---|---|
  | packaged alley | 291.2 MB, 447 files | 186.7 MB, 447 files |
  | its textures | 101 PNG, 180.8 MB | 95 JPEG, 66.1 MB, and 6 PNG, 10.2 MB |
  | packaged campsite | 122.2 MB, 55 files | 94.2 MB, 55 files |
  | its textures | 24 PNG, 43.6 MB | 24 JPEG, 15.7 MB |
  | alley store (`games/alley/assets`) | 346.1 MB, 2,320 files (343.3 MB rebuilt fresh, 2,313) | 232.9 MB, 2,313 files |
  | campsite store | 93.5 MB, 49 files | 65.5 MB, 49 files |

- Gate: `cargo nextest run --workspace` and the games' ignored tests, `cargo test --doc` on `engine-assets` and `engine-render`, clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- The decoder is `zune-jpeg`, which picks AVX2, SSE4.1 or scalar code at run time, and the JPEG is now decoded by the machine rendering rather than the one importing. All 139 JPEGs in both games' caches decode to the same pixels natively (AVX2) and under `qemu-x86_64-static -cpu Nehalem` (no AVX2) and `-cpu qemu64` (no SSE4.1). ARM isn't checked; ADR-0066's revisit.
- Decoding at upload costs what the PNGs did: 7.3 ms a texture for the alley's 95 JPEGs, 6.4 ms for its 101 PNGs before (release, one thread). Re-importing both games' manifests from the caches takes 13 s instead of 60 s.
- The alley's 10 textures that stay PNG are the 8 color and alpha maps the fetch merges (`restore_alpha`) and the rat's normal and roughness maps, which Blender writes as PNG. The fetch tooling needed no change: it calls `engine import`.
- The old live alley store held 7 blobs the fresh rebuild doesn't (2,320 files against 2,313), unreferenced leftovers of earlier imports. The stores are gitignored, so nothing was removed from git; the rebuilt stores replace them.

## Phase 72 — Third vertical slice scaffold: the trail — **done** (2026-12-05)

**Goal**: with the alley signed off at M4, start a third slice that pushes the engine where neither earlier one did: open terrain, foliage by the thousand and long views, a few hundred metres across. The user chose the setting (a hillside trail through woodland in daylight, walked in first person, CC0 assets, no water); M0 builds the hill with the engine as it is and logs what hurts. See [ADR-0067](decisions/0067-the-trail-as-the-third-vertical-slice.md).

- New `games/trail` crate: `engine_cli::Game` with the default scene, the store, a 1280×720 default, `trail mcp`, and `NOTES.md`; `main` is one line. No game components or systems: the controller is the engine's and the rest is scene data. — **done**
- Assets: `assets-src/polyhaven.toml`, 10 Poly Haven assets from the "pine_forest" collection: `fir_tree_01`, `fir_sapling`, `fern_02`, `rock_moss_set_01`/`02`, `dead_tree_trunk`, `tree_stump_01` as kits (`[asset.kit]`, written to `scenes/kit/*.toml`, the firs' twigs made cutouts), the `forest_leaves_04` and `forest_ground_04` ground scans, and `kloofendal_48d_partly_cloudy_puresky` at 2K. ~537 MB downloaded (488 MB of it `fir_tree_01`), a 792 MB store, gitignored like the other games'. — **done**
- `assets-src/hillside.py` (numpy, seeded, byte-reproducible, ~4 s): a 320 m × 400 m hill rising ~50 m, a ~555 m trail in four switchbacks up its steep middle, cut into a bench; the terrain and the trail's tread as glTFs imported into the store; 10,497 tilted boxes standing in for the ground's collider; walls; 732 firs with trunk cylinders, 1,095 saplings, 3,309 ferns, 489 rocks, 148 fallen trunks and 137 stumps, with colliders. It writes `scenes/hillside.toml` (a 4.7 MB prefab library) and `assets-src/trail.json` (the trail, every 5 m, for the tests). — **done**
- `scenes/trail.toml`: the eight hillside prefabs placed once each, the sky with `ground_albedo`, a shadow-casting sun at the map's sun, the player at the bottom of the trail facing up it with `step_height = 0.25`. 21,213 entities. — **done**
- `games/trail/ROADMAP.md`: milestones M0–M4 with "Unblocked when" lists, and a 19-item pain-point log with measurements, triaged into `/ROADMAP.md` (a new "Trail M1 blockers" group: mesh LOD and impostors, heightmap terrain with blended ground materials, distance haze; a Known issue for a lost GPU device panicking), the game, or accepted. — **done**

**Definition of done**:
- Baseline screenshots in `games/trail/screenshots/` (1280×720, tick 60), reviewed: `2026-12-05-baseline.jpg` (`trail render`, the start looking up the trail), `-switchback`, `-down`, `-top`, `-tread`. They read as a sunlit fir wood on a hill with a path up it, but a thinned one: the wood is cut to what a frame can afford (P5). The most visible problems: a paved-looking path with hard edges (P3), no haze on the far slopes (P10), the floor's tile banding at distance (P11).
- New `games/trail/tests/cli.rs` (the default scene and the controller in `inspect`, one shadow-casting sun, the generated prefabs over the kits with a collider for every fir, `run`, `test` passing its determinism check, the error envelope, `trail mcp`, every fetched asset credited) and `tests/walk.rs` (the start on the tread facing up; the steepest hairpin at a jog; jogging up and down the open slope over the boxes' seams; a fir's trunk and the east wall stop the player). The whole trail at a jog (`the_trail_can_be_jogged_from_the_bottom_to_the_top`) is ignored: ~25 s in release, minutes in debug. No GPU or store needed; CI runs them as is. `tests/play.rs` is the usual ignored windowed smoke test.
- Measured (release, radv on an RX 9060 XT, 1280×720, medians on a reused context): the start view 353 ms a frame (402 ms walking), 31.6 ms without the firs, 11.8 ms without them and the understorey; firs on a plane, 64 ms per 100. 9,203 drawables, 38 main draws for 7,385 instances. A tick 2.3–2.8 ms with ~12,000 fixed colliders. Scene load 0.38 s, first frame ~3.7 s.
- Gate: `cargo nextest run -p trail`, clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- The first wood, a fir every 6.5 m over the whole hill (1,370), took 654 ms a frame, and one frame of it hung the GPU: amdgpu reset the ring and wgpu panicked in `Device::poll` ("Parent device is lost") instead of returning an error (P6). The far wood was thinned to a tenth.
- Without `step_height`, the capsule stalled at a 4 m box seam on a 30° slope (P4).
- Every number in the log came from a temporary bench (a game example rendering on a reused context, the camera still or moving at walking pace), deleted before the commit: nothing in the engine reports frame time (P16).
- Not play-tested in a window here; at ~3 frames a second it's for looking around, not walking.

---

## Phase 73 — Mesh levels of detail — **done** (2026-12-05)

**Goal**: the first half of the trail's M1 blocker "Mesh LOD and impostors" (*trail P5*): distant copies of a mesh drawn with a fraction of its triangles, generated at import, so the fir wood stops costing ~0.45 ms a fir wherever it stands. See [ADR-0068](decisions/0068-mesh-lod-generated-at-import-and-chosen-by-screen-size.md).

- `engine_assets::lod`: up to four levels per mesh, ~1/4 the triangles each. Aggregate detail (≥256 pieces, median ≤16 triangles: needle cards, leaves) is pruned to a seeded, nested subset, each kept piece scaled about its centre to keep the total area (Cook et al. 2007); anything else is simplified with meshoptimizer (`meshopt` 0.7, normals weighted, seams kept). Switch sizes from one triangle per pixel and a one-pixel error at a 1080-pixel reference height, at least 0.8 apart. Pure, so re-imports store the same hashes. — **done**
- `engine import --lod` / `weft_import`'s `lod`: the levels in the fragment as `MeshRef.lod`, one sphere per kit node (or per file) so a fir's parts switch together; `parts[]` gains `triangles` and `lod`. `IMPORT_INVALID_OPTIONS` on a file that isn't glTF. Skinned parts get none. — **done**
- `MeshRef.lod = { center, radius, levels = [{ below, mesh?, tangent? }] }`, checked at load (`SCENE_COMPONENT_ERROR`) and by the renderer (`RENDER_INVALID_MESH_LOD`, also for levels on a skinned mesh). A level without a mesh draws nothing. — **done**
- Renderer: each level a kept drawable of its own (ADR-0058), so levels batch and instance like any mesh; the camera crossfades two levels over `below / 1.1` to `below · 1.1` with complementary dithered MSAA sample masks (the weight in the visible list's top 8 bits, three faded fragment entry points); shadow views switch outright from the camera's eye, light-probe faces from their probe's; a view's kept culling is keyed by its eye too. — **done**
- Stats: each pass's `levels` (instances per level) and `faded` (instances drawn dithered). — **done**
- Trail: `lod = true` on every `[asset.kit]` in `assets-src/polyhaven.toml` (`tools/asset-fetch/polyhaven.py` passes `--lod`), the kits re-imported. Fir a's twigs: 4.07 M triangles, then 1.02 M, 254 k, 63.5 k and 15.9 k, switching below screen sizes 1.87, 0.93, 0.47 and 0.23 (about 10, 20, 39 and 78 m). — **done**

**Definition of done**:
- New `crates/engine-render/tests/lod.rs`: each level draws exactly what its mesh alone draws (and the empty one nothing); near a switch both levels draw dithered, differently from either, the same every time, while the shadows draw one; a reused context draws each level and crossfade as a fresh one does, levels changed under a kept drawable included; a light probe captures the level its distance chooses; invalid levels and levels on a skinned mesh are `RENDER_INVALID_MESH_LOD`. `engine-cli/tests/import.rs`: a generated 4,096-triangle sphere imports levels with falling triangles and sizes, stored, in the fragment and the kit; pasted near and far it draws its mesh and its coarsest level; `--lod` on a WAV and six bad `lod` tables fail. `engine-mcp/tests/tools.rs`: `weft_import` takes `lod`. Six unit tests in `engine_assets::lod` (pruning's nesting and area, simplification, the switch rules).
- The campsite and the alley render byte-identically (`render` at their defaults, before and after); their stats only gain `levels` and `faded`.
- Measured on the trail, same 732-fir wood (release, radv on an RX 9060 XT, 1280×720, medians on a reused context): the start view 353 → 23.7 ms; along the second switchback 116 → 22.5 ms; down the hill 145 → 26.4 ms; near the top 321 → 28.3 ms; at the tread 17.9 → 15.4 ms. Walking up from the start (0.1 m a frame, the shadows redrawn every frame) 624 → 47 ms, and the frame-to-frame difference is the same with levels as without (mean 12.2 vs 11.9 per channel, max 12.8 vs 12.5): no frame pops. The start view's main pass: 8,082 instances in 197 draws, 762 at the full mesh, 2,057 / 3,039 / 760 / 1,464 at levels 1–4, 1,395 fading.
- Fir kit import 1.8 → 4.9 s (1.2 GB peak); the whole fetch's imports 10.4 s; the store 792 → 969 MB.
- Gate: `cargo nextest run -p engine-assets -p engine-render -p engine-cli -p engine-mcp -p campsite -p alley -p trail`, doc-tests for those crates, clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- meshoptimizer can't reduce 812,000 disconnected needle cards: it collapses cards to nothing and stops at its error limit with most of them left. Pruning is the method the shape asks for.
- A meshopt call with an empty lock slice read a dangling pointer and crashed; every call passes one `false` per vertex.
- Mid-distance firs look a little fuller and lighter than the full mesh at 1280×720. A 5× supersampled render of the full mesh (sky showing through the canopy region: 39% native, 30% supersampled, 34% with levels) says the levels are closer to the converged look: needle cards lose coverage to alpha-test mipmapping when small, and scaled-up cards don't.
- Without impostors a fir at its coarsest still draws ~20,000 triangles. With the wood at full density (1,399 firs) the start view is 32 ms, ~17 ms of which is the rest of the frame (terrain, sky, ~5 ms of CPU syncing 21,000 entities): impostors are next (ADR-0069).

---

## Phase 74 — Impostors, and the trail's full wood — **done** (2026-12-05)

**Goal**: the second half of the trail's M1 blocker "Mesh LOD and impostors" (*trail P5, P6*): the farthest copies of a detailed object drawn as a picture of it on one card, baked at import, so the trail's wood can go back to its full density. See [ADR-0069](decisions/0069-impostors-baked-at-import-as-the-last-level.md).

- `engine_assets::impostor`: a CPU bake of 8×8 views over the upper hemisphere (hemi-octahedral, horizon to zenith), each an orthographic capture of the level sphere, 256 texels across and 2×2 supersampled, on every core. Two 2048² PNG atlases: sRGB base color with coverage, and a linear normal (hemi-octahedral in its view's frame) with a visibility (the cosine-weighted share of the views in front of a texel that see it) and the depth. Uncovered texels are dilated from their neighbours. Pure, so re-imports store the same hashes. — **done**
- `engine import --lod` bakes one for each group (kit node, or file) of at least 20,000 triangles, not skinned, from each part's finest level under 300,000 triangles. It becomes the last level of the group's first part at screen size 0.237 (one texel a pixel at 1080 lines), with an empty last level on the other parts. Mesh levels within its crossfade margin are dropped. `parts[].lod.impostor` is `{below, color_hash, normal_hash, views}`. — **done**
- `LodLevel.impostor = { color, normal, views }`: the last level only, never with a `mesh`, 2–16 views. Checked at load (`SCENE_COMPONENT_ERROR`) and by the renderer (`RENDER_INVALID_MESH_LOD`). — **done**
- Renderer: an impostor is one more kept drawable (the entity's transform times the sphere, a shared four-vertex card, the atlases in the material's color and normal slots), so every far fir is one instanced draw.
  - `vs_impostor`/`fs_impostor`: the card faces the camera. Each fragment blends the four grid views around its direction, weighted by coverage, picks its mip from the card's derivative, and turns coverage into a dithered sample mask ANDed with the crossfade's. It's lit with the mesh path's `direct_light` and `image_based_lighting` at the depth-offset position, both scaled by the visibility.
  - `vs_impostor_shadow`/`fs_impostor_shadow`: the card faces the light, with a dithered coverage test, and writes `frag_depth` from the baked depth, so a crown shades its own far side.
  - Impostors stay out of light probes. — **done**
- Trail: the wood back at full density (`FIR_FAR_KEEP = 1.0` in `assets-src/hillside.py`: 1,399 firs, one every 6.5 m or more over the whole hill), the kits re-imported. Impostors for the three firs, the three saplings, the fallen trunk and the stump. `tools/asset-fetch/polyhaven.py` writes integers as integers (`views = 8`, not `8.0`). — **done**

**Definition of done**:
- Tests:
  - New `crates/engine-render/tests/impostor.rs`. A baked box's impostor draws at its level instead of the mesh, covers as much of the frame within 20%, looks closer to the mesh than to nothing, and casts a shadow (and not when `casts_shadow = false`). Near the switch it crossfades with the mesh, deterministically. A reused context draws a sweep of distances as fresh ones do. An impostor with a mesh, before the last level, or with one view is `RENDER_INVALID_MESH_LOD`.
  - `engine-cli/tests/import.rs`: a 43,264-triangle sphere imports an impostor (8 views, square atlases in the store, every level switching before it, in the fragment, the same hashes twice), and pasted far away it draws it. Three more bad `lod` tables fail the load.
  - Two unit tests in `engine_assets::impostor`: the grid covers the hemisphere, and a quad bakes to its color, coverage, decoded normal and full visibility, deterministically.
- The campsite and the alley render byte-identically to Phase 73, with the same stats.
- Measured on the trail at full density (1,399 firs; release, radv on an RX 9060 XT, 1280×720, medians on a reused context), levels alone → levels and impostors:

  | View | Levels alone | Levels and impostors |
  |---|---|---|
  | Start | 40.8 ms | 20.2 ms |
  | Switchback | 29.4 ms | 24.6 ms |
  | Down | 28.8 ms | 25.1 ms |
  | Top | 38.1 ms | 23.9 ms |
  | Tread | 15.2 ms | 15.2 ms |
  | Walking | 70.3 ms | 47.4 ms |

  The M0 scaffold's 732-fir wood took 353 / 116 / 145 / 321 / 17.9 ms and 624 ms walking. Walking, the frame-to-frame difference stays even (mean 12.87, max 14.57 per channel): nothing pops. The start view's main pass is 5,743 instances in 116 draws, 519 fading.
- Store and import:
  - The trail's referenced store is 600 MB at M0, 786 MB with levels and 811 MB with impostors. 8 impostors are 16 atlases, 36 MB, and fewer levels are kept.
  - The fir kit's import takes 1.8 s at M0, 4.9 s with levels and 6.0 s with impostors (1.2 GB peak). The whole fetch takes 12.4 s.
- Screenshots, reviewed: `games/trail/screenshots/2026-12-05-impostors.jpg` (`trail render`), `-switchback`, `-down`, `-top` and `-tread` (the bench's views). The M0 `2026-12-05-baseline*.jpg` are kept.
- Gate: `cargo nextest run -p engine-assets -p engine-render -p engine-cli -p engine-mcp -p campsite -p alley -p trail`, doc-tests for those crates, clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- The first look was 20–30% brighter and greener than the meshes. The impostor has only its outer surface, lit as if open to the sky and sun, while a mesh crown's visible needles are mostly inner ones in each other's shade.
  - Baking the material's occlusion map (Poly Haven's ARM) times the visibility into the ambient light matched a front-lit view, but backlit firs turned near black.
  - The visibility on both the sun and the ambient, with no occlusion map, comes closest to a 3× supersampled render of the meshes at every view (the start view's crown band, mean sRGB 69/71/60 against 71/72/56).
- Coverage-preserving mips (ADR-0048) made impostors solid at a distance: they're for an alpha test, and an impostor's coverage is a dithered fraction. Impostor atlases get plain mips.
- An impostor at first cast a flat card's shadow and wasn't shaded on its far side. `frag_depth` from the baked depth fixed both.
- The four-view blend is soft near the switch, and crowns read a little fuller and greener than a native-resolution mesh render. That's closer to a supersampled one, where thin needle cards don't drop out. A look to confirm in play (trail P20).
- Measured with a temporary bench (a game example on a reused context), deleted before the commit.

## Phase 75 — Heightmap terrain with blended ground layers — **done** (2026-12-05)

**Goal**: the trail's second M1 blocker, "Heightmap terrain with blended ground materials" (*trail P1, P3, P11; campsite P11*): the hill drawn from a heightmap, painted with several ground materials blended by masks, with a macro variation to break the tiling, so the path is worn into the floor instead of laid on it. The heightfield collider was planned for M2 (*P2, P4, P7*), but it was pulled forward. The terrain made the box fit obsolete, and keeping 10,000 boxes in step with the new surface would have meant porting the box fit only to delete it a milestone later. See [ADR-0070](decisions/0070-heightmap-terrain-with-blended-ground-layers.md).

- **The heightmap.** `engine_assets::heightmap` stores heightmaps and holds `TerrainGrid`, the one triangulation (rapier's cell diagonal) with `height_at`/`normal_at`.
  - `engine import --heightmap` (`weft_import`'s `heightmap`) stores a 16-bit grayscale PNG byte for byte and widens 8-bit gray to 16 bits. The fragment is a ready entity, and the response adds `heightmap_hash` and `heightmap_samples`.
  - Errors: `ASSET_HEIGHTMAP_ERROR`, and `IMPORT_INVALID_OPTIONS` with another layout option. — **done**
- **`Terrain`** (`engine-types`, registered, requires a `Transform`). Its fields are `heightmap`, `size`, `height_range`, 1–8 `layers` and `macro_variation`, plus `casts_shadow`, `in_light_probes` and `visible`.
  - A layer has a `color`, texture, normal, ARM and height textures, `roughness`, `normal_scale`, `tile`, `mask` and `height_blend`.
  - Load checks give `SCENE_COMPONENT_ERROR`. — **done**
- **Collider.** `ColliderShape::Terrain` is a rapier heightfield from the same grid, with `FIX_INTERNAL_EDGES`. It reads the heightmap through the `AssetsDir` resource.
  - It needs a `Terrain`, a fixed body, scale 1 and no offset (`PHYSICS_INVALID_COLLIDER`).
  - Without a store it fails with `PHYSICS_NO_ASSET_STORE`, and a bad heightmap fails with its asset code. — **done**
- **Renderer, geometry.** `terrain.rs` cuts the grid into 64-cell chunks, each with up to five levels as `LodBand`s chosen by a one-pixel screen-space error. Skirts run along interior edges.
  - Geometry is shared per heightmap and extent, and dropped when unused.
  - `DrawableCache` walks a second `(Transform, Terrain)` query, its spans keyed by entity and kind.
  - Scaled or non-finite transforms fail with `RENDER_INVALID_TERRAIN`. — **done**
- **Renderer, shading.** `terrain.wgsl` is its own shader module: main, faded and probe-capture entry points.
  - Shadows go through the shared depth-only pipeline.
  - The layer texture arrays plus a mask array and a smooth-normal `Rgba16Float` texture.
  - Layers are laid over one another by mask with height blending, sampled with explicit gradients.
  - A turned 0.29× anti-tiling sample, and integer-hashed value noise at 23 m and 61 m for the macro variation.
  - Lit by the meshes' `direct_light` and `image_based_lighting`. — **done**
- **Stats:** `terrain_chunks`. Chunks count in `drawables` and in each pass like entities. — **done**
- **Trail.** `assets-src/hillside.py` now writes the following instead of the terrain mesh, the tread and the 10,497 boxes:
  - a 641 × 801 heightmap (0.5 m, `assets-src/hillside-height.png`, committed)
  - three masks at 0.25 m: needles under the firs and in drifts, rocky ground on slopes of 18–25° and around boulders, and the path with a noisy edge
  - two more Poly Haven ground scans (`forrest_ground_03`, `rocky_trail`)
  
  Props are placed on `Hill.height`, the engine's triangulation of the 16-bit heights. — **done**

**Definition of done**:
- Tests:
  - New `crates/engine-render/tests/terrain.rs`:
    - layers paint where their masks lay them, the same twice;
    - a hidden terrain draws nothing and casts nothing, and `casts_shadow = false` casts nothing;
    - far chunks draw coarser levels, and a reused context matches fresh ones over three views;
    - a scaled terrain, a missing heightmap and no layers fail by code.
  - Unit tests:
    - `engine_render::terrain` (3): chunks and neighbours, exact plane levels, level 0 equal to the grid with skirts on interior sides;
    - `engine_assets::heightmap` (3);
    - `engine_types::terrain` (2);
    - `engine_physics` (2): a ball rests at the grid's height on a slope, and a terrain collider missing what it needs fails.
  - `engine-cli/tests/import.rs`: a heightmap imports, draws as 4 chunks and a ball rests on it. Bad imports are structured errors. `engine-mcp/tests/tools.rs`: `weft_import` takes `heightmap`.
  - The trail's tests run against a temporary store holding the heightmap. The whole-trail walk passes in ~5 s in release and ~35 s in debug, down from ~25 s and minutes.
- Measured on the trail, before → after (release, radv on an RX 9060 XT, 1280×720, medians on a reused context):

  | | Mesh ground and boxes | Terrain |
  |---|---|---|
  | Load | 0.438 s | 0.219 s |
  | Entities | 24,535 | 14,037 |
  | Colliders | 12,626 | 2,130 |
  | Tick (median) | 2.42 ms | 0.335 ms |
  | Start view | 20.5 ms | 21.1 ms |
  | Switchback | 26.4 ms | 26.9 ms |
  | Down | 24.0 ms | 24.4 ms |
  | Top | 24.8 ms | 25.2 ms |
  | Tread | 24.5 ms | 25.3 ms |
  | Walking | 48.3 ms | 49.4 ms |
  | Drawables | 11,907 | 12,035 (130 chunks) |
  | `hillside.toml` | 4.65 MB, 19,310 lines | 1.80 MB, 8,816 lines |
  | Referenced store | 811.0 MB | 811.8 MB |

  `trail inspect --ticks 1` takes 1.19 → 0.76 s. The terrain holds ~105 MB of GPU textures (*trail P23*).
- Screenshots, reviewed: `games/trail/screenshots/2026-12-05-terrain.jpg`, `-switchback`, `-down`, `-top` and `-tread`, from the same views as the earlier sets, which are kept.
  - The path reads as trodden earth and gravel worn into the floor, with a broken edge.
  - Needles gather under the firs, and rocky ground shows on the steepest slopes and around boulders.
  - The far slopes no longer band.
- The campsite and the alley render byte-identically to Phase 74.
- Gate: `cargo nextest run` for the touched crates and the three games, doc-tests, clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- `forest_ground_05` was tried for the path and read as smooth mud, so the path keeps `forest_ground_04`.
- The first needle mask covered 68% of the hill in pale patches. It was tinted darker and its drifts cut to ~30%.
- The first rocky mask was too large and grey. Its slope threshold was raised and the ring around boulders shrunk.
- These look choices are logged as *trail P25*.
- `step_height` stays 0.25 for roots and stones, though the seams that needed it are gone (*P4*).
- Measured with a temporary bench (a game example on a reused context), deleted before the commit.

## Phase 76 — Distance haze — **done** (2026-12-05)

**Goal**: the trail's last M1 blocker, "Distance haze" (*trail P10*): aerial perspective, height and distance fog toward the sky's color, so the far slopes and the far wood recede. Off by default, so the campsite and the alley render byte-identically. See [ADR-0071](decisions/0071-distance-haze-as-analytic-height-fog-per-fragment.md).

- **Settings.** `EnvironmentSettings::haze`, a `Haze` in `engine-types` (`density`, `height_falloff`, `base_height`, `start_distance`, `color`, `sun_scatter`, `sun_anisotropy`), read from `[environment.haze]`.
  - `HazeColor` is `"sky"` or a linear `[r, g, b]`, both ways in serde. `Haze::OFF` (density 0) is the default.
  - The world dump's `environment.haze` always has all seven keys, and a system's write shows there. — **done**
- **Validation.** A malformed table (an unknown key, a bad `color`) is `SCENE_PARSE_ERROR` at load. A bad value is `RENDER_INVALID_ENVIRONMENT` at render, naming `haze.<field>`, since a system can write one too. — **done**
- **The sky's color.** `ibl::haze_sky`: a 48 × 5 table per map (and per fallback gradient) of the upper hemisphere at 0°, 10°, 25°, 45° and 90°, vMF-blurred (κ = 64) over a 128-wide downsample, built with the IBL. Each frame `haze_sky_table` turns and weights the two maps' tables as the IBL does into a 24 × 5 world table in the lighting uniform. An explicit color fills it. — **done**
- **Shading.** `apply_haze()` in `pbr_fragment.wgsl`: the height fog's optical depth integrated in closed form past `start_distance` (a series near level, exponents clamped to ±80), inscatter from the sky table plus the sun's irradiance × `sun_scatter` × a Henyey–Greenstein lobe.
  - It ends every main-pass entry point (opaque, cutout, blend after its alpha multiply, faded twins, skinned), the terrain's two and the impostor's.
  - Particles multiply their light by the transmittance at their centre, in the vertex shader, with no inscatter.
  - The sky, the shadow views and the light-probe captures aren't hazed. — **done**
- **Off is byte-identical.** The haze code sits behind `override HAZE: bool`. The main-pass pipelines, the frame tables and the interned pipeline ids are keyed by `(samples, haze)`. — **done**
- **Trail.** `scenes/trail.toml` turns it on: `density = 0.0008`, `height_falloff = 0.015`, `base_height = 0`, `start_distance = 20`, `sun_scatter = 0.2`, `color = "sky"`. — **done**

**Definition of done**:
- Tests:
  - New `crates/engine-render/tests/haze.rs` (9): density 0 is byte-identical to no table; a level ray's transmittance is `exp(−σ(d − start))`; a climbing ray's is the exact integral; every alpha mode fades to the haze color; `"sky"` haze takes the environment's color; the sky is unhazed and a far wall meets it; particles are dimmed with nothing added; bad values fail by code; a reused context follows the haze on and off like fresh ones.
  - `engine-render/tests/terrain.rs`: haze fades a terrain like any surface. `impostor.rs`: thick haze hides a far impostor.
  - New `crates/engine-cli/tests/haze.rs` (3): `render` hazes the far cube and leaves the near one exactly, with a map and without; `inspect` shows the haze in full; bad settings fail with stable codes. `environment_crossfade.rs`'s round trip writes the dumped haze back. `engine-mcp/tests/world_dump.rs` checks the 16 environment keys and the default haze.
  - Unit tests: `Haze`'s color both ways (`engine-types`), the haze table and its lookup (`ibl`, 2), the turned and weighted frame table (`gpu`), and the dump's `haze` and a write of it (`engine-core::inspect`).
- Measured on the trail (release, radv on an RX 9060 XT, 1280×720, medians of 15 frames on a reused context, two runs each):

  | View | Haze off | Haze on |
  |---|---|---|
  | Start | 21.1 ms | 21.4 ms |
  | Switchback | 26.6 ms | 27.6 ms |
  | Down | 25.8 ms | 26.2 ms |
  | Top | 24.5 ms | 25.1 ms |
  | Tread | 15.6 ms | 15.5 ms |
  | Walking | 44.6 ms | 45.0 ms |

  At Phase 75's bench framings (start, switchback, down, top, tread) it's +0.5, +0.9, +0.6, +0.7 and 0.0 ms, walking +0.6 ms. The first frame with haze builds a second set of main pipelines, lost in the first frame's load.
- Screenshots, reviewed: `games/trail/screenshots/2026-12-05-haze.jpg` (`trail render`), `-switchback`, `-down`, `-top` and `-tread`. The earlier sets are kept.
  - The far wood and the far slopes lift toward the sky's pale blue, most where the ground falls away (`-down`, `-top`). The near ground, the path and the shade at the player's feet are unchanged, and the tread view, all within 20 m, has none.
  - The `-down`, `-top` and `-tread` views are the impostor set's framings; the terrain set's three were framed differently, so those compare against the impostor set and against haze-off renders of the same views.
- The campsite and the alley at ticks 60 and 400 render byte-identically to Phase 75.
- Gate: `cargo nextest run` for the touched crates and the three games (698 tests), doc-tests, clippy `-D warnings` and fmt are clean.

**Implementation notes**:
- With haze behind a uniform branch only, campsite and alley frames differed from Phase 75's by one LSB in 1–3 pixels: radv's code generation moved around the never-taken code (`if (true)` showed the same thing). The pipeline-overridable constant fixed it. Then a reused context kept drawing with cached haze-less pipelines after haze came on, until the frame tables and interned ids were keyed by haze too.
- The specular cube's blurriest mip was the obvious source for the inscatter, but its lower half is the ground (`ground_albedo` zeroes the map below the horizon) and its blur reaches across the horizon, so the horizon would come out darker than the sky just above it. The table blurs the upper hemisphere only.
- Without `start_distance`, a haze thick enough to show at 200 m veiled the shadows at the player's feet. The trail keeps the first 20 m clear.
- Density was tried at 0.0015, 0.0012, 0.001 and 0.0008. 0.0015 read as fog in the wood 100–200 m off; 0.0008 is the subtle one. Logged as *trail P26*, with the unshaded haze as *P27*.
- Measured with a temporary bench (a game example on a reused context, `HAZE=0` turning it off), deleted before the commit.
