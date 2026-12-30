# Hiker — vertical slice roadmap

A hiker walked in third person on the trail's wooded hillside, in daylight: a realistic rigged character (Microsoft Rocketbox's Male_Adult_05, MIT) with its locomotion clips, on the [trail](../trail/ROADMAP.md)'s terrain and wood. The fourth vertical slice ([ADR-0086](../../docs/decisions/0086-the-hiker-as-the-fourth-vertical-slice.md)): the first three were all first-person and pushed the renderer; this one pushes the character side of the engine, animation, the controller, the camera and the physics queries they need, and puts a person on a slope, where root motion and foot placement show.

```
cargo build --release -p engine-cli --bin engine
python3 tools/asset-fetch/direct.py games/hiker/assets-src/rocketbox.toml --assets-dir games/hiker/assets --engine target/release/engine   # the hiker; needs Blender 5.3
python3 tools/asset-fetch/polyhaven.py games/trail/assets-src/polyhaven.toml --assets-dir games/hiker/assets --engine target/release/engine   # the trail's wood, into the hiker's store (needs Pillow)
python3 games/trail/assets-src/hillside.py --assets-dir games/hiker/assets   # the trail's ground and cover, into the hiker's store (needs numpy)
cargo run --release -p hiker                           # play: mouse or arrows turn the camera, WASD walks, Shift runs, Space jumps, Esc quits
cargo run --release -p hiker -- render --to shot.png   # one headless frame, 1280x720
cargo run -p hiker -- inspect --format json            # any `engine` subcommand, over the game's registry
cargo run -p hiker -- mcp                              # the MCP tools over stdio, same registry
```

The last two fetches write the trail's own generated files (`games/trail/scenes/hillside.toml`, `scenes/kit/*.toml`, `assets-src/trail.json`) again, byte for byte the same: import is content-addressed, so the hashes in them are the hiker's store's too. Run the trail's fetch and generator first if the trail's store is wanted as well; the downloads are shared (`games/trail/assets-src/.cache/`).

## How this roadmap relates to the engine's

The same loop as the other slices' ([`games/README.md`](../README.md), [ADR-0027](../../docs/decisions/0027-vertical-slice-and-pain-point-loop.md)): this file holds the game's milestones and a pain-point log; [`/ROADMAP.md`](../../ROADMAP.md) is the only plan for engine work. A pain point that needs engine work becomes an item there tagged *hiker P\<n\>*, and the milestone it blocks lists it under "Unblocked when". A milestone is done when its screenshot or behavior is reviewed, not when its code compiles. The game code stays thin on purpose: where the engine falls short, the gap is logged here rather than built around in the crate.

## Milestones

**Now:** M0 signed off on 2026-12-10 after the user's play-test of the release build (`cargo run --release -p hiker`): "looks pretty good". Next is M1, blocked on the engine items listed under it (`/ROADMAP.md`, "Hiker M1 blockers"); one animator and clips by name (phase 94), root motion (phase 95), mouse scroll (phase 96) and the engine's third-person controller and camera (phase 97) are done.

### M0 — Assets proven, scaffold ✅

The crate (`hiker`, the shared CLI and MCP server over its registry), the character and its clips by manifest, the trail's world reused, a minimal third-person controller in the game, a baseline screenshot set and the first pain-point pass.

