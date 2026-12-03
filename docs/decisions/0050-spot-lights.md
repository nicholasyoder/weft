# ADR-0050: Spot lights, glTF's cone, directions in the entity's frame

- **Status**: accepted
- **Date**: 2026-12-03

## Context

The alley's floodlight and lamps were point lights (*alley P6*). The floodlight, aimed down and out over the roller shutter, lit the wall above itself as brightly as the street, and every lantern lit its wall above its cap. The roadmap item asked for a `spot` `Light` kind with a direction and inner and outer cone angles, through the light list ([ADR-0030](0030-storage-buffer-light-list.md)) and the shaders. The next item is shadows from spot and point lights, so the layout should leave room for a per-light shadow slot.

What was there:

- `LightKind` was `Directional { direction }` or `Point { range }`, flattened into `Light` with an internal `type` tag. A directional light's `direction` is an explicit vector; `Transform.rotation` was unused, by the same reasoning as `Camera.target` (a vector is easier to hand-author than a quaternion).
- `GpuLight` was three `vec4`s (48 bytes): position or direction with a kind tag in `w`, color and intensity, and `range.x` with three spare floats. A spot needs a position, a direction, a range and two cone values: 13 floats.
- Meshes are lit in one place: `pbr_fragment.wgsl`, the fragment stage that `shader.wgsl` (static) and `skinned_shader.wgsl` (skinned) both concatenate. Each of those declares `GpuLight`. Particles are unlit additive billboards ([ADR-0039](0039-additive-particles-as-a-function-of-age.md)) and the sky is unlit, so nothing else reads the light list.
- The point light's falloff is already `I · window(d / range)² / d²` with `I` multiplying the BRDF: glTF's `KHR_lights_punctual` point light, with `intensity` playing candela.
- Lights in the alley are prefab parts. A wall lamp is placed on both walls, turned by its instance's `Transform`; prefab Transforms compose at load ([ADR-0035](0035-load-time-prefabs.md)), so each light entity's `Transform.rotation` is its world rotation.
- `Light` had no `deny_unknown_fields`, because `#[serde(flatten)]` can't be combined with it. A misspelled cone key would have loaded as the default cone.

## Decision

