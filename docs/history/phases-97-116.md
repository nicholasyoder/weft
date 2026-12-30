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
