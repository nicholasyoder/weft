# History: phases 97–117 — Hiker M1 to M4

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

## Phase 101 — Corner-safe step-up and `CharacterSettings` on the body — **done** (2026-12-30)

**Goal**: the third Hiker M2 blocker (*campsite P24*, [ADR-0036](../decisions/0036-character-settings-and-half-space-ground.md) revisit). Replace rapier's `handle_stairs` (which lifts a capsule and pushes it into a box when sliding past a vertical corner) with a corner-safe swept step-up pass, and move `CharacterSettings` from per-call onto an engine-owned body component shared by `FirstPerson`, `ThirdPerson`, and any custom character controller. See [ADR-0094](../decisions/0094-corner-safe-step-up-and-character-settings-on-the-body.md).

- **Corner-safe step-up** (`engine-physics` `character.rs`): disabled rapier's `autostep` and added `try_step_up` — swept Lift, horizontal Slide (with `max_slope_climb_angle = 0` and `snap_to_ground = None`), Settle, world contact-height and overlap checks, and a walkable-landing lookahead probe. Tall walls and vertical box corners make no extra progress at the lifted pose and exit with zero lift and zero penetration; over-height stones (e.g. campsite's 28.9 cm `stone_2` under a 25 cm step) fail the contact-height and lookahead checks; stairs, ledges, and narrow roots within `step_height` climb smoothly. — **done**
- **`CharacterSettings` on the body** (`engine-physics` `character.rs`, `system.rs`, `error.rs`; `engine-cli` `registry.rs`): `CharacterSettings` (`step_height: f32` with `0.0` off, `max_slope_climb` and `min_slope_slide` in `[0, π/2)`) is now a built-in scene-authorable component requiring `Transform`, `RigidBody`, and `Collider` (`SCENE_MISSING_COMPONENT` at load, `PHYSICS_BODY_INCOMPLETE` in Rust), rejected on non-kinematic bodies (`PHYSICS_BODY_NOT_KINEMATIC`), validated on deserialization and sync (`PHYSICS_INVALID_CHARACTER`), and excluded by `PosedBy` and `Scatter`. `PhysicsState::move_character_with` is retired; `PhysicsState::move_character` reads the body's synced settings (live edits apply next tick without rebuilding rapier bodies). — **done**
- **Controllers and scenes** (`engine-controller`, `games/trail`, `games/hiker`): removed duplicated `step_height` fields from `FirstPerson` and `ThirdPerson`; `ThirdPerson`'s `way_blocked` reads `state.character_settings(entity).step_height`. Moved `step_height = 0.25` onto `[entity.components.CharacterSettings]` in `games/trail/scenes/trail.toml` and `games/hiker/scenes/hiker.toml`. — **done**

**Definition of done**:
- Tests: `engine-physics` unit tests (`stepping_holds_at_box_corners_without_lift_or_penetration`, `stairs_and_narrow_roots_are_climbed_cleanly`, `character_settings_round_trip_and_validate`, `editing_character_settings_live_takes_effect_next_tick`, plus `step_height_steps_onto_low_ledges_only`); `games/campsite/tests/first_person.rs` (`no_prop_can_be_walked_through_or_stepped_onto` now runs with both `step_height = 0` and `step_height = 0.25` across all eight props); `crates/engine-cli/tests/first_person.rs` (`character_settings_component_loads_dumps_and_validates`).
- Gate: full Lavapipe CI gate (`fmt`, `clippy -D warnings`, `nextest`, doc-tests, `pytest tools/asset-gen`) clean.

## Phase 102 — Analytical 2-bone foot IK on terrain — **done** (2026-12-31)

**Goal**: the first Hiker M2 blocker (*hiker P5*). Place each planted foot onto the ground surface beneath it and lower the pelvis smoothly so neither leg over-extends on the trail's steepest ~28% slope, deterministically across headless `run`/`test`/`replay`/`render` and live `play`, without changing existing skeleton asset hashes. See [ADR-0095](../decisions/0095-analytical-2-bone-foot-ik-on-terrain.md).

