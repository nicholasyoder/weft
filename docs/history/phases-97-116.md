# History: phases 97–116 — Hiker M1

Part of the [build log](README.md).

---

## Phase 97 — A third-person controller and camera, with shape-casts — **done** (2026-12-30)

**Goal**: the fourth Hiker M1 blocker (*hiker P9, P11, P14, P18, P19*). A third-person body, gait choice and orbit camera in the engine, beside the first-person controller, the camera kept out of geometry by a sphere cast; shape-casts in `PhysicsState` and Lua. The sandbox's and the hiker's game-side copies retire. See [ADR-0090](../decisions/0090-a-third-person-controller-and-camera-beside-the-first-person-one.md).

- **Shape-casts** (engine-physics): `PhysicsState::cast_shape` sweeps a `CastShape` (sphere, or a capsule upright before its rotation) and returns the first `ShapeHit { entity, distance, point, normal }`, skipping sensors and an `exclude` body like `cast_ray`. A bad query is the new `PHYSICS_INVALID_QUERY`. — **done**
- **Queries from a body's first tick**: a newly registered body, and a collider reshaped or moved by a live edit, goes into the broad phase at once (`set_aabb`) instead of at the next step. — **done**
- **Lua**: `engine.shape_cast(shape, origin, direction, max_distance)`, `{id, distance, point, normal}` or nil, the caller's body skipped. — **done**
- **Shared controls** (engine-controller `common.rs`): one input read, one steering and one ground probe for both controllers. Either one, not grounded and not rising, sweeps its own shape 7 cm down before steering, so a body placed just over the ground stands from its first tick (P19). — **done**
- **`ThirdPerson`** and the `third_person` system: camera-relative WASD, Shift runs whichever way, the facing turns toward the travel (and takes the clip's turn under root motion), a carried `model` placed and turned on the body, `velocity` what got through, `blocked` from a 12 cm head-on probe (P14). `CONTROLLER_UNKNOWN_MODEL` for a model naming nothing or the body. — **done**
- **`Locomotion`**: the gait choice moved out of the hiker. Idle, walk, run and optional starts and stops by clip name, starts and stops handed over when they end (`clip_info`), walk ↔ run in step, stops begun in step within a window, blocked to the idle, the loops' playback from the asked speed. `ANIMATION_UNKNOWN_CLIP` for a name not in the set. — **done**
- **`ThirdPersonCamera`** and `third_person_camera`: mouse and arrow look with a pitch range, wheel zoom eased, a 0.2 m sphere swept from the pivot along the boom, pulled in at once and let out eased (P11, P18), at rest exactly. — **done**
- **Registry**: the three components and two systems are built-ins. `require` takes alternatives (`"FirstPerson|ThirdPerson"` for `MovedBy`); each controller excludes the other's matching component; `Scatter` excludes both new ones. — **done**
- **The games move on**: the hiker's `src/hiker.rs` and `src/orbit.rs` and the sandbox's `player_control`, `camera_follow` and `camera_look` are deleted (with their tests), their scenes rewritten onto the built-ins, the sandbox's scripts querying `ThirdPerson`. The hiker's player now starts 1.5 cm over the trail rather than 35 cm. — **done**

**Definition of done**:
- Tests: `engine-physics` unit tests (sphere and capsule sweeps, exclusion, every invalid query), `engine-script/tests/host.rs` (a sphere and a capsule swept past the caller, the shape and query errors), `engine-controller/tests/third_person.rs` (11: P19's first tick, camera-relative movement and facing, running every way, a wall's zero velocity and `blocked`, exact rest, the camera's placement, pull-in and eased let-out, eased zoom, the pitch clamp, the model's placement, the unknown model, the gait choice with blocked and an unknown clip), `engine-cli/tests/third_person.rs` (through the real CLI: inspect of the carried model and the camera pulled in by a pillar, a Lua sweep, `test` at rest, every load and tick error), `engine-scene`'s alternatives test, `games/sandbox/tests/player.rs`, and the hiker's `walk.rs` and `cli.rs` on the new components (P19 asserted: the first tick's ask is at the ground's acceleration).
- Gate: `cargo nextest run --workspace` (1,156 tests), doc-tests, clippy `-D warnings` and fmt are clean.
- To judge in play: the hiker's turn rate (9 rad/s), the camera's let-out (0.3 s), zoom ease (0.12 s) and sphere (0.2 m), the blocked probe (12 cm, ~37° of head-on), the fades (0.25 s, 0.1 s in step); the sandbox's speeds (6 and 9 m/s), acceleration (60) and turn rate (15).

**Implementation notes**:
- P19 needed the broad-phase change: rapier refreshes its BVH only in a step, so on tick 0 nothing loaded with the scene was visible to a query. With it, `root_motion.rs`'s start test sees the floor on its first tick, the capsule beginning inside its skin, and covers ~7% less of the clip's motion; its tolerance went from 0.94 to 0.92.
- The yaw wraps only past ±π, so a scene's yaw reads back as written.
- All the input both controllers use is read in their own systems, and the camera's look and zoom are component state in the dump: input in recordings, next, only needs to supply one `Input` a tick.
- The hiker's walk test's planted-toe check now needs three ticks in a row under the threshold: a toe still landing at the stop read as a slide.

## Phase 98 — Input in recordings — **done** (2026-12-30)

**Goal**: the fifth Hiker M1 blocker (*hiker P15*). A headless run of held keys and mouse motion by tick, so `test`, `render` and MCP can replay a walk: for judging foot-slide and turns from screenshots and pinning them in tests. See [ADR-0091](../decisions/0091-input-in-recordings-spans-of-held-keys-and-motion-by-tick.md).

- **The form** (engine-cli `recording.rs`): a recording is TOML (JSON when named `.json`). `[[inputs]]` entries hold `hold` keys and `buttons` from tick `at` for `for` ticks, or move the `mouse` (`[dx, dy]`) and `scroll` by an amount each tick. A tick's `Input` is every entry covering it unioned (motion and scroll added). A tick no entry covers holds nothing, and so does every tick past the end. Unknown fields are refused, and `scene` resolves against the recording's directory. — **done**
- **Every batch tick gets its `Input`**: one step path, `step_recorded`, puts the tick's `Input` in `Resources` (replacing the last, so motion never repeats) and hands it to scripts. Without a recording it's empty, which every reader already read as no input. — **done**
- **The operations**: `recording` on `run`, `test`, `render` and `mix`, beside `inspect` and `replay`. Its seed and ticks are defaults that a request's replace, and responses carry `recording`. `run --watch --recording` rereads the recording each run and watches it and its scene. A scenario recording given to `run`, `render` or `mix` is `RECORDING_INVALID_SOURCE`. — **done**
- **The CLI's explicit arguments** (`Given`): a subcommand's arguments that came from defaults reach the request as `None`, so a recording's seed and ticks apply and a game's default scene doesn't conflict with `--recording`. `inspect --recording` no longer ignores `--seed` and `--ticks`. Without a default scene, `run`, `render` and `mix` require a scene or `--recording`. — **done**
- **Errors**: `RECORDING_INVALID` for an input entry (`context.field` like `inputs[2].at`, `entry`); the new `RECORDING_UNKNOWN_INPUT` (`name`, `available`); `RECORDING_PARSE_ERROR` with `context.line`. — **done**
- **Key names in one place**: `KeyCode::from_name`/`name`/`names` and `MouseButton`'s, in engine-types. Lua's `engine.key_held`/`mouse_held` use them. — **done**
- **The hiker's walk**: `games/hiker/recordings/walk.toml` (W from standing, the camera turned 45° left over ticks 100–129, let go at tick 210). `tests/recording.rs` pins its gaits, its turn and its planted toes. The `m1-walk`, `m1-turn` and `m1-stop` screenshots were rendered from it. — **done**

**Definition of done**:
- Tests: engine-cli `recording.rs` units (overlapping spans and their end, the directory-relative scene, every bad entry by field, parse lines in TOML and JSON), `cli.rs`'s explicit-argument test, `tests/recording_inputs.rs` (through the real `engine`: a first-person walk and turn, motion each tick's own (ten ticks of 20 counts = one of 200), seed and ticks replacing the recording's, a script reading the keys tick by tick, `test`/`render`/`mix` with a recording, every error), `tests/parity.rs` (ten more cases with recordings, CLI and MCP identical), `tests/diagnostics.rs` (an input past the last tick), engine-types' name round trip, and the hiker's `tests/recording.rs` (start → walk → stop, the camera turned by exactly 675 counts and the body after it, planted toes ≤ 0.3 m/s straight and < 0.48 m/s in the turn, the stop ending at rest; `hiker test --recording` deterministic to tick 300 and equal to the Rust run).
- Gate: `cargo nextest run --workspace` (1,170 tests), doc-tests, clippy `-D warnings` and fmt are clean.
- Screenshots (1280×720, release, `hiker render --recording recordings/walk.toml --ticks N`): `games/hiker/screenshots/2026-12-30-m1-{walk,turn,stop}.jpg` at ticks 90, 112 and 330.

**Implementation notes**:
- A planted toe slides 0.25 m/s at most walking straight, and 0.41 m/s in the 45° turn (0.48 at 89°). The model is spun about its origin with a foot down (hiker P21).
- Every frame is taken from behind, so the turn reads as the world turning (P22). Turning 90° either way at the trail's start walks out to the terrain's edge (P23), so the recording turns 45°.
- clap fills in defaults before the request is built, so the CLI reads each argument's value source (`ValueSource::CommandLine`) rather than changing the flags' types. `--help` still shows the defaults. A game's default scene still fills `scene` in clap, so it has to be dropped when not given, or it would conflict with `--recording` in the operation.

## Phase 99 — The raised view's frame: shadow layers kept by their casters, and a detail setting — **done** (2026-12-30)

**Goal**: the last Hiker M1 blocker (*hiker P16*). The hiker's third-person view at the trail's start cost about twice the trail's first-person frame (GPU 27.5 against 14.4 ms in a window), none of it the character. Find which casters and meshes the raised view adds, and fix what's the engine's. See [ADR-0092](../decisions/0092-a-detail-setting-for-levels-of-detail-and-shadow-layers-kept-by-their-casters.md).

- **Measured**: the higher, farther eye isn't the cause. At the trail's 60° the hiker's pose costs 13.3 ms offscreen against the trail's 12.35. Two causes instead: every sun cascade redrawn every tick in a window (offscreen renders, with no ticks between frames, couldn't show it), and the hiker camera's 50° view, which moves every level switch out 1.24×, mostly the firs' alpha-tested needle cards (meshes 9.5 → 14.1 ms). — **done**
- **Shadow layers dirtied only by casters**: a changed drawable dirtied every layer it overlapped even when hidden or casting nothing, so the idling hiker redrew all four cascades each tick. `LayerWatch` now records whether each drawable casts, and only one that casts, before or after the change, dirties a layer. — **done**
- **Receivers clip the sweep by every plane at once** (ADR-0076 amended): a caster was kept if its swept sphere was inside each plane at its start or end, one plane at a time, which kept a caster near the camera in every cascade though its shadow passes under the far ones. The segment is now clipped by all six planes, on the CPU and in `cull.wgsl`. Still conservative: the trail's frames are byte-identical. Window-like GPU frame 27.5 → 24.1 ms, shadows 10.1 → 6.6. — **done**
- **A detail setting**: `engine_render::Detail`, a number or `resolution` (the frame's height over 1,080), multiplies every screen size mesh levels, impostors, terrain chunks and scatter cells are chosen by, in the camera's view and its shadow views (sun cascades still cast no level finer than their texels resolve; probes unchanged). `render --detail`, `weft_render`'s `detail`, `play --detail`, `RenderContext::set_detail`; reported as `detail` in `render`'s JSON; `RENDER_INVALID_DETAIL` otherwise. Not a scene key and not in the dump. 1 by default, byte-identical to before. — **done**
- **A game's default detail**: `Game::with_detail`, shown in `--help` and the MCP instructions. The hiker ships at 0.8 (the user's choice, keeping the 50° framing): offscreen standing at the start 17.3 → 11.9 ms, under the trail's 12.3. — **done**
- **Tried and reverted**: an import ceiling drawing no level with more triangles than the 1080p screen's pixels (fir a's twig 4.07M → 1.02M). It saved 3 ms walking past a fir, but kept a quarter of the needle cards drawn twice as long, visible looking up from within ~10 m; the user chose to revert it. A finest level simplifying each card is in the assets backlog. — **reverted**

**Definition of done**:
- Tests: `shadows.rs` (moving a non-casting or hidden mesh redraws no layer, a caster that stops casting redraws its layers; a caster whose sweep passes under a slice doesn't reach it, which the old test accepted), detail parsing, a GPU test that detail changes the levels chosen (GPU and CPU culling, reused context), four parity cases, `game_registry.rs` (a game's default detail checked when used, a request's winning), the hiker's `render_and_play_default_to_detail_0_8` and MCP instructions line.
- Measured (release, radv on an RX 9060 XT, 1280×720, `--frames 30`, medians of 5): trail start 12.31 → 12.30 ms (moving 21.14 → 21.13); hiker start 17.35 → 17.33 at detail 1, 11.93 at 0.8 (moving 27.34 → 20.01 at 0.8).
- Gate: `cargo nextest run` on engine-render, engine-cli, engine-mcp, hiker, sandbox, trail (686 passed), clippy `-D warnings` and fmt clean.

**Implementation notes**:
- Cascade 1 still redraws every tick with the hiker idling: its body's bounding sphere (0.94 m) really can reach that cascade's band. Per-joint bounds for the dirt test are in the ADR's revisit list.
- The near fir's twig draws its 4M-triangle finest level within ~12 m and its 1M level to ~24 m: at any switch distances, near trees dominate, which a per-card simplified level would address.

## Phase 100 — Render from another viewpoint (`--camera`) — **done** (2026-12-30)

**Goal**: the fourth Hiker M2 blocker (*hiker P22*). Render any scene or recording from an alternate viewpoint without editing the scene file, so turns and foot placement on slopes can be judged from the side rather than only from behind the character. See [ADR-0093](../decisions/0093-render-from-another-viewpoint.md).

- **`RenderCamera` in `engine-render`**: `RenderCamera::Named(String)` selects a `Camera` entity by `SceneName` (even in a multi-camera scene); `RenderCamera::View { position, target, relative_to, fov_y_degrees }` overrides the viewpoint while inheriting optical/post settings (`exposure`, `tonemap`, `msaa`, `bloom`, `near`, `far`, `shadow_distance`, and `fov_y_degrees` unless overridden) from the scene's camera (or standard defaults when none). `relative_to` adds a named entity's final `Transform.position` in world space so a side view tracks a moving character while keeping turns readable. Configured via `RenderContext::set_camera` and `FrameRepeat.camera`, never mutating the world. — **done**
- **CLI and MCP (`render --camera` / `weft_render`'s `camera`)**: `CameraParam` accepts a camera name, shorthand `[entity:]px,py,pz@tx,ty,tz[@fov]` (with `allow_hyphen_values = true` on clap for negative coordinates), or a JSON object `{position, target, relative_to?, fov_y_degrees?}`. `render`'s JSON adds `camera` when given. — **done**
- **Errors**: `RENDER_UNKNOWN_CAMERA` (`context.camera` + `context.available`, or `context.relative_to`) for a missing or ambiguous camera or `relative_to` anchor; `RENDER_INVALID_CAMERA` (`context.entity = "<camera>"`) for malformed or non-finite specs, `position == target`, or out-of-range FOV. — **done**

**Definition of done**:
- Tests: `engine-render` `camera.rs` parsing/validation units, `extract.rs` tests for named cameras, post-setting inheritance, `relative_to` ignoring entity rotation, camera-less worlds, and unknown/ambiguous errors; `engine-cli/tests/parity.rs` (9 new CLI/MCP parity cases covering every form and error); `engine-cli/tests/render.rs` GPU pixel test proving named cameras differ and match explicit world and `relative_to` viewpoints byte-for-byte.
- Visual verification on Quadro RTX 5000: side-view render of `hiker` on the trail hillside using `--camera hiker/body:2.8,1.2,0@0,0.9,0`.