- **The character** (`assets-src/rocketbox.toml`, `tools/asset-fetch/rigs/rocketbox.py`): Rocketbox's Male_Adult_05 (field vest, green top, brown trousers, walking shoes), 1.81 m, facing +Z with his feet at y = 0. 7,836 triangles in three skinned parts (body 4,374, head 3,082, hair cards 380) on one 80-joint `Bip01` skeleton, seven 2,048² textures. 14 clips, converted in headless Blender and made in-place (their ground motion printed per clip and taken out): idle (11.7 s), idle_look, walk (1.067 s, 1.40 m/s), run (0.767 s, 3.07 m/s), walk/run start and stop, walk↔run, and 90° and 180° turns each way.
- **The world** is the trail's (ADR-0086): `scenes/hillside.toml` and `scenes/kit` are links to the trail's generated libraries, the hiker's store holds their assets (the trail's Poly Haven fetch and generator, run with the hiker's `--assets-dir`), and the sky, sun, haze and wind are the trail's settings. The registry starts from the trail's, which knows the firs' `Perch` (P17). `hiker package` copies the libraries in as files.
- **The controller** (`src/hiker.rs`, `src/orbit.rs`, ~550 lines with their checks and unit tests): the engine's `FirstPerson` capsule is the body, its yaw and pitch the camera's orbit, so WASD walks relative to the camera, Shift runs, Space jumps and the character physics climbs (`step_height = 0.25`); walk and jog speeds are the clips' own. `Hiker`, the prefab's shared component, puts each of the three parts on the body, turns them toward where it's going (9 rad/s) and picks idle, walk or run by speed (with hysteresis), crossfaded over 0.25 s, playing walk and run at the body's speed over the clip's. `OrbitCamera` puts the camera 3.6 m behind the view and 0.5 m right of a pivot at the shoulders, pitch clamped to −1.0…0.6, pulled in short of what one ray from the pivot hits.
- **Tests** (no GPU; a 152 KB fixture store holds the skeleton and the walk clip, and the tests import the trail's committed heightmap): `tests/walk.rs` (the three parts on the body facing up the trail; holding W walks ~2.4 m in 2 s playing the walk on every part; W+D turns the hiker half right while the camera stays; the camera behind, and pulled in out of the ground looking up; letting go after running crossfades to the idle) and `tests/cli.rs` (inspect, run and test over a copy of the scene whose idle is the walk (P13), the real scene failing on the missing idle, errors, `hiker mcp`, the links to the trail's files, the fixture store, the credits). `tests/play.rs` is the usual ignored windowed smoke test.
- **Screenshots** (1280×720, at tick 60): [`m0`](screenshots/2026-12-09-m0.jpg) (`hiker render`: the hiker standing at the bottom of the trail seen from behind and above, the path climbing into the wood), [`m0-close`](screenshots/2026-12-09-m0-close.jpg) (a scratch copy with the camera at 1.7 m, over the shoulder), [`m0-walk`](screenshots/2026-12-09-m0-walk.jpg) (the same, walking at tick 100, made by starting the body at walking speed with no acceleration or braking, since a render can't hold W: P15). The figure reads as a person in the wood, lit by the same sun; the hair cards show dark flecks on the crown up close (P8).
- **Measured** (release, radv on an RX 9060 XT): in a window standing at the start, 30 fps where the trail at its own start holds 60 (P16). Hiding the hiker changes nothing.

### M1 — A character that moves right

Walking, running, starting, stopping and turning look like a person doing them: feet planted while they're down, the body carried by the clip rather than slid under it, one animator for one character, a camera that stays out of the trees and can be judged walking from a headless render.

Unblocked when (engine, in `/ROADMAP.md` Now order, under "Hiker M1 blockers"):
- [x] One animator per skeleton (P2), and clips by name (P3) (phase 94, ADR-0087)
- [x] Root motion (P1), and phase-matched switching between loops (P4) (phase 95, ADR-0088)
- [x] A third-person controller and camera in the engine, with a shape-cast in physics and Lua (P9, P11, P14, P18, P19) (phase 97, ADR-0090)
- [ ] Input in recordings, so a walk renders and tests headless (P15)
- [x] Mouse scroll, for the camera's distance (P12) (phase 96, ADR-0089)
- [ ] Why the raised view costs twice the trail's frame (P16)

Game-side: ✅ the controller and camera moved onto the engine's; the start, stop and turn clips played from the gait choice. Starts and stops came first (phase 95, in the game's `Hiker`); the wheel zoomed the game's orbit (phase 96). In phase 97 the game's `Hiker` and `OrbitCamera` (`src/hiker.rs`, `src/orbit.rs`) were deleted: the player is the engine's `ThirdPerson` capsule carrying the body part, `Locomotion` on the body names walk_start/walk_stop/run_start/run_stop and their in-step windows, and the camera is a `ThirdPersonCamera` (3.6 m, pivot 0.65, shoulder 0.5). The game crate is the trail's registry and nothing else. The player starts 1.5 cm over the trail (it was 35 cm, falling for its first ticks). Turns are M2.

### M2 — On the slope (proposed)

The whole trail walked and run in third person: feet on the ground on a 28% slope, steps and roots climbed, turns on the spot played as turns.

Unblocked when (engine, provisional): foot IK on terrain (P5), a step-up that holds at box corners and character settings on the body (campsite P24, ADR-0036), turn-in-place from the turn clips (P1, P4).

### M3 — A hiker, not a mannequin (proposed)