- **`FootIk` component and solver** (`engine-anim` `foot_ik.rs`, `sampling.rs`, `system.rs`; `engine-cli` `registry.rs`): built-in `FootIk` (`pelvis`, 1–8 `legs` of `{ hip, knee, ankle, toe? }`, optional `body` collider exclusion, `max_lift`, `max_drop`, `probe_up`, `probe_radius`, `max_foot_angle`, `pelvis_smooth`, and system-written `pelvis_offset`), requiring `Animator` and `Transform` and excluded by `PosedBy` and `Scatter`. Runs inside `animation_step` after sampling model-space joint matrices and before `with_inverse_binds` and `PosedBy` propagation, so `hiker/head` and `hiker/hair` follow the lowered pelvis on the same tick. — **done**
- **Three-point footprint sphere probes & reach-clamped pelvis**: sweeps a small sphere (`CastShape::Sphere`, skipping sensors and the character's own body) at each leg's ankle, toe, and lateral half-shoe-width point, constructing a C0-continuous footprint normal `(g_ankle, g_toe, g_side)` so shoes bridge heightfield ridges cleanly without single-triangle normal pops. Lowers `pelvis` with exponential smoothing (snapping within `1e-4` for bit-identical standing poses) capped by the exact leg-reach ceiling so downhill legs never hyper-extend; relaxes smoothly to `0` when airborne. — **done**
- **Analytical 2-bone leg IK + slope-aligned ankles**: solves `hip -> knee -> ankle` via the law of cosines in the animated knee-bend plane (falling back to the rest-pose knee bend when straight), preserves exact bone lengths, and restores the animated ankle heading tilted by the ground normal (faded smoothly off during swing). Wired into `games/hiker/scenes/hiker.toml` (`pelvis = 1`, left/right chains, `body = "player"`). — **done**

**Definition of done**:
- Tests: `engine-anim` `foot_ik.rs` unit tests (2-bone target reach, bone-length & forward knee-pole preservation, straight-leg fallback, over-extension reach clamping, 28% slope heel+toe alignment, serde/topology validation); `engine-anim/tests/foot_ik.rs` (28% planar slope `< 0.5 mm` error, pelvis drop, `PosedBy` lockstep, bit-identical standing ticks, airborne relaxation, `ANIMATION_INVALID_FOOT_IK`, `ANIMATION_UNKNOWN_BODY`); `engine-cli/tests/first_person.rs` (`foot_ik_component_loads_dumps_and_validates`); `games/hiker/tests/walk.rs` (`foot_ik_plants_uphill_and_downhill_feet_on_the_steepest_slope`: on the +27.3% stretch, uphill planted toe sink drops from `-9.99 cm` to `-0.01 cm`, worst downhill planted toe float drops from `+13.53 cm` to `+2.79 cm`, mean planted error `< 1.6 cm`, pelvis drops `-17.2 cm`); `games/hiker/tests/recording.rs` updated to measure toe height over the actual terrain surface.
- Visual verification on Quadro RTX 5000: side-view renders on the steepest +27.3% trail stretch (`--camera hiker/body:...`) confirming standing and mid-stride uphill/downhill shoes plant cleanly on the gravel slope with natural knee bend and connected `PosedBy` head/hair.
- Gate: full Lavapipe CI gate (`fmt`, `clippy -D warnings`, `nextest`, doc-tests, `pytest tools/asset-gen`) clean.

## Phase 103 — Turning on the spot by clips, and about the planted foot — **done** (2026-12-31)

**Goal**: the last Hiker M2 blocker (*hiker P1, P4, P21*). Play Rocketbox's turn clips when a standing figure turns, and stop a turn while walking from swinging the planted foot round the model's origin. See [ADR-0096](../decisions/0096-turning-on-the-spot-by-clips-and-about-the-planted-foot.md).

- **Turning about the planted foot** (`engine-anim` `foot_ik.rs`, `system.rs`, `components.rs`; `engine-controller` `third_person.rs`): `RootMotion.pivot`, where the planted foot of a `FootIk` figure is drawn, and a carried `ThirdPerson` body steered off its clips' way moved round it, through the character physics. — **done**
- **Turning on the spot** (`engine-controller`): `Locomotion`'s `turn_left_90`, `turn_right_90`, `turn_left_180`, `turn_right_180`, `turn_threshold` and `turn_delay`, all optional; the clip's own turn scaled to land where the camera looks, chained if it's still off, giving way to walking at once; `CONTROLLER_TURN_CLIP`. The hiker's scene names its four. — **done**

**Definition of done**:
- Planted toe in the committed walk's turn (`games/hiker/tests/recording.rs`, bound 0.48 → 0.27 m/s), before and after on the same harness: 45° left 0.41 → 0.21 m/s, right 0.34 → 0.21; 89° over a second, left 0.41 → 0.29, right 0.47 → 0.21; 89° in half a second, left 0.78 → 0.21, right 0.74 → 0.21. Walking straight it's 0.21, as before.
- Tests: `engine-controller/tests/turns.rs` (made-up clips: each turn lands within 0.5°, threshold and delay, a camera that keeps turning or swings back, walking off mid-turn, blocked, no clips or no store, bad clips, the planted foot staying put), unit tests of the clip choice, gait changes, scale and round trip, `engine-cli/tests/root_motion.rs` (through the `engine` binary: dump, determinism, errors), `engine-anim` (`the_planted_point_is_the_foot_thats_down`).
- The real Rocketbox clips (`games/hiker/tests/turns.rs`, `--ignored`, on a scratch scene with the Blender 5.3.1 build's hashes): swings of ±90°, ±179°, 65°, −130° and 140° each play the right clip once, end within 0.1° of the camera and move the body at most 6 cm. A planted toe slides within 0.1 m/s of the clip's own as authored.
- Seen on a Quadro RTX 5000 from the side (`--camera hiker/body:...`): the 90° left turn stepping round on the trail's start and on its steepest stretch, and a 45° turn walking up that stretch, feet on the ground throughout.
- Gate: full Lavapipe CI gate (`fmt`, `clippy -D warnings`, `nextest`, doc-tests, `pytest tools/asset-gen`) clean.

## Phase 104 — Skeletons and clips quantized, and Hiker M2 signed off — **done** (2026-12-31)

**Goal**: close out Hiker M2. The user play-tested the release build and said it looks good; what was left was *hiker P13*, pulled forward from M4, because a rebuild with Blender 5.3.1 had given the skeleton and all 14 clips new hashes by their floats' last bits, so the committed scene couldn't run against a fresh store. See [ADR-0097](../decisions/0097-skeletons-and-clips-quantized-and-kept-across-reimports.md).

- **Quantized skeletons and clips** (`engine-assets` `pose_codec.rs`, `skeleton.rs`, `animation.rs`): power-of-two grids, still tracks as one key, differences as varints, zstd; `weftskl1` and `weftclp3`, with every earlier form still read. The 14 clips 4.44 MB → 201 KB, joints within 0.05 mm. — **done**
- **`engine import --like <store>`** (`engine-assets` `kept.rs`; `engine-cli`, `engine-mcp`, `tools/asset-fetch/direct.py`): keeps an earlier import's skeleton and clips where the new ones are within a grid step. Rounding alone wasn't enough: 132 of the walk's 8,906 stored values still rounded apart between the two Blender builds. — **done**
- **The hiker re-imported**: 15 new hashes in `scenes/hiker.toml`, meshes, skins and textures unchanged; `tests/fixtures/store` holds the skeleton and all 14 clips (204 KB, from 546 KB for four blobs) and is the import's reference. — **done**

**Definition of done**:
- Tests: `engine-assets` (`a_reimport_whose_last_bits_differ_stores_the_same_bytes`: every value of a 40-joint rig nudged by up to 2 units in the last place, 100 seeds, and by up to 1.9·10⁻⁶, 20 seeds; `a_change_is_stored_as_its_own`; `a_stored_clip_plays_as_the_file_does`; old forms, corrupt blobs, still tracks), `engine-cli/tests/import.rs` (`like_keeps_the_hashes_of_a_rig_whose_last_bits_moved`), a CLI/MCP parity case, `games/hiker/tests/cli.rs` (the fixture store is exactly the scene's 15).
- By hand, on the real rig: the older Blender's four committed blobs and a fresh 5.3.1 conversion map to the pinned hashes; the GLB's 839,646 animation and skeleton floats nudged by up to 1, 2 and 8 units in the last place import to 15 of 15 with `--like`, 0 of 15 without.
- CI now steps the shipped scene itself: `cli.rs` without its copy whose idle was the walk, `walk.rs` running and stopping by the real clips, and `turns.rs`, no longer ignored, by the real turns. The bounds on planted toes, turns and foot IK are unchanged.
- On a Quadro RTX 5000, the shipped `scenes/hiker.toml`: `turns.rs` and the windowed `play.rs` pass, `render --frames 30` takes 9.7 ms of GPU standing and 15.3 with `--moving`, and the recorded walk seen from the side at tick 112 is a whole figure with its feet on the ground.
- Gate: full Lavapipe CI gate (`fmt`, `clippy -D warnings`, `nextest`, doc-tests, `pytest tools/asset-gen`) clean.

## Phase 105 — Joint names, and attachment to a joint — **done** (2026-12-31)

**Goal**: the first Hiker M3 blocker (*hiker P6*): something rigid held by a joint of the figure, by name, on the pose as foot IK leaves it. See [ADR-0098](../decisions/0098-joint-names-and-attachment-to-a-joint.md).

- **Joint names** (`engine-assets` `skeleton.rs`, `gltf_import.rs`, `kept.rs`): each joint keeps its glTF node's name, stored as `weftskl2`; a nameless skeleton is still written as `weftskl1`, and every earlier form loads. `--like` compares names, so a nameless reference isn't kept over a named import. `engine import` lists them as `joints`. — **done**
- **`AttachedTo`** (`engine-anim` `attachment.rs`, `system.rs`; `engine-cli` `registry.rs`; `engine-scene` `prefab.rs`): `animator`, `joint`, `offset`, written after IK on the same tick; a prefab's part leaves out the animator; `ANIMATION_UNKNOWN_JOINT`. — **done**
- **The hiker's skeleton imported again**: one new hash, 3.3 KB from 2.8; meshes, skins, textures and clips unchanged. Nothing is attached in the shipped scene. — **done**

**Definition of done**:
- Tests: `engine-assets` (names round trip, none change nothing, truncated blobs, `a_change_is_stored_as_its_own` with names, lookup by name), `engine-anim` (`attachment.rs` units; `tests/foot_ik.rs`: a pack on the pelvis and a bell on an ankle the IK moved, the same tick), `engine-cli/tests/one_animator.rs` (a prefab part on a joint through the binary, determinism, every error, a nameless skeleton), `games/hiker/tests/walk.rs` (`a_box_on_the_spine_stays_on_the_back`: within a millimetre of the joint through a start, walk, turn and stop).
- Seen on a Quadro RTX 5000: the box on the hiker's back standing from the side and mid-walk from behind.

## Phase 106 — Animation layers, and additive clips — **done** (2026-12-31)

**Goal**: the second Hiker M3 blocker (*hiker P4*): a clip over another, on part of the figure, so the hiker breathes at every gait and looks around while it walks. See [ADR-0099](../decisions/0099-animation-layers-and-additive-clips.md).

- **`Animator.layers`** (`engine-anim` `layers.rs`, `sampling.rs`, `system.rs`): a list of clips, each `replace` or `additive`, on the figure or one joint's subtree, with its own weight, fade, clock and pause; laid on after the animator's clip and before foot IK. The first root joint, and with it the ground motion, is never a layer's. `ANIMATION_INVALID_LAYER`. — **done**
- **The hiker** (`assets-src/rocketbox.toml`, `scenes/hiker.toml`): a 15th clip, `breathe` (Rocketbox's `m_idle_breathe_01`, 2.7 s, 11 KB), and `idle_look`, both additive from `Bip01 Spine1` up, the look with 14 s between. Every other hash is unchanged; the fixture store is 215 KB. — **done**
- **Rocketbox's file names looked through** (*hiker P20, P24*): nothing named as a jump, fall or landing, and turns that end walking, both the other way round from what the plan said. — **done**

**Definition of done**:
- Tests: `engine-anim/tests/layers.rs` (both modes over the figure and below a joint at weights 0, ½ and 1, order, fades, pause, no root motion in any of the three modes, every error), `engine-cli/tests/one_animator.rs` (through the binary, a posed second mesh, determinism, scene and script errors), `games/hiker/tests/walk.rs` (`breathing_and_looking_around_leave_the_walk_alone`: standing, walking, running and stopping, the path and every joint below the chest bit for bit the same with and without). The toe-slide, turn and foot-IK tests pass with the layers in the scene, their bounds as they were.
- Without layers the recorded walk's dumps at ticks 60, 112, 215 and 360 have the same SHA-256 from phase 105's build and this one's.
- On a Quadro RTX 5000: seen from the side and back standing, mid-walk and on the steepest stretch, and through a look around; `render --frames 30` takes 9.7 ms of GPU standing and 14.6–15.2 with `--moving` over two runs, phase 105's build 9.3–9.7 and 15.2 beside it; the windowed `play.rs` passes.

## Phase 107 — A state machine, speed blends and clip events — **done** (2026-12-31)

**Goal**: the last of *hiker P4*: what a figure does written as data, its walk and run mixed by speed in one stride, a one-shot's end taking it on, its legs its own in the air, and a tick's notice of each foot coming down. *Hiker P24* with it. See [ADR-0100](../decisions/0100-a-state-machine-as-data-speed-blends-and-clip-events.md).

- **`StateMachine`** (`engine-anim` `state_machine.rs`, `system.rs`): states of a clip or a blend, transitions on conditions, one-shots, overlapping fades, entry in phase or at a time. A figure without one goes through the old path. — **done**
- **Clip events** (`engine-anim` `events.rs`): `Animator.events` and `AnimationEvents`, once a pass however clips are mixed. — **done**
- **Airborne legs** (`engine-anim` `foot_ik.rs`; `engine-controller` `third_person.rs`): `FootIk.airborne` and `air_fade`; the controller writes the machine's parameters and follows its `steer`. — **done**
- **The hiker** (`scenes/hiker.toml`): 20 states instead of `Locomotion`; walk and run blended; six of Rocketbox's turns into a walk (47 KB; every other hash unchanged, the fixture store is 262 KB); a foot-down event for every step of 16 clips; the run's flight as its jump. — **done**

**Definition of done**:
- Tests: `engine-anim/tests/state_machine.rs` (conditions, one-shots, `after`, `any`, blends covering the ground at nine speeds, entry, overlapping fades, events once a step over 24 sweeps, determinism, every error), `tests/foot_ik.rs` (`airborne_the_legs_fade_to_the_clips_own_and_back`), `engine-cli/tests/root_motion.rs` (through the binary: events in the dump, `steer`, scene, script and controller errors), `games/hiker/tests/gaits.rs` (walk to run and back from four points of the stride; jumps standing, walking, running), `turns.rs` (seven turns into a walk).
- A planted toe slides at most 0.59 m/s from walk to run and back, the run alone 0.47; walking off 80° to the right 0.17 m/s, where it was ~2 (*hiker P24*). The bounds on the recorded walk, sharp turns and foot IK are unchanged.
- The phase-106 scene, with its `Locomotion`, dumps the same SHA-256 at ticks 60, 112, 215 and 360 from the build before and this one.

## Phase 108 — The ground underfoot, and footsteps — **done** (2026-12-31)

**Goal**: the last Hiker M3 blocker: the hiker heard as well as seen, each step of the ground it lands on. See [ADR-0101](../decisions/0101-the-ground-underfoot-read-on-the-cpu-and-footsteps-by-clip-event.md).

- **`ground_at`** (`engine-physics` `ground.rs`; `engine-assets` `layer_mask.rs`; `engine-types` `terrain.rs`): height, normal, each layer's share and the `surface` a layer is named by, at any point, for any system. — **done**
- **`Footsteps`** (`engine-anim` `footsteps.rs`; `engine-cli` `registry.rs`): one one-shot for each foot-down event, at the joint, by surface, louder and quicker with speed, landings too. `ANIMATION_INVALID_FOOTSTEPS`. — **done**
- **`SoundEvent.speed`** (`engine-types`, `engine-audio`): a one-shot's playback speed, the same in `play` and `mix`. — **done**
- **The hiker** (`assets-src/audio.toml`, `scenes/hiker.toml`; `tools/asset-fetch/direct.py` `from`): 20 steps from three CC0 recordings, the trail's layers named (`hillside.py`), the trail's wind and `Breeze`. — **done**
- **`replay` a snapshot at a time** (`engine-cli` `ops.rs`, `commands/replay.rs`; *hiker P26*): checking the steps with a snapshot every 6 ticks filled 31 GB of memory and thrashed for 95 minutes. Nothing leaked: every snapshot was kept, ~190 MB each for 10,650 entities. The CLI now prints each as it's taken, the same bytes; answers in one piece have a limit, `REPLAY_TOO_LARGE`. — **done**

**Definition of done**:
- Tests: `engine-physics/tests/ground.rs` (every layer, edges, shared surfaces, moved, turned, stacked and edited terrains, every error), `engine-anim/tests/footsteps.rs` (place, surface, default, no clip twice running, pace, landings, seeds, every error), `engine-cli/tests/one_animator.rs` (through the binary: dump, determinism, the mix at two speeds, scene errors), `games/hiker/tests/gaits.rs` (twelve points of the trail against its masks; a walk, run and jump with each step heard once, that tick, at that toe, of that ground), `engine-cli/tests/recording_inputs.rs` (a replay prints byte for byte the whole answer; one too large is refused before it runs).
- The 720-tick replay with 120 snapshots: 57 s and 323 MB, its 3.7 GB of output most of the time. A 720-tick run peaks at the same 279 MB as one tick.
- The sounds were chosen and levelled by measurement; nobody has listened to them yet.

**Hiker M3 signed off** on 2026-12-31 after the user's play-test. Turning while walking is abrupt, and is left for later (*hiker P27*).

## Phase 109 — Skinned levels of detail — **done** (2026-12-31)

**Goal**: the first Hiker M4 blocker (*hiker P7*): coarser levels for skinned meshes, on the same skeleton. See [ADR-0102](../decisions/0102-skinned-levels-of-detail.md).

- **Import** (`engine-assets` `lod.rs`, `gltf_import.rs`): `--lod` makes skinned parts' levels, each with its own joints and weights; a character's parts share one sphere and switch sizes, and their shared seams don't move. Simplification weighs which joints a vertex follows. No impostors. — **done**
- **Renderer** (`engine-render`): `lod` levels take a `skin`; skinned variants of the crossfade pipelines; the levels share the entity's palette. — **done**
- **The hiker** (`scenes/hiker.toml`, `scenes/group.toml`): two levels a part, and a scene of 96 hikers from 4 to 200 m to see them in. — **done**

**Definition of done**:
- Tests: `engine-assets/tests/skinned_lod.rs` (joints and weights at every level, the same hashes twice, seams, posed error), `engine-render/tests/skinned_lod.rs` (level by size, posed likeness, crossfade without holes, shadows, probes, both culling paths' counts, errors), `engine-cli/tests/import.rs` (a pasted fragment draws its levels; a level without its skin fails the load), `games/hiker/tests/group.rs`.
- The previous hiker scene renders the same PNG and dumps the same world, byte for byte, from the build before and this one.
- RTX 5000: the group 0.73 → 0.60 ms of GPU standing and 1.00 → 0.75 with `--moving`. The hiker's own scene is unchanged (9.3 and 14.6 ms): one figure, 3.6 m away.
- The influence weight was dropped after measuring only the hiker, where it does nothing, and put back after the test figure, where it halves the coarse level's error in a bend.

## Phase 110 — A texture size cap at import — **done** (2026-12-31)

**Goal**: the rest of *hiker P7*: seven 2,048² maps were 157 MB on the GPU for one character. See [ADR-0103](../decisions/0103-a-texture-size-cap-at-import.md).

- **The cap** (`engine-assets` `texture_filter.rs`, `texture_import.rs`; `engine-cli`, `engine-mcp`): `--max-texture-size` / `max_texture_size`, off by default, averaging as the renderer's mips do with the same code; `resized_textures` in the answer. — **done**
- **Manifests** (`tools/asset-fetch/direct.py`): `lod` and `max_texture_size` per entry. — **done**
- **The hiker**: capped at 1,024. 39 MB on the GPU, 9.2 MB in the store. The mesh, skeleton and clips kept their hashes. — **done**

**Definition of done**:
- Tests: `engine-assets/tests/texture_cap.rs` (sizes, each kind's mean, uneven ratios, JPEG, no-op when it fits, a glTF's slots, a cutout's coverage), `mipmap.rs` (half size is the renderer's mip 1), `engine-cli/tests/import.rs` and `parity.rs`, `engine-mcp/tests/tools.rs`, `tools/asset-gen/test_direct_import_options.py`.
- From the follow camera at 1920×1080, 537 pixels differ from the 2,048 render, by at most 5 of 255.
- `nvidia-smi` shows no difference: the allocator reserves large blocks. The figures are from its own report.
- *hiker P8* corrected: cutouts have had alpha-to-coverage since phase 43, so the hair's dark bands are something else.

## Phase 111 — Hair cards modelled twice — **done** (2026-12-31)

**Goal**: *hiker P8*, dark bands across the crown up close. See [ADR-0104](../decisions/0104-one-side-of-a-card-modelled-twice.md).

- **The cause**: each of the 190 hair cards is modelled on both sides at the same place, in a double-sided material, and the inner copies' normals are wrong in Rocketbox's own file. Which copy a pixel showed was chance. Culling back faces cleared the bands; shadows, cutout edges and texture size made no difference. — **done**
- **Import** (`engine-assets` `twins.rs`, `gltf_import.rs`): one of each such pair is dropped, the side whose normals fit worse; `dropped_twins` in the answer. — **done**
- **The hiker**: hair 380 → 190 triangles, and as rough as the scalp under it (0.65 → 0.92, `rocketbox.py`). Body, head, skeleton and clips kept their hashes. — **done**

**Definition of done**:
- Tests: `twins.rs` (which side goes, pictures that differ, ties), `engine-assets/tests/import.rs` (a skinned card modelled twice stores the plain card's hashes; single-sided keeps both).
- 43 glTFs (the fixtures, and what the trail and the hiker import) through the build before and this one: only the hiker's hair changed.
- Close-ups on an RTX 5000 from in front, above, behind and beside, in sun and without it.

## Phase 112 — Ambient occlusion — **done** (2026-12-31)

**Goal**: contact shadows for the hiker, on the environment's light only. See [ADR-0105](../decisions/0105-screen-space-ambient-occlusion.md).

- **Settings** (`engine-types`, `engine-scene`): `[environment.ambient_occlusion]` with `strength`, `radius` and `quality`, off by default, in the world dump. — **done**
- **Renderer** (`engine-render` `gpu/ambient_occlusion.rs`, `ambient_occlusion*.wgsl`): GTAO from the main pass's depth, a blur that follows surfaces, and a second target so only the environment's light is darkened. `gpu_ms.ambient_occlusion`. — **done**
- **The hiker**: `strength = 2`, `radius = 0.5`. The campsite and the alley can have it, and are left as they were. — **done**

**Definition of done**:
- Tests: `engine-render/tests/ambient_occlusion.rs` (open floors and convex shapes untouched, creases, direct light, silhouettes, off byte for byte, errors), `engine-cli/tests/ambient_occlusion.rs`, `environment_round_trip.rs`, `frame_time.rs`.
- Off, the hiker's scene and the 34 engine fixtures that render give the same PNG from the build before and this one.
- RTX 5000, 1280×720: 9.33 → 10.12 ms standing, 14.55 → 15.37 with `--moving`.
- Two faults the tests found in the usual recipe: a floor at a grazing angle hid itself, and few slices don't average to an open sky at each pixel.

## Phase 113 — Textures compressed to BC7 — **done** (2026-12-31)

**Goal**: a quarter of the memory for the same texture, opt-in, and the hiker's package checked. See [ADR-0106](../decisions/0106-textures-compressed-to-bc7-at-import.md).

- **Import** (`engine-assets` `compressed_texture.rs`, `texture_filter.rs`; `engine-cli`, `engine-mcp`): `--compress-textures` / `compress_textures`, `--texture-use` / `texture_use` for a loose image, `compressed_textures` in the answer; the mip code moved from the renderer so both use it. — **done**
- **Renderer** (`engine-render` `gpu/resources.rs`, `gpu/queue.rs`, `terrain.rs`): blocks uploaded as stored, in bands under the upload limit; terrain color, ARM and mask arrays too; decoded where the GPU has no BC7; `RENDER_TEXTURE_USE_MISMATCH`. — **done**
- **Manifests** (`direct.py`, `polyhaven.py`): `compress_textures`, `texture_use`. — **done**
- **The hiker**: 39.2 → 9.8 MB on the GPU, 9.2 → 5.6 in the store. `group.toml` can be walked through in `play`. — **done**
- **The package**: `hiker package` of both scenes, run from another directory, renders the repo's bytes. — **done**

**Definition of done**:
- Tests: `engine-assets/tests/compressed_textures.rs` (layout, mips, sizes, uses, pinned hashes, corrupt blobs), `engine-render/tests/compressed_textures.rs` (blocks against decoded, uses, terrain), `engine-cli/tests/import.rs` and `parity.rs`, `engine-mcp/tests/tools.rs`, `tools/asset-gen/test_direct_import_options.py`.
- Without the option: the uncompressed hiker, the 34 engine fixtures that render and 34 imports give the same bytes from the build before and this one.
- RTX 5000, 1280×720: GPU time unchanged, 10.1 ms standing and 15.4 with `--moving`.
- Close-ups of the face, hair, vest, back and shoes against uncompressed: no blocks or shifted colors, enlarged four times.

**Hiker M4 signed off** on 2027-01-01 after the user's play-test, and with it the slice. The play-test found two things. A store rebuilt with another Blender build lacked a level of detail the scene names, so the hiker's meshes are now committed with its rig ([ADR-0097](../decisions/0097-skeletons-and-clips-quantized-and-kept-across-reimports.md)). And bands still showed in the hair: its cards' undersides and edges, which the scenes now hide (*hiker P8*).

## Phase 114 — See-through rendering (Fluids Wave 1) — **done; to judge in play** (2027-01-01)

**Goal**: glass you can see through and smoke that hides what's behind it, and the scene's depth and color in reach of a shader, which water needs. The first of four fluids waves. See [ADR-0107](../decisions/0107-see-through-surfaces-in-their-own-sorted-pass.md) and [ADR-0108](../decisions/0108-blended-soft-and-lit-particles.md).

- **The pass** (`engine-render` `gpu/see_through.rs`, `see_through.wgsl`, `scene_depth.wgsl`): `"blend"` surfaces sorted back to front after ambient occlusion and before bloom, over the main pass's own samples, replacing the stand-in of ADR-0048. `gpu_ms.see_through`. — **done**
- **Materials**: `transmission`, `ior`, `refraction`, `thickness`, `absorption_color`, `absorption_distance`. — **done**
- **Particles** (`particles.rs`, `see_through_particles.wgsl`): `blend`, `opacity_start`, `opacity_end`, `fade_in`, `soft_distance`, `lit`. — **done**
- **The alley** (*P17, P23*): dark storeys behind every facade, lit and furnished rooms behind ten windows. — **done**
- **The campsite**: the fire smokes. — **done**
- On the way: the watch tests wrote a scene in two steps, and a rerun could read half of it; and the alley's and campsite's scenes named meshes as they were stored before phase 90, so a fresh fetch couldn't render them.

**Definition of done**:
- Tests: `engine-render/tests/see_through.rs` (order whatever the spawn order, with either culling; antialiased edges; a slab's shift; nothing in front leaking in; absorption by depth and by thickness; reflection by angle; soft edges; the sun, its shadow and the sky on smoke; a reused context; every error), `engine-cli/tests/alpha.rs`, `render.rs` (two goldens), `frame_time.rs`.
- The hiker, the campsite before its smoke, and 34 engine fixtures give the same PNG from the build before and this one, on an RTX 5000 and on lavapipe; `render_alpha`, which has a pane in it, doesn't.
- RTX 5000, 1280×720: the hiker 10.16 → 10.18 ms standing and 15.41 → 15.44 with `--moving`, within its noise. The alley 3.9 → 5.2, 0.9 of it ten more lamps.
- Side by side, windows were counted as in front of each other by their bounding spheres, and the color was copied eight times a frame. By their boxes: 0.68 → 0.23 ms.

## Phase 115 — Spatter and wetness (Fluids Wave 2) — **done; to judge in play** (2027-01-01)

**Goal**: a splash of blood or water that flies, lands, glistens and dries, the same every run, and lights that cost only where they shine. See [ADR-0109](../decisions/0109-lights-and-decals-in-one-set-of-clusters.md) and [ADR-0110](../decisions/0110-fluid-profiles-and-drops-traced-once.md).

- **Clusters** (`engine-render` `gpu/clusters.rs`, `clusters.wgsl`): one compute pass sorts lights and decals, two more buffers in the lighting group, `gpu_ms.clusters`. — **done**
- **Decals** (`gpu/fluids.rs`, `pbr_fragment.wgsl`): `Decal` on meshes and terrain, `MeshRef.receives_decals`. — **done**
- **Fluid profiles** (`engine-types` `fluid.rs`, `engine-scene`): `water`, `blood`, `oil`, `mud`, and `[fluid.<name>]`. — **done**
- **Bursts** (the new crate `engine-fluids`): `DropletBurst` and the `fluids` system. — **done**
- **Lua** (`engine-script`): `engine.burst`, `engine.decal`. — **done**

**Definition of done**:
- Tests: `engine-render/tests/fluids.rs` (clusters against every light and decal everywhere, over meshes, a skinned arm and terrain; a decal's outline, angle fade, gloss and drying; a mesh opted out; errors), `engine-cli/tests/fluids.rs` (a burst by the tick, drying, `[fluid]`, Lua, errors), `engine-fluids` and `engine-types` unit tests.
- The hiker, the campsite, the alley and 36 engine fixtures give the same PNG from the build before and this one on an RTX 5000, and all but the alley were also compared, and the same, on lavapipe.
- RTX 5000, 1280×720: the alley 5.2 → 3.0–3.4 ms standing; the hiker 10.13 standing and 15.40 with `--moving`, as before; `spatter.toml` 0.59 with some 400 marks.
- A lamp's glint on a bead fell between pixels until the bead's turn within a pixel widened it.

## Phase 116 — A lake (Fluids Wave 3) — **done; to judge in play** (2027-01-01)

**Goal**: a lake to walk into, with things that float, sink and ring it, the same every run. See [ADR-0111](../decisions/0111-a-lakes-surface-drawn-from-the-waves-bodies-float-on.md) and [ADR-0112](../decisions/0112-floating-wading-and-ripples.md).

- **The surface** (`engine-types` `water.rs`; `engine-render` `gpu/water.rs`, `water.wgsl`, `water_waves.wgsl`): `FluidVolume`, in the see-through pass. — **done**
- **Floating** (`engine-physics` `water.rs`): `Buoyancy`, `water_height_at`, `apply_force_at_point`, `velocity_at_point`, `mass`; torques cleared with forces after a step. — **done**
- **Ripples and splashes** (`engine-fluids` `ripples.rs`): `WaterRipples`, bursts from what falls or wades in, drops that end in water. — **done**
- **Wading and pushing** (`engine-controller`, `engine-physics` `character.rs`): both controllers, and `CharacterSettings.push`. — **done**
- **Lua** (`engine-script`): `engine.water_at`, `engine.water_height`, `engine.apply_force`. — **done**
- **The slice** ([`games/lake`](../../games/lake/ROADMAP.md)): generated, committed, nothing to fetch. — **done**

**Definition of done**:
- Tests: the shader's `wave_height` run on the GPU against `WaterSurface::at` at 1,000 points, to a day in; `engine-cli/tests/water.rs` (floating and sinking, frames and ripples the same twice, each of reflections, foam, wet shore and caustics on and off, over, under and half under, Lua, wading, drops, errors); `engine-physics` (equilibrium, tilt on a wave, sinking, drag, pushing), `engine-fluids` (rings, splashes, the square), `games/lake/tests`.
- The hiker, the campsite, the alley and 36 engine fixtures give the same PNG from the build before and this one on an RTX 5000, and all but the alley were also compared, and the same, on lavapipe.
- RTX 5000, 1280×720: the lake 5.7 ms standing or with `--moving`, 4.7 under water, its water 0.9–1.2. The hiker 10.15 and 15.39 with `--moving`, the alley 3.3, as before.
- Rings from wading didn't show until strides pulsed at a length the grid carries. Mirrored hills were speckled with sky until a ray that left the frame behind distant ground took that ground.

## Phase 117 — A stream and a waterfall (Fluids Wave 4) — **done; to judge in play** (2027-01-01)

**Goal**: water that runs downhill, carries things over a ledge and is heard, and strips that things leave behind them. The last of the four fluids waves. See [ADR-0113](../decisions/0113-streams-run-down-a-path-and-patterns-are-carried-in-two-phases.md), [ADR-0114](../decisions/0114-ribbons-laid-by-the-tick-in-world-space.md) and [ADR-0115](../decisions/0115-water-heard-and-everything-muffled-under-it.md).

- **Streams** (`engine-types` `stream.rs`; `engine-render` `gpu/streams.rs`, `stream.wgsl`): `Stream`, its falls and wet banks, drawn first in the see-through pass. — **done**
- **Currents** (`engine-physics` `water.rs`, `engine-controller`): `FluidVolume.current`, streams' ends running on into a lake, bodies and waders carried, `flow` in `engine.water_at`. — **done**
- **Two-phase patterns** (`water_waves.wgsl`): chop and foam carried by a flow, on lakes and streams. — **done**
- **Ribbons** (`engine-types` `ribbon.rs`, `engine-fluids` `ribbons.rs`, `engine-render` `gpu/ribbons.rs`): `Ribbon` and the `ribbons` system. — **done**
- **Sound** (`engine-audio`, `engine-fluids` `sounds.rs`): `[audio]` `muffled`, `WaterSounds`. — **done**
- **The slice** ([`games/lake`](../../games/lake/ROADMAP.md) M2): the stream, its fall, a path up to it, sounds. — **done**

**Definition of done**:
- Tests: the shader's `water_flow` run on the GPU against `Mouth::flow` at 600 points, and both phases of a carried pattern over three seconds, to a day in, never jumping; `engine-cli/tests/streams.rs` (a crate over the ledge, frames and dumps the same twice, foam, a ribbon's life, a current, Lua, muffling, a splash in the mix, errors); unit tests in `engine-types`, `engine-physics`, `engine-fluids`, `engine-audio`; `games/lake/tests`.
- The hiker, the campsite, the alley and the 36 engine fixtures before this phase, still water among them, give the same PNG from the build before and this one on an RTX 5000, and all but the alley were also compared, and the same, on lavapipe.
- RTX 5000, 1280×720: the lake 7.2 ms at the shore (7.0 with `--moving`), 3.9 close to the fall, 6.3 wading, 6.6 under water. The hiker 10.14 and 15.37 with `--moving`, the alley 3.1–3.6 and the campsite 0.64, as before.
- A drifting log had a wake until `min_speed` was measured against the water it's in. The stream showed as a grey card through the lake at the fall's foot until it ended at the lake's surface.