- **`LightKind::Spot { direction, range, inner_cone_degrees, outer_cone_degrees }`**, written `type = "spot"`. Position from `Transform.position`, as a point light's. The angles are half-angles from the axis, in degrees (like `Camera.fov_y_degrees`), defaulting to glTF's 0 and 45. `range` is required, as a point light's is.
- **The cone is glTF's.** The CPU precomputes `scale = 1 / max(0.001, cos inner − cos outer)` and `offset = −cos outer · scale` (cosines in `f64`, rounded once), and the shader multiplies the point light's attenuation by `clamp(cos θ · scale + offset, 0, 1)²`, where θ is the angle from the axis. Full strength inside the inner cone, nothing past the outer, a smooth squared ramp between. `intensity` is the strength on the axis, in a point light's units (candela in glTF terms): the cone doesn't concentrate it, so a point light turned into a spot keeps its brightness where the spot points.
- **A light's `direction` is in its entity's frame.** The renderer turns it by `Transform.rotation`, for spot and directional lights alike. A hand-placed light has the identity rotation, and then the vector is used exactly as written (no multiply at all), so it's still world space and every existing scene is unchanged. A light that's a prefab part turns with its instance: the floodlight's prefab aims along its own +Z ("out of the wall"), and the scene's one Transform faces it into the alley.
- **`GpuLight` grows to four `vec4`s (64 bytes).** `pos_or_dir.w` is the kind (0 directional, 1 point, 2 spot), `range` is `[range, cone scale, cone offset, reserved]`, and the new `spot_dir` is the unit world direction with a reserved `w`. The two reserved floats are the seam for the next item's per-light shadow slot (ADR-0030's "revisit when"). The list is still allocated once at `MAX_LIGHTS` = 1024: 64 KiB.
- **The spot branch sits inside the point branch** of the fragment loop (`if w > 1.5` after the point attenuation), so directional and point lights run the same arithmetic as before.
- **Spots are local**: like points, they're left out of the ground's direct light ([ADR-0045](0045-ground-occluded-lower-hemisphere.md)) and never drive the sun disc.
- **Bad values fail loudly.** At render time, the new `RENDER_INVALID_LIGHT` (`context.entity`) checks every light, not just spots: color and intensity finite and non-negative, a range finite and positive, a direction finite and non-zero, and for a spot `0 < outer ≤ 90` and `0 ≤ inner ≤ outer`. Equal angles are allowed (a hard edge, glTF's 0.001 guard keeps it finite). At load, `Light` now deserializes through a flat struct with `deny_unknown_fields`: an unknown key, a key from another kind (`range` on a directional light, a cone on a point light), a missing required key or a `null` (TOML's `nan`) is `SCENE_COMPONENT_ERROR`. A spot shadow caster is `RENDER_UNSUPPORTED_SHADOW_CASTER` until the next item.
- **Every surface gets it through serde**: the scene format, prefabs, `inspect`, runtime mutation from Rust systems, and Lua scripts (which round-trip components through the same loader, so a script's bad cone fails the render the same way).
- **No `KHR_lights_punctual` import yet.** No asset in either game carries the extension, the engine's light units aren't physical yet (*alley P13*), so a Blender-exported candela value wouldn't land at the scene's scale, and glTF's optional range has no engine equivalent. It's logged in the assets backlog.

## Alternatives considered

- **Direction from `Transform.rotation` alone** (glTF's convention: a spot points down its node's −Z). It composes through prefabs, but hand-authoring a quaternion to aim a light is what the explicit vector was chosen to avoid, and directional lights would then work differently from spots. The chosen rule keeps the explicit vector and gets the composition too.
- **A world-space vector that ignores rotation**, as directional lights did. Then a lamp prefab would need a per-instance override of its light's direction on every wall it's placed on, and the floodlight's aim couldn't be part of its prefab.
- **Keep 48 bytes and pack** (an octahedral direction in two floats, the cone in the rest). It saves 16 KiB at the cap and costs decode arithmetic in every fragment, and leaves no room for the shadow slot that's next.
- **Normalize intensity by the cone's solid angle** (a spot as a shuttered point light whose power is redistributed). Brighter narrow cones are physical for some fixtures, but glTF, Blender's exporter and the common engines treat spot intensity as on-axis candela, and keeping it that way makes a point-to-spot conversion keep its look.
- **Cone angles in radians** (glTF's units). `uv_rotation` is in radians because it maps one to one onto `KHR_texture_transform`; a cone is authored by hand and read as degrees, as the camera's field of view is.
- **Validate spots only.** The checks are the same few lines for every kind, and a NaN written by a script into a point light poisoned the frame silently before.

## Consequences

- The alley's floodlight is a 60° cone aimed 40° below the horizontal, and the lamps throw straight down under their caps with a nearly hemispherical cone (outer 85°, full out to 55°): the walls above them go dark. Before/after: `games/alley/screenshots/2026-12-03-m1-spot-{start,flood,lamp}-{before,after}.jpg`.
- All 21 existing golden scenes are byte-identical to the previous binary at 64² and 256², and so are the campsite's render and the alley's start view with the M0 lights. New golden `render_spot_light` (radv and lavapipe within 1 level).
- `Light` tables are strict now. No existing scene had a stray key.
- The light list is 64 KiB at the cap, still far inside every adapter's storage-binding limit.

## Revisit when

- Shadows from local lights land (the next item): the reserved `range.w`/`spot_dir.w` become the per-light shadow slot, and a spot's cone gives its shadow frustum.
- An asset carries `KHR_lights_punctual`, or lights get physical units (*alley P13*): import spots and points then, converting units.
- Clustered culling lands: a spot's cone bounds it much more tightly than its range sphere.
- Something wants a non-circular cone (an elliptical or rectangular floodlight) or a projected texture (a gobo, a window's pattern): that's a light cookie, not more cone parameters.
