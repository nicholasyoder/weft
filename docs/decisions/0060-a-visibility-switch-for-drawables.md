# ADR-0060: A visibility switch for drawables: `MeshRef.visible`, hiding a mesh from every pass

- **Status**: accepted
- **Date**: 2026-12-04

## Context

A game needs to show and hide a mesh without losing it: alley M3's key disappears when it's picked up, and the shutter's curtain once it's rolled away; the campsite's fire pit fills with logs as they're gathered (*campsite P33*). The engine had no switch. The only way to hide a mesh was to remove its `MeshRef`, so the campsite kept each pit log's `MeshRef` aside inside its own `EmberLog` component, repeating the firewood's mesh hashes in `props.toml`, and `fire_system` inserted it when the log's turn came.

What there was to fit:

- **Per-pass opt-outs** on `MeshRef`: `casts_shadow` (out of every shadow view, ADR-0051) and `in_light_probes` (out of the probes' captures, ADR-0054). ADR-0059 noted that a probe-only stand-in for a moving door (a closed copy the probes see and the camera doesn't) would need a way to keep a mesh out of the camera's view.
- **Scripts write components by returning them** (ADR-0012). They can't add or remove a component, only write one's fields.
- **Drawables kept across frames** (ADR-0058): change is found by comparing each drawable's components with the copy the cache took, bit for bit. Generations stand for what changed: `structure` (an entity added or removed, which moves indices, so every view re-culls whole), `list` (anything rebuilt), `probe_seen` (a drawable the probes see changed, which recaptures them, ~0.2 s on the alley). A shadow layer is redrawn when the stamps of the casters its view sees change.

## Decision

**`MeshRef.visible: bool`, `true` by default. `false` hides the mesh from every pass: the camera's view, every shadow view and the light probes, whatever `casts_shadow` and `in_light_probes` say. A system or a script writes it like any other field; the dump shows it.**

### One master switch, with per-pass opt-outs beside it

Hiding is the common case (the key, the curtain, a log not yet gathered), and it has to mean gone: a hidden key that still cast a shadow, or that the probes still saw, would be a bug the game author has to know to avoid. So `visible` is a master switch, and the per-pass flags are filters under it:

| | camera | shadow views | light probes |
|---|---|---|---|
| `visible = false` | no | no | no |
| `casts_shadow = false` | yes | no | as `in_light_probes` |
| `in_light_probes = false` | yes | as `casts_shadow` | no |

A camera-only opt-out (drawn in the shadows and probes but not by the camera) isn't added. Its one use so far is ADR-0059's probe-only stand-in for a moving door, which hasn't been needed; the probes miss about 1% of the nearest probe's view without the shutter. If it is needed, it's one more per-pass flag (say `in_camera`) under the same master switch, with the same cost as this one, and nothing here would change.

### In the drawable cache: hidden drawables stay in the list

A hidden drawable is built as any other, with its effective flags: `visible` false, `casts_shadow` and `in_light_probes` cleared. It stays in the cache's list, prepared (its buffers and textures loaded), with no class in the main pass (`FrameTables::main_class` is now `Option`, as `shadow_class` already was) and none in the shadow views. So toggling it is a change to one drawable, which ADR-0058 already handles:

- **It doesn't change `structure`.** Dropping hidden drawables from the list would move every later index and make every view (34 on the alley) re-cull whole each time anything is shown or hidden. Kept in the list, its stamp changes, and each view re-tests only it.
- **Only the shadow layers that see it redraw.** Its stamp leaves (or joins) the caster list of the layers whose views it's in; every other layer's key holds.
- **The probes recapture only if they see it.** `probe_seen` changes when a drawable that's seen before or after the change is rebuilt, and a hidden drawable isn't seen. So hiding or showing a mesh with `in_light_probes = true` recaptures, which is right, since the probes then see the scene without it; a mesh with `in_light_probes = false` never does, and nothing done to a hidden mesh (moving it while it's hidden, say) does either.
- **Showing it is immediate.** It's still prepared, so a mesh shown mid-play costs a re-preparation that hits the context's mesh and texture caches, not a load.
- **Its assets are still validated and referenced.** A hidden mesh with a bad material fails the frame as a shown one would, and `package` carries its assets: it's in the scene and will be shown.

`stats.drawables` still counts every entity with a `MeshRef`, hidden ones included. `stats.main`'s candidates leave hidden ones out, so a hidden mesh isn't counted as culled, as a non-caster isn't in the shadow views.

## Alternatives considered

- **A `Visible` (or `Hidden`) marker component.** Scripts can't add or remove components, so they couldn't use it; and adding or removing one moves the entity to another archetype, which reorders the drawables' query and sends the cache down its rebuild path. A component with a bool field instead is a second component to query, compare and document for what's one more property of how a mesh is drawn, next to `casts_shadow` and `in_light_probes`.
- **`hidden: bool`, `false` by default.** The other `MeshRef` flags are stated positively with a `true` default (`casts_shadow`, `in_light_probes`), and `visible = false` reads the same way they do.
- **Only per-pass flags** (add `in_camera`, and let hiding mean clearing all three). The common case would be three writes, and forgetting one leaves a ghost: a shadow with no key, a reflection of a curtain that's gone.
- **Dropping hidden drawables from the cache's list.** Every toggle would change `structure`, re-culling every view whole (the camera and 34 shadow views on the alley, against re-testing one drawable), and lose its GPU state.
- **Skipping a hidden drawable's preparation and validation.** It would save a mesh load for a mesh that's never shown, at the cost of a hitch when it is, and a broken hidden mesh would only fail when the game shows it, mid-play.

## Consequences

- `crates/engine-cli/tests/fixtures/scenes/visibility.toml` with `scripts/pick_up_key.lua` and `scripts/show_curtain.lua`: a script hides a key at tick 30, another shows a curtain at tick 60 that starts hidden. `tests/visibility.rs` checks the dump, the render stats (a hidden mesh is in neither the camera's view nor the cascades, and `drawables` stays 3), and `engine test`.
- `engine-render` tests: a hidden mesh renders byte-identically to the scene with it despawned, its shadow included; on a reused context, hiding, moving while hidden and showing again each draw what a fresh context draws; hiding a mesh the probes don't see doesn't recapture, hiding one they see does, and the probes then see the room as if it were despawned; the capture key changes exactly when a seen mesh is hidden or shown.
- The campsite's `EmberLog` lost its `mesh` field. The pit's logs are `ember_log` instances with a hidden `MeshRef`, and `fire_system` sets `visible` when their slot comes (*campsite P33* closed).
- Every `MeshRef` in a dump gains `"visible": true`. No scene file changes.

## Revisit when

- A probe-only stand-in is needed (a closed door's opening glowing in a reflection, ADR-0059): add a camera opt-out under the master switch.
- A hidden mesh's preparation costs too much (many large hidden meshes, waiting to be shown): prepare hidden drawables lazily, accepting the hitch on show.
- Visibility needs to follow a hierarchy (hiding a door hides its handle): with parent-child transforms (ADR-0059's revisit).
