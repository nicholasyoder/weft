# Alley — vertical slice roadmap

A back alley at dusk going into night, between a three-storey apartment block and a four-storey brick factory, built from Poly Haven's CC0 "hidden_alley" collection and walked in first person. Street lamps, a floodlight and lit windows light it; an iron gate closes the far end. The second vertical slice ([ADR-0047](../../docs/decisions/0047-the-alley-as-the-second-vertical-slice.md)): where the [campsite](../campsite/ROADMAP.md) was one sunlit clearing, the alley is night-time, many lights, an enclosed space, and a scene assembled from modular kits, which is the engine work it exists to drive.

```
cargo build -p engine-cli --bin engine
python3 tools/asset-fetch/polyhaven.py games/alley/assets-src/polyhaven.toml --assets-dir games/alley/assets   # needs Pillow: restores the glass's alpha (P21)
python3 tools/asset-fetch/direct.py games/alley/assets-src/audio.toml --assets-dir games/alley/assets   # needs ffmpeg + numpy
python3 games/alley/assets-src/facades.py              # only after editing its layout tables: regenerates scenes/facades.toml
python3 games/alley/assets-src/check_layout.py         # after moving anything: z-fighting kit pieces, props in walls or each other, props off the ground
cargo run -p alley                                     # play: mouse or arrows look, WASD walks, Shift jogs, Space jumps, Esc quits
cargo run -p alley -- render --to shot.png             # one headless frame, 1280x720
cargo run -p alley -- mix --to amb.wav --ticks 3600    # one minute of the ambience, headless
cargo run -p alley -- inspect --format json            # any `engine` subcommand, over the game's registry
cargo run -p alley -- mcp                              # the MCP tools over stdio, same registry
cargo run --release -p alley -- package --out dist/alley   # a standalone build
```

## How this roadmap relates to the engine's

The same loop as the campsite's ([`games/README.md`](../README.md), [ADR-0027](../../docs/decisions/0027-vertical-slice-and-pain-point-loop.md)): this file holds the game's milestones and a pain-point log; [`/ROADMAP.md`](../../ROADMAP.md) is the only plan for engine work. A pain point that needs engine work becomes an item there tagged *alley P\<n\>*, and the milestone it blocks lists it under "Unblocked when". A milestone is done when its screenshot or behavior is reviewed, not when its code compiles.

## Milestones

**Now:** M0 is done (2026-12-02). M1's engine blockers are in [`/ROADMAP.md`](../../ROADMAP.md)'s Now section, under "Unblocks alley M1", in the order below. Engine items use the same bold names there; tick them here too when they land.

### M0 — Scaffold ✅

The crate (`alley`, the shared CLI and MCP server over its registry), the engine's shared first-person controller ([ADR-0046](../../docs/decisions/0046-shared-first-person-controller.md), lifted out of the campsite for this game: P14 of the campsite's log), manifest-driven CC0 assets, the scene with prefabs, colliders and lamps, ambient audio, a baseline screenshot set, and the first pain-point pass.

