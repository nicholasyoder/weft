# History: phases 59–76 — The alley ships; the trail

Moving doors, skinned animation, spatial audio, required components, JPEG storage, the trail slice, LOD and impostors, terrain, haze (2026-12-04 to 2026-12-05). Part of the [build log](README.md).

---

## Phase 59 — Moving doors: kinematic bodies follow their Transform — **done** (2026-12-04)

**Goal**: the first engine item blocking alley M3. The shutter's curtain rolls up and the gate's leaves swing with their colliders, the first-person player collides with them while they move, and a big mover doesn't recapture the light probes every frame (*alley P32*). See [ADR-0059](../decisions/0059-moving-doors-kinematic-bodies-follow-their-transform.md).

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

**Goal**: the second engine item blocking alley M3. A game shows and hides a mesh without removing its `MeshRef`: the key picked up, the curtain rolled away, the campsite's pit logs appearing as they're gathered (*campsite P33*). See [ADR-0060](../decisions/0060-a-visibility-switch-for-drawables.md).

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

**Goal**: the third engine item blocking alley M3: the rat scurrying along the wall (*alley P16*), with whatever the animation pipeline (ADR-0015) was missing for it. See [ADR-0061](../decisions/0061-an-animated-rat-rig-from-skin-weights-and-clip-crossfades.md).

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

**Goal**: the fourth engine item blocking alley M3: sound placed in the space (the city through the gate, the aircon units' hum, the lamps' buzz), attenuated by distance and panned for the listener, with `mix` still offline and deterministic (*campsite P25*). See [ADR-0062](../decisions/0062-spatial-audio-one-placement-function-for-mix-and-play.md).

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

**Goal**: the last engine item blocking alley M3: the errand's key pickup and the gate or shutter open on a left click, so the engine needs mouse buttons (*campsite P13*). See [ADR-0063](../decisions/0063-mouse-buttons-in-input-and-presses-latched-to-a-tick.md).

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

**Goal**: the first engine item blocking alley M4: a physics body without a `Transform` fails loudly instead of being left out of physics (*alley P51*: the yard's walls, collider-only parts in a prefab placed without a `Transform`, let the player through without a word), and everything else silently skipped the same way. See [ADR-0064](../decisions/0064-components-declare-what-they-need.md).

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

**Goal**: the second engine item blocking alley M4 (*alley P54*). A skinned mesh was never culled, since its bind-pose bounds don't hold its animation, so the alley's one rat drew into every view. With its shadow on, it redrew all 34 shadow layers every frame (4 ms), so its shadow was off. Then profile the skinned draw itself. See [ADR-0065](../decisions/0065-skinned-meshes-cull-by-their-posed-joint-boxes.md).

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

**Goal**: the Now item pulled forward before the trail (*campsite P5, alley P15*). Import decoded every texture and stored it as an RGBA PNG, about 2.5× a JPEG source, so the packaged alley was 291 MB, 181 MB of it 101 1K textures. Store a JPEG as itself instead, with the same pixels on screen, and measure the alley's package before and after. See [ADR-0066](../decisions/0066-jpeg-textures-stored-as-jpeg.md).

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

**Goal**: with the alley signed off at M4, start a third slice that pushes the engine where neither earlier one did: open terrain, foliage by the thousand and long views, a few hundred metres across. The user chose the setting (a hillside trail through woodland in daylight, walked in first person, CC0 assets, no water); M0 builds the hill with the engine as it is and logs what hurts. See [ADR-0067](../decisions/0067-the-trail-as-the-third-vertical-slice.md).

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

**Goal**: the first half of the trail's M1 blocker "Mesh LOD and impostors" (*trail P5*): distant copies of a mesh drawn with a fraction of its triangles, generated at import, so the fir wood stops costing ~0.45 ms a fir wherever it stands. See [ADR-0068](../decisions/0068-mesh-lod-generated-at-import-and-chosen-by-screen-size.md).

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

**Goal**: the second half of the trail's M1 blocker "Mesh LOD and impostors" (*trail P5, P6*): the farthest copies of a detailed object drawn as a picture of it on one card, baked at import, so the trail's wood can go back to its full density. See [ADR-0069](../decisions/0069-impostors-baked-at-import-as-the-last-level.md).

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

**Goal**: the trail's second M1 blocker, "Heightmap terrain with blended ground materials" (*trail P1, P3, P11; campsite P11*): the hill drawn from a heightmap, painted with several ground materials blended by masks, with a macro variation to break the tiling, so the path is worn into the floor instead of laid on it. The heightfield collider was planned for M2 (*P2, P4, P7*), but it was pulled forward. The terrain made the box fit obsolete, and keeping 10,000 boxes in step with the new surface would have meant porting the box fit only to delete it a milestone later. See [ADR-0070](../decisions/0070-heightmap-terrain-with-blended-ground-layers.md).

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

**Goal**: the trail's last M1 blocker, "Distance haze" (*trail P10*): aerial perspective, height and distance fog toward the sky's color, so the far slopes and the far wood recede. Off by default, so the campsite and the alley render byte-identically. See [ADR-0071](../decisions/0071-distance-haze-as-analytic-height-fog-per-fragment.md).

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
