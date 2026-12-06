# History: phases 42–58 — The alley: looks and scale

The alley vertical slice, alpha cutout, spot/point shadows, cascades, light probes, culling and instancing, nested prefabs and kits (2026-12-02 to 2026-12-04). Part of the [build log](README.md).

---

## Phase 42 — Second vertical slice scaffold: the alley — **done** (2026-12-02)

**Goal**: with the campsite finished at M4, start a second, larger vertical slice that pushes the engine where the campsite never did: night, many lights, an enclosed space, a scene assembled from modular kits. The user chose the setting (a back alley from Poly Haven's CC0 "hidden_alley" collection), the time of day (dusk into night) and the gameplay (a small errand plus ambient life, from M3). See [ADR-0047](../decisions/0047-the-alley-as-the-second-vertical-slice.md).

- **The first-person controller is an engine built-in.** The campsite's `FirstPerson`/`FirstPersonCamera` and their two systems moved unchanged (`git mv`) into a new crate, `engine-controller`, registered by `engine_cli::registry` under the same names, so the stock `engine`, `engine-mcp` and every game load a first-person scene. The campsite dropped its copy; its scene didn't change. Closes *campsite P14*. — **done** ([ADR-0046](../decisions/0046-shared-first-person-controller.md))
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

**Goal**: the first item in "Unblocks alley M1" (*alley P5*): glass that isn't milky, the aircon grille's holes, and a cutout the chain-link fence can use. Import glTF's alpha, draw `MASK` as a cutout in both passes, and give `BLEND` an honest stand-in until sorted blending exists. See [ADR-0048](../decisions/0048-alpha-modes-cutout-and-a-blend-stand-in.md).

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

**Goal**: the second item in "Unblocks alley M1" (*alley P4*): the chain-link fence imports, and stands at the alley's mouth seen from both sides. Accept `KHR_texture_transform` and map it onto the material's one UV transform ([ADR-0028](../decisions/0028-material-uv-transform.md)), and honor glTF's `doubleSided`, which ADR-0048 left for later. See [ADR-0049](../decisions/0049-texture-transform-rotation-and-double-sided-materials.md).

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

**Goal**: the third item in "Unblocks alley M1" (*alley P6*): a `spot` `Light` kind with a direction and inner and outer cone angles, through the light list ([ADR-0030](../decisions/0030-storage-buffer-light-list.md)) and the shaders, so the alley's floodlight throws a cone and its lamps stop lighting the wall above them. See [ADR-0050](../decisions/0050-spot-lights.md).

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

**Goal**: the fourth item in "Unblocks alley M1" (*alley P7*): the lamps and the floodlight cast shadows, so lamplight no longer passes through the car and the bins. Shadow maps for more than one light, spot lights first, then point lights, within a budget. See [ADR-0051](../decisions/0051-shadows-from-spot-and-point-lights.md).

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

**Goal**: the fifth item in "Unblocks alley M1" (*alley P18*, *campsite P17*): replace the sun's one fixed 26 m-radius volume with cascades, each texel-snapped. See [ADR-0052](../decisions/0052-cascaded-shadow-maps.md).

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

**Goal**: pulled into "Unblocks alley M1" ahead of local light probes (*alley P31*), so the probes are judged with the west wall's shadow in place. The alley's facades are one-sided shells, and single-sided meshes cull back faces in the shadow pass (ADR-0049), so the moon, behind the west wall, shone through it onto the street in window-shaped patches. The fix is a per-mesh option to cast from both sides, as Unity's "Two Sided" and Unreal's "Shadow Two Sided" do. See [ADR-0053](../decisions/0053-two-sided-shadows-from-one-sided-meshes.md).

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

**Goal**: the last engine item blocking alley M1 (*alley P1*). Image-based lighting saw the whole sky from the bottom of the alley's 6 m street, so the alley was lit like an open square and its sky had to be dimmed to 0.15. Light probes captured inside the scene, placed as boxes and blended by position, light the street and walls from what they see. See [ADR-0054](../decisions/0054-local-light-probes.md).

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

**Goal**: the first engine item blocking alley M2 (*alley P12*). Every drawable was a draw call of its own in the main pass, with no culling, and each shadow view and capture face drew its casters one by one. The alley's 479 drawables, mostly repeated facade-kit modules, made 479 main draws and 2,395 shadow draws over 34 views a frame, and M2 adds hundreds more modules. See [ADR-0055](../decisions/0055-frustum-culling-and-instanced-batches.md).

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

**Goal**: the second engine item blocking alley M2 (*alley P3*). Prefabs were flat ([ADR-0035](../decisions/0035-load-time-prefabs.md)): a part couldn't place another prefab, and a library couldn't include another. So the alley's walls are single prefabs with one part per module piece, each part repeating its piece's mesh and material hashes: 422 parts holding 58 distinct pieces, in a 2,578-line generated `facades.toml`. A kit should be a prefab library, one prefab per module, and a wall a prefab placing modules. See [ADR-0056](../decisions/0056-nested-prefabs-and-library-includes.md).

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

**Goal**: the third engine item blocking alley M2 (*alley P2*). `engine import` named a multi-part glTF's entities `imported_0`, `imported_1`, ... and baked every node's catalogue position into its mesh, so `games/alley/assets-src/facades.py` walked the glTF in the importer's order to learn which part was which module, then cancelled each position with a `Transform`. With nested prefabs (phase 52), a kit should import as a prefab library with little or no generator code. Three nearby backlog items were folded in, since they serve the same conversion: one prefab from a multi-part file (*campsite P21*), the CLI's JSON matching `weft_import`'s (*campsite P9*), and mesh bounds (*campsite P19, alley P8*). See [ADR-0057](../decisions/0057-import-names-parts-after-gltf-nodes.md).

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

**Goal**: the last engine item blocking alley M2 (*alley P46*). With the cross street, the alley has 2,167 drawables, and a frame took 14.7 ms on radv at 1280×720. Every frame re-gathered, prepared, classified and culled every drawable for every view (the camera and 34 shadow views). None of them move. See [ADR-0058](../decisions/0058-drawables-kept-across-frames.md).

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
