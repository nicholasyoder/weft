# ADR-0053: Two-sided shadows from one-sided meshes: `MeshRef.two_sided_shadow`

- **Status**: accepted
- **Date**: 2026-12-03

## Context

The moon shone through the alley's west wall (*alley P31*). The facades are one-sided shells facing into the alley: their kit modules have fronts, window reveals and trims, but no backs. Single-sided meshes cull back faces in the shadow pass as well as the main pass (ADR-0049), so the moon, high in the south-west and seeing only the west wall's back, drew none of the wall into its cascades. The street got window-shaped moonlight patches: only the reveals' front faces, which happen to face the moon, cast. With culling switched off in a scratch build, the wall shadowed the whole street. The patches are faint at the moon's intensity of 0.15 and obvious at 20× (`games/alley/screenshots/2026-12-03-m1-cascades-start-moon20x.jpg`).

The engine-side route had already been chosen: an option that lets a one-sided surface cast from both sides. Unity's renderer has "Cast Shadows: Two Sided" and Unreal's primitive components have "Shadow Two Sided" (`bCastShadowAsTwoSided`) for the same thing.

What was there:

- `Material.double_sided` (ADR-0049) turns culling off in both passes and flips a back face's normals for lighting. That's right for a fence's wire, but a facade's back is never seen and has nothing to show.
- `MeshRef.casts_shadow` (ADR-0051), a per-object shadow switch, rejects unknown keys.
- The shadow pass already has no-culling pipelines for double-sided materials, for depth-only and cutout drawables, static and skinned (`[sidedness][cutout][skinned]`). The sun's cascades (ADR-0052) and every local light's views (ADR-0051) draw through them.
- Existing scenes had to stay byte-identical.

## Decision

- **`MeshRef.two_sided_shadow`** (bool, default `false`) makes a mesh cast shadows from both sides of its triangles. It's still drawn, culled and lit one-sided in the main pass. It sits next to `casts_shadow` because it says how a mesh casts, not how its surface looks. A material can be shared by closed and open meshes, as the kits' atlases are.
- **It uses the shadow pass's existing no-culling pipelines.** A shadow draw is "two-sided" if its material is double-sided or its mesh sets the flag, and that picks the pipeline. Nothing else changes:
  - Cutouts keep their cutout, through the no-culling cutout pipeline.
  - Skinned meshes get the skinned variants.
  - Every shadow view gets it: the sun's four cascades, a spot's view, a wide spot's or point light's cube faces.
  - A double-sided material already casts from both sides, so the flag changes nothing for it (tested byte-identical).
  - With `casts_shadow = false` the mesh isn't in any shadow view, so the flag has no effect. That combination isn't an error. A script that switches `casts_shadow` off and back on shouldn't have to clear the flag too.
- **No extra bias for back faces.** The receiver's biases (ADR-0051, ADR-0052) depend on the receiver, not on which face was rasterized into the map. A surface lit from the front sees the light, so its own back faces are at the same depth as its front faces or farther from the light, and never in front of them. Its lit side renders byte-identically with the flag. This was tested on a one-sided wall and a closed cube, under the sun at 5°, 30° and 70° and under a spot. A surface lit from behind is shadowed by its own back face, which is correct: the light can't reach the front of a wall through it.
- **Bad values fail to load.** A misspelling (`two_sided_shadows`) or a non-boolean is `SCENE_COMPONENT_ERROR`, since `MeshRef` rejects unknown keys. `inspect` always shows the flag, defaults included, as it does `casts_shadow`. A script sets it like any field.
- **The alley's walls set it.** `facades.py` adds `two_sided_shadow = true` to every part of the three wall prefabs, 418 parts. They keep back-face culling where they're seen (P25). No other mesh needs it:
  - The props are closed meshes, or are lit from their fronts (the shutter and the garage doors face the moon).
  - The lanterns opt out of casting altogether (P28).
  - The fence is already double-sided.

## Alternatives considered