Behaviour: an animation state machine with layers and additive clips (looking around, breathing over any gait), synced walk–run blending and events (footsteps on the trail's ground, as sounds), something attached to a joint (a backpack or a pole), jumping and falling.

Unblocked when (engine, provisional): state machine, layers, additive, sync groups and events (P4); attachment to a joint (P6).

### M4 — Close up and shipped (proposed)

Looks and size: the character up close (hair, contact shadows), skinned levels of detail, compressed clips and textures sized at import, and a package someone else can run.

Unblocked when (engine, provisional): skinned LOD and texture downsizing (P7), hair cards (P8), clip compression (P13).

## Pain-point log

Severity: **high** blocks a milestone or badly hurts the look; **med** is real friction with a workaround; **low** is a papercut.

| ID | Found | Pain point | Sev | Triage |
|---|---|---|---|---|
| P1 | M0 | No root motion. Rocketbox's locomotion carries the body over the ground (walk 1.50 m a cycle, run 2.36 m, walk_start 0.61 m, walk_stop 1.39 m, the turns 90° and 180°), and the engine can only play a clip in place, so the asset hook takes the motion out and prints it for the game to apply. Walk and run loop cleanly at a matching capsule speed, but anything that changes speed or heading slides: a start or a stop from the speed curve, and turning on the spot is the model spun at 9 rad/s with the idle playing (the turn clips take 2.2–2.4 s and aren't used). | high | engine → root motion: **done for walk, run, starts and stops** (phase 95, ADR-0088; the clips carry the capsule through the character physics, ~97.5% of their motion on the trail); turning on the spot from the turn clips is M2 |
| P2 | M0 | One character is three entities, each with its own `Animator` on the same skeleton (the import makes a part per mesh and the Rocketbox mesh has three materials). Every clip switch is written three times, the pose is sampled three times a tick (3 × 80 joints), and the game's `Hiker` component is repeated on every part. Nothing stops the parts drifting apart if one is written differently. | high | **closed** (engine [ADR-0087](../../docs/decisions/0087-one-animator-per-skeleton-and-clips-by-name.md); game 2026-12-10): the prefab's one `Animator` is on the body, the head and hair are `PosedBy` it (its pose and `Transform`, sampled once a tick), and `Hiker` is on the body alone |
| P3 | M0 | Clips are referenced by hash. The import's fragment lists them by name in a comment, repeated once per part (14 lines × 3); the scene copies them into its own comment and into `Hiker`'s `idle`/`walk`/`run`. A re-export with new hashes means editing them by hand. | med | **closed** (engine [ADR-0087](../../docs/decisions/0087-one-animator-per-skeleton-and-clips-by-name.md); game 2026-12-10): `Animator.clips` holds the import's 14 clips by name, pasted from `engine import --prefab hiker`; `clip` and `Hiker`'s `idle`/`walk`/`run` are names |
| P4 | M0 | Animation is one clip at a time and a two-way crossfade. No phase matching (walk → run starts the run from frame 0 whatever foot is down), no blend by speed between walk and run, no layers or additive clips, no state machine, no events (end of a clip, a foot down), so a start or stop clip can't hand over when it ends. | high | engine → state machine, layers, sync groups and events (hiker M3); phase-matched switching between loops is done (`Animator.sync`, phase 95), and the hiker hands a start or stop over by its length (`clip_info`) |
| P5 | M0 | No foot IK. On the trail's ~28% steepest slope, with a stride of ~0.7 m, the uphill foot of a stance sinks ~10 cm into the ground and the downhill one floats ~10 cm; the capsule's round bottom also stands ~1 cm high there. On the gentle start it's barely visible. | high | engine → foot IK on terrain (hiker M2) |
| P6 | M0 | Nothing attaches to a joint: no way to put a backpack on the spine, a hat on the head or a pole in the hand and have it follow the pose. | med | engine → attachments (hiker M3) |
| P7 | M0 | No skinned levels of detail (`--lod` skips skinned parts), and textures go into the store at their source size: seven 2,048² maps, 37.8 MB of PNG in the store and ~150 MB of uncompressed RGBA8 on the GPU with mips, for a 7,836-triangle character usually 5 m away. The meshes themselves are 72 KB. | med | engine → skinned LOD, texture size at import (hiker M4) |
| P8 | M0 | The hair is alpha-tested cards, and up close the crown shows dark flecks along the cards' edges ([`m0-close`](screenshots/2026-12-09-m0-close.jpg)): no alpha-to-coverage, no hair shading. | med | engine → hair cards (hiker M4) |
| P9 | M0 | There's no third-person controller or camera in the engine, only first person (ADR-0046). The sandbox has its own third-person code (`games/sandbox/src/camera_follow.rs`, `player_control.rs`), and the hiker now has a third, built around `FirstPerson`. | high | engine → a third-person controller and camera (hiker M1); **closed** 2026-12-30 (phase 97, ADR-0090): `ThirdPerson`, `Locomotion` and `ThirdPersonCamera` in `engine-controller`; the sandbox's and the hiker's copies deleted |
| P10 | M0 | `engine test … \| head` (any command whose stdout is closed early) ends in `INTERNAL_PANIC` ("failed printing to stdout: Broken pipe") instead of exiting quietly. | low | engine → Known issues |
| P11 | M0 | The camera can only be kept out of things with one ray (`PhysicsState::cast_ray`; Lua has `engine.raycast`): no shape-cast or sweep in physics or Lua. A thin ray misses a trunk the camera's near plane still clips beside it, and the firs' crowns have no collider at all, so the camera goes into them. | high | engine → shape-casts in physics and Lua (hiker M1); **closed** 2026-12-30 (phase 97, ADR-0090): `PhysicsState::cast_shape` (sphere, capsule) and Lua's `engine.shape_cast`; the camera sweeps a 0.2 m sphere from the pivot. The firs' crowns still have no collider |
| P12 | M0 | No mouse scroll, so the camera's distance can't be zoomed; no gamepad; Lua can't read `MouseDelta`, so a camera can't be scripted. | med | engine → mouse scroll (hiker M1); **closed** 2026-12-10 (phase 96, ADR-0089): scroll in lines, Lua reads the mouse's motion and scroll, the wheel zooms the orbit (1.5–8 m); gamepad stays in the backlog |
| P13 | M0 | Clips are stored as every key of every joint: 128 KB a second, 4.37 MB for the 14 clips' 34 s; the 11.7 s idle alone is 1.46 MB, too big for the tests' fixture store. Stepping a scene samples its clips, so the CLI tests run a copy of the scene whose idle is the walk, and the walk tests hold W from the first tick (the alley's P53, again). | med | engine → clip compression (hiker M4); stepping without animation assets is already in the backlog (alley P53) |
| P14 | M0 | `FirstPerson` as a third-person body: Shift runs only while W is held (Shift with A, S or D walks), since it jogs only moving forward; its pitch limit is ±1.5, clamped to the orbit's range by the camera system after the fact; its `velocity` is the push, not what got through, so walking into a trunk plays the walk on the spot. | med | engine → with the third-person controller (P9); **closed** 2026-12-30 (phase 97, ADR-0090): Shift runs whichever way; pitch is the camera's own range; `velocity` is what got through, and blocked head-on the gait goes to the idle |
| P15 | M0 | A headless command has no input: a recording with `inputs` is `RECORDING_INVALID` (not replayed yet), so a walking frame can't be rendered or a walk run through `test`/MCP. The `m0-walk` screenshot started the body at walking speed with acceleration and braking set to 0. Judging foot-slide and turns (M1) needs it. | high | engine → input in recordings (hiker M1) |
| P16 | M0 | The third-person view costs about twice the trail's first-person one at the same spot. In a window, standing at the start: 30 fps against the trail's 60, GPU 27.5 ms (shadows 9.4, main 17.8) against 14.4 (5.3, 9.0). Offscreen standing (`render --frames 30`) 17.3 against 12.3 ms, nearly all the main pass's meshes (14.1 against 9.4). Hiding the hiker, or turning off its shadow, changes nothing: it's the view, ~0.35 m higher and 3.6 m back, seeing more of the wood and its ground cover. | high | engine → measure why (hiker M1) |
| P17 | M0 | The trail's hillside library carries the trail's own component (`Perch`, on the firs' trunks), so another game can't load it without that component: the hiker's registry starts from `trail::components()`, a crate dependency on another game. | low | accepted: the trail is the hiker's world, and a dependency is the honest way to say so |
| P18 | M0 | The camera's pull-in and let-out are instant: passing a trunk, it snaps in and back out in a tick. | low | engine → with the third-person camera (P9); **closed** 2026-12-30 (phase 97, ADR-0090): pulled in at once, let out eased over 0.3 s, the zoom eased over 0.12 s |
| P19 | M0 | A `FirstPerson` body placed a centimetre over the ground spends its first tick airborne (`grounded` starts false), at air acceleration, so the first tick of holding W is too slow to start the walk. The walk tests set `grounded` before stepping. | low | engine → with the third-person controller (P9); **closed** 2026-12-30 (phase 97, ADR-0090): either controller probes the ground with its own shape when it isn't grounded, and queries see a body from its first tick; the tests no longer set `grounded` |
| P20 | M0 | No jump or fall clips: Space jumps the capsule and the hiker keeps walking (or idling) in the air. Rocketbox has jumps; they weren't converted. | low | game (M3) |