- **Layout**: a straight alley 6 m wide and 42 m long, north–south (the player starts near the south end, z = 17, facing north). The west wall is the apartments kit, 14 modules of 3 m by 3 storeys (9 m, plus its cornice and crown); the east wall is the factory kit, 14 modules by 4 storeys (12 m), with two 6 m garage doors and a door opening holding the graffitied roller shutter. At the north end a 3 m brick wall crosses the alley with the iron gate in its middle; at the south end, the mouth, three concrete barriers and a pole lamp (and an invisible box across the gaps) keep the player in. Along the walls: a covered car, two bins, a utility cabinet, three air-conditioning units, two stacked tyres and a manhole cover. The asphalt street is a 100 m plane, so it carries on past both ends.
- **Walls**: [`assets-src/facades.py`](assets-src/facades.py) generates [`scenes/facades.toml`](scenes/facades.toml) (three prefabs, `west_facade`, `east_facade` and `end_wall`, 418 parts) from the kits and the layout tables at its top, one token per 3 m column per storey (`ws` a small window, `ds` a door, `G g` a garage door, `*` a lit window). The kits' glTFs are catalogues, not buildings (P2, P3). The scene places each wall with one Transform. Each wall's collider is one box behind its face.
- **Lighting**: dusk from `qwantani_dusk_2_puresky` (the sunset's band turned to the north, over the gate) at `map_intensity = 0.15`, `ground_albedo` for its missing ground, a faint cool moon (the only shadow caster), four wall lamps and a pole lamp (warm point lights, intensity 25, range 16, glowing glass and bulbs), a cold floodlight over the shutter, eight lit windows (emissive glass), bloom 0.06, exposure +0.5. Each lamp's light is a part of its prefab, at the bulb.
- **Audio**: a 96 s seamless loop of a quiet city night (distant traffic, air-conditioning hum; CC0, Freesound) at volume 0.35.
- **Assets**: 16 Poly Haven assets (14 models, a texture and the 2K sky) and one Freesound sound, ~80 MB downloaded; the rebuilt store is ~190 MB, gitignored like the campsite's ([ADR-0027](../../docs/decisions/0027-vertical-slice-and-pain-point-loop.md)). Credits in [`NOTES.md`](NOTES.md).
- **Tests** (no GPU or store needed): `tests/cli.rs` (inspect, the prefab instances, the lamps' lights, the dado behind ground-floor windows and wall fixtures on plain wall (added after the play-test), `run`/`test` determinism, errors, `alley mcp`, every fetched asset credited) and `tests/walk.rs` (the start, a jog from the start to the shut gate, both walls at both ends and the middle, the closed mouth, the car).
- **Screenshots** (1280×720, at tick 60): [`baseline`](screenshots/2026-12-02-baseline.jpg) (`alley render`, the start, looking north), [`baseline-gate`](screenshots/2026-12-02-baseline-gate.jpg) (halfway, toward the gate, the shutter and floodlight on the right), [`baseline-lamp`](screenshots/2026-12-02-baseline-lamp.jpg) (up at the first wall lamp), [`baseline-mouth`](screenshots/2026-12-02-baseline-mouth.jpg) (back toward the mouth).

**M0 follow-up after the play-test** (2026-12-03). The user played M0 and found three placement mistakes; a sweep with close renders of every lamp, door, aircon unit, the gate end, both ground floors and the props along the walls, and a new check script, found more. All are fixed game-side (P19):

- **The window aprons' shimmer.** The apartments' windows have a panelled apron down to their storey's floor, and on the ground floor a plain dado band ran behind it: the dado's front face, 4 cm proud, stood in front of the apron's recessed panels, and the two z-fought. The kit has no dado for windows, so each ground-floor window column now uses the dado cut for the door of the same width, whose gap the apron fits (`facades.py`'s table). The factory's large windows also reach down into its dado, so its ground floor uses its medium window there instead. `check_layout.py` finds no overlapping kit surfaces in either wall now (before, it flagged all six of the apartments' ground-floor windows against their dado). Before/after: [`dado-before`](screenshots/2026-12-03-m0-fix-dado-before.jpg), [`dado-after`](screenshots/2026-12-03-m0-fix-dado-after.jpg).
- **The aircon units.** The one over the apartments' door is on plain wall, 1.9 m up (its top 7 cm under the first-floor windows' aprons); the factory's moved out of a tall window's frame to plain ground-floor wall under the sill band. [`aircon-before`](screenshots/2026-12-03-m0-fix-aircon-before.jpg), [`aircon-after`](screenshots/2026-12-03-m0-fix-aircon-after.jpg).
- **The floodlight** stood on the shutter's roller box, which would sit between it and the ground it lights. It's now beside the shutter, 2.55 m up, clear of the box. The shutter is no longer stretched: the door's hole is 1.0 × 2.2 m, so the scan covers it and fits the dado's gap (P11). [`flood-before`](screenshots/2026-12-03-m0-fix-flood-before.jpg), [`flood-after`](screenshots/2026-12-03-m0-fix-flood-after.jpg).
- **The factory's wall lamps** were on column joints, cutting into the sill band at 3 m and the tall windows' frames 8 cm from each joint. Each is now centred on a plain first-floor column (columns 0 and 7 of `facades.py`'s east layout), above the band, its bulb ~4.2 m up; one is over a door. The apartments' second lamp moved to a joint between two small windows (it was 0–4 cm from a double window's frame).
- **Props**: the utility cabinet moved off the factory's dado and away from a window, onto plain wall; the bins stand clear of the apartments' dado; the top tyre rests on the one below; the manhole is set into the street.
- **Tests**: `ground_floor_windows_stand_in_a_gap_in_the_dado`, and `wall_fixtures_hang_on_plain_wall` (no aircon, lamp or floodlight in a column and storey that has a window or door piece, except a lamp on a column joint). Both fail on the M0 scene.
- Screenshots: the four baselines are re-rendered in place (the start view's aircon unit moved).
- Left over: the end wall's 1.5 m pieces are zero-thickness planes, so the gate's opening has knife-thin edges, and the walls' trims end in cut faces at the alley's mouth (the kit's mirrored end caps aren't placed: the generator keeps one copy of each module). Both are M2's (P20).

What's wrong in them, logged below: the alley is lit as evenly as an open square, because image-based lighting sees the whole sky from the bottom of a 6 m canyon, so the sky had to be dimmed to let the lamps show (P1); the window glass is opaque and milky (P5); the lamps are omnidirectional and cast no shadows, so the floodlight lights the wall above itself and nothing shadows the lamplight (P6, P7); the moon's shadows stop ~26 m out (P18); the sky's hazy lower half shows past the barriers (P9).

### M1 — Looks right at dusk and night

The alley reads as an enclosed street lit by its lamps, not an evenly lit square: dark where the sky can't reach, pools of light under the lamps, the floodlight a cone, lamp shadows, glass that reads as glass, and a chain-link fence. Then the sky goes from dusk to night (a second HDRI and the campsite's crossfade, [ADR-0040](../../docs/decisions/0040-environment-map-crossfade.md)). Judge a new screenshot set side by side with M0's.

Unblocked when (engine, in `/ROADMAP.md` Now order, under "Unblocks alley M1"):
- [x] **Alpha modes on import + alpha cutout** (P5): glass that isn't milky, the fence's wire and the aircon grille's holes ([ADR-0048](../../docs/decisions/0048-alpha-modes-cutout-and-a-blend-stand-in.md); the glass is `"blend"` and darkened when unlit, the grille a cutout, before/after: [`m1-alpha-*`](screenshots/), e.g. [`glass-before`](screenshots/2026-12-03-m1-alpha-glass-before.jpg)/[`glass-after`](screenshots/2026-12-03-m1-alpha-glass-after.jpg), [`grille-before`](screenshots/2026-12-03-m1-alpha-grille-before.jpg)/[`grille-after`](screenshots/2026-12-03-m1-alpha-grille-after.jpg))
- [ ] **KHR_texture_transform on import** (P4): the chain-link fence imports at all
- [ ] **Spot lights** (P6): the floodlight, and the lamps' downward throw
- [ ] **Shadows from spot and point lights** (P7)
- [ ] **Cascaded shadow maps** (P18, campsite P17): the moon's shadows down the whole alley
- [ ] **Local light probes** (P1): image-based lighting that knows the alley's walls are there. Last, so the probes are judged with the lamps, glass and shadows in place

Game-side for M1: add the chain-link fence at the mouth (replacing the invisible box; its wire's alpha is restored by the fetch, and it wants `alpha_mode = "mask"`), ~~dark glass on the unlit windows~~ (done with P5: `facades.py`'s `UNLIT_GLASS`), the lamps as spot lights, a night HDRI and the dusk-to-night fade, and re-tune the sky's intensity and exposure once P1 lets the sky be bright again.

### M2 — Walkable and scaled

Colliders that fit the shapes (doors and sills, not one box per wall), the collection's other kits (the fire escape, gutters and downpipes, electricity poles; P3), the alley's mouth opening onto a street with something across it rather than a haze (P9), and comfortable performance at this draw count (475 drawables at M0, one draw each, no culling). Comfortable controller tuning at real scale is already the campsite's.

Unblocked when (engine, to be pulled into Now when M1 is done):
- [ ] **Frustum culling + instanced drawing** (P12)
- [ ] **Nested prefabs (kits)** (P3), and import keeping glTF node names (P2), so a kit is a prefab library and not a generator script
- [ ] Physics: compound or mesh colliders (campsite P18), if per-module boxes aren't enough

### M3 — The errand and ambient life

A small errand (find a key, then open the roller shutter or the iron gate), the rat scurrying along the wall, maybe a car passing the mouth, and sound placed in the space (the city through the gate, the aircon units' hum where they are, the lamps' buzz).

Unblocked when (engine, provisional):
- [ ] Moving doors: the shutter rolling up and the gate's leaves swinging, with their colliders (kinematic bodies that move with their Transform, and a visibility switch, campsite P33)
- [ ] An animated rat (P16): the 1K glTF has no rig or clip; a rigged and animated source, or the FBX converted with an animation
- [ ] **Spatial audio** (campsite P25)
- [ ] Mouse buttons (campsite P13), if picking up the key wants a click

### M4 — Ship it

A standalone build someone else can run, free of the slice's most visible flaws by then. Packaging exists ([ADR-0044](../../docs/decisions/0044-self-packaging-game-binaries.md)); the M4 list is decided when M3 is done.

## Pain-point log

Severity: **high** blocks a milestone or badly hurts the look; **med** is real friction with a workaround; **low** is a papercut.

| ID | Found | Pain point | Sev | Triage |
|---|---|---|---|---|
| P1 | M0 | The alley is lit like an open square. Image-based lighting sees the whole sky from every point, so the street and the bottom of the walls, which in a 6 m canyon under 9–12 m walls see a narrow strip of sky, get the full dusk sky's light. At `map_intensity = 1` the street and walls read as overcast day at any exposure and the lamps barely show. Dimmed to 0.15, the lamps' pools show, but the visible sky is dimmed with it, and the shading is still flat. | high | engine → "Local light probes" (Now, alley M1). SSAO (rendering backlog) would add contact darkening, not the canyon's missing sky |
| P2 | M0 | The facade kits import as anonymous parts: `engine import` names them `imported_0`... and bakes each glTF node's catalogue position into its mesh. Placing one module meant walking the glTF's nodes in the importer's order to find which part is which, and cancelling its position with the part's Transform. | med | engine → assets backlog (import names parts after their glTF nodes; parent/child hierarchy). Game: `assets-src/facades.py` does the mapping |
| P3 | M0 | No nested prefabs, so a wall can't be built from module prefabs: each part repeats its module's mesh and material hashes, and the walls are a 2,578-line generated `facades.toml`. The collection's fire escape and gutters are kits too, and were left out for now. | med | engine → scene format backlog's nested prefabs item (M2). Game: the generator |
| P4 | M0 | `modular_chainlink_fence` doesn't import: its glTF requires `KHR_texture_transform`, which the glTF loader rejects (`ASSET_GLTF_PARSE_ERROR`). The fence was dropped from the manifest. | med | engine → "KHR_texture_transform on import" (Now, alley M1; maps onto `Material.uv_scale`/`uv_offset`, ADR-0028) |
| P5 | M0 | glTF alpha modes are ignored on import: the kits' window glass (`BLEND`) renders opaque with the atlas's pale glass texels, so every unlit window is a milky pane; the aircon grille's `BLEND` + opacity map is solid. The fence's wire would be a sheet. | high | closed by the engine item "Alpha modes on import + alpha cutout" ([ADR-0048](../../docs/decisions/0048-alpha-modes-cutout-and-a-blend-stand-in.md), 2026-12-03), pending the M1 play-test. The glass is `"blend"` (dark glass, over black), the grille a cutout. The glass's alpha came back through the fetch tool (P21) |
| P6 | M0 | No spot lights. The floodlight should throw a cone onto the shutter and the street; as a point light it lights the wall above itself as brightly as the ground. The wall lamps light their wall above them too. | high | engine → "Spot lights" (Now, alley M1) |
| P7 | M0 | Only the directional light casts shadows. At night the lamps are the key lights, and their light reaches through the car, the bins and the barriers. | high | engine → "Shadows from spot and point lights" (Now, alley M1) |
| P8 | M0 | Nothing reports a mesh's bounds (campsite P19 again): the props' colliders and placements came from a throwaway script reading the glTFs' accessor bounds through their node transforms. | low | engine → assets backlog (campsite P19's item) |
| P9 | M0 | Past the alley's open ends (over the barriers at the mouth, through the gate's bars) the sky's lower half shows: the pure sky has no ground, so below the horizon it's a lilac haze. `ground_albedo` replaces it only in the lighting. | low | engine → rendering backlog (draw the ground below the horizon in the visible sky). Game (M2): close the mouth with a street and a building across it |
| P10 | M0 | Several scans hold two variants side by side in one file (a clean and a rusty bin, a clean and a rusted aircon unit, a plain and a graffitied shutter), baked at their offsets. Each prefab recentres the variant it uses with a Transform. | low | accepted: a prefab per variant is a fine authoring pattern |
| P11 | M0 | Colliders don't scale (campsite P20): the shutter is stretched 17% to fill its door opening, and its collider can't follow. | low | **closed** (game, 2026-12-03): the stretch was a mistake (P19). The door's hole is 1.0 × 2.2 m, which the unstretched 1.08 × 2.4 m shutter covers, and it fits the dado's gap exactly. The engine item stays for campsite P20 |
| P12 | M0 | 475 drawables, one draw call each with no culling, already at M0 with two walls and a dozen props; the collection's other kits would add hundreds more. Not measured in a window yet. | med | engine → "Frustum culling + instanced drawing" (M2). To measure at the play-test |
| P13 | M0 | Lights have no physical units, so the lamps' intensity (25), the floodlight's (30) and the windows' glow were set by eye against the sky's dimmed intensity, and will all move when P1 lets the sky come back up. | low | accepted for now: tune again at M1 |
| P14 | M0 | Freesound's HQ previews are now MP3 for most sounds; the Ogg the campsite used still exists at the same path for this one. The recording is very quiet (−38 dBFS peak), so the −6 dBFS loop lifts its hiss too. | low | accepted (tooling handles both; the engine imports WAV/Ogg, and `direct.py` decodes the loop with ffmpeg) |
| P15 | M0 | The store is ~2.3× its sources (campsite P5): ~190 MB from ~80 MB of downloads, most of it the kits' textures re-encoded as PNG. | low | engine → assets backlog (keep JPEG; texture compression) |
| P16 | M0 | `street_rat` is "rigged" on Poly Haven, but its glTF has no skin and no animation: the rig is only in the `.blend` (and maybe the FBX), and there's no clip either way. | med | engine/tooling → assets backlog (FBX/OBJ → glTF helper); an animated rat is M3's |
| P17 | M0 | Lit windows glow evenly across the pane (`emissive` with no mask), like a lightbox rather than a room behind glass. | low | accepted for now; revisit with P5's glass |
| P18 | M0 | The moon's shadows stop ~26 m from the camera's target (campsite P17): looking down the 42 m alley, the far end is unshadowed. | med | engine → "Cascaded shadow maps" (Now, alley M1) |
| P19 | M0 play-test | Placement mistakes, found by the user's play-test of M0: an aircon unit hung half inside a door's surround; the floodlight sat on the shutter's roller box, which would block its light; and the ground-floor windows' panelled aprons z-fought with the dado band behind them. A sweep found more of the same: the factory's wall lamps cut into its sill band and tall-window frames (its windows leave no room at the column joints), an aircon unit in a tall window's frame and another touching a window's apron, the utility cabinet sunk 9 cm into the factory's dado (and against a window), the bins 3 cm into the apartments' dado, the stacked tyre 5 mm above the one under it, and the manhole 4 cm proud of the street. Nothing in the engine reports any of this: a mesh's bounds aren't available (P8), and nothing flags coplanar surfaces. | med | **closed** (game, 2026-12-03). The fixes are in the M0 follow-up above. New `assets-src/check_layout.py` finds these mistakes (overlapping kit surfaces, props in walls or each other, props off the ground), and two tests keep the two worst fixed. Engine-side, bounds from import (P8) would make the prop check a CLI call |
| P20 | M0 play-test | Two finishing gaps the sweep found: the end wall's side pieces are the kit's flat wall module squeezed to half width, so the gate's opening has knife-thin edges with no reveal; and the facades' trims (dado, cornice, crown) end in cut faces at the alley's mouth, because the kit's end caps come in mirrored pairs and the generator keeps only one copy of each module. | low | game (M2): piers at the opening, and the generator choosing which copy of an end cap to place |
| P21 | M1 | Poly Haven's glTFs lose their alpha maps: a `BLEND` material's base-color image is named `<diffuse>-<alpha>` (Blender's merged image) but points at the plain diffuse JPEG, or for the aircon at the opacity map itself, so its grille's color was its opacity map. Importing glTF alpha faithfully gave every glass alpha 1. Found while checking P5's assets. | high | **closed** (tooling, 2026-12-03): `tools/asset-fetch/polyhaven.py` restores them (`restore_alpha`, writes `<id>.alpha.gltf`); `facades.py` imports the repaired kits |
| P22 | M1 | The scans' alpha modes don't match their content: the aircon grille and the fence's wire are `BLEND` with all-or-nothing alpha, which the blend stand-in would draw as black holes. | low | accepted: the prefab says `alpha_mode = "mask"` (one key), as the fence will |
| P23 | M1 | Until sorted blending exists, `"blend"` glass hides what's behind it: a lamp's bulb behind its glass, a lit room behind a window. The lamps' and floodlight's glass stay opaque and emissive (as at M0), and lit windows glow at `LIT` times the glass's alpha (P17 unchanged). | low | engine → rendering backlog (sorted alpha blending). Look call at the M1 play-test: whether the lit windows want more glow, and whether `UNLIT_GLASS` (0.4) is dark enough |