- **A `Material` flag** (a "shadow-only double-sided"). Material is about the surface's look, and one kit material covers closed trims and open walls alike. Unity puts its setting on the renderer and Unreal on the primitive, for the same reason.
- **A three-way `casts_shadow = "off" | "on" | "two_sided"`** in place of the bool (Unity's enum, minus "Shadows Only"). It's tidier as one key, but it would break every scene and script that writes `casts_shadow = true/false`. Two booleans, both with defaults, change nothing that exists.
- **Every single-sided caster casts two-sided**, with no flag. That's simpler, but closed meshes would rasterize their back faces into every view for nothing, and existing scenes with open meshes lit from behind would change, which breaks the byte-identity constraint.
- **Detecting open meshes at import** (a closedness check on the triangles) and setting the flag automatically. A mesh can be open and still never be lit from behind, and an import heuristic can't see the scene. It might be worth adding later as a suggestion in `engine import`'s output.
- **Game-side geometry**: a backing box behind each facade, drawn only into shadow views. The engine has no "shadows only" mode yet. A visible box would be wasted fill, and someone would have to keep it in sync with the generator's layout. The flag is one line per part, emitted by the generator.
- **Back faces only in the shadow pass** (culling front faces instead), the classic trick against acne on closed meshes. It would make the one-sided walls cast only when lit from behind. The biases already keep closed meshes free of acne, and closed meshes would cast differently from today, which breaks the goldens.

## Consequences

- **The alley's street lies in the west wall's shadow from the moon.** The window-shaped patches are gone, and so are the moon's glints on the car. The east wall is moonlit only above the west wall's shadow line, as the moon's angle (about 40° up, from the south-west) says. The west facade's own south-facing reveals and frames, and the normal-mapped glints on its plaster, are now dark too: the moon reached them only through the wall. At the moon's real intensity the change is subtle (P31's "faint"); at 20× it's plain. Before/after: `games/alley/screenshots/2026-12-03-m1-twosided-shadow-{start,gate,long}-{before,after}.jpg`, and `…-{start,gate,long}-moon20x-{before,after}.jpg`.
- **Cost: none measurable on the GPU.** The alley at 1280×720 on radv (RX 9060 XT), a frame through a reused context, the median of three runs' medians of 30 frames:

  | view | before | after |
  |---|---|---|
  | start | 14.08 ms | 14.14 ms |
  | gate | 13.85 ms | 13.87 ms |
  | long (from outside the mouth) | 13.73 ms | 13.78 ms |

  The run-to-run spread is about 0.2 ms.

  On lavapipe the start view goes from 2.26 s to 2.29 s, from rasterizing the walls' back faces. The draw count is unchanged.
- **Byte-identical without the flag.** Every existing golden scene (25 at 64² and 256²), the campsite's render, and the alley's start view with its previous `facades.toml` render byte-identically to the previous binary.
- **New golden:** `render_one_sided_shadow`. It shows two one-sided walls lit from behind by a low sun and a spot. The flagged one shadows the ground beyond it; the other lets both lights through. radv and lavapipe agree within 2 levels.
- **A zero-thickness caster leaks a texel-wide line at its base.** The receiver's depth bias toward the light (2 texels) can carry a point on the ground just in front of a plane's base through the plane. The same plane turned to face the light shows the identical line, so this is the existing biases' behaviour for any infinitely thin caster, not something the flag adds. At 1024² it's one pixel; in the alley it isn't visible.

## Revisit when

- A scene wants an invisible shadow blocker (a building off-screen, a backing for a matte painting): then a "shadows only" mode, Unity's fourth option, probably as a visibility switch with *campsite P33*.
- The base-line leak shows in a real scene: then a thin caster wants a depth bias scaled by its thickness, or the depth bias scaled down for receivers near a contact.
- Assets often arrive as open shells lit from behind: then `engine import` could report open meshes and suggest the flag.
- Draw cost matters (*alley P12*): the flag rasterizes back faces in every view a flagged mesh is in, which only shows in fill-bound shadow passes (lavapipe's 1.5%).
