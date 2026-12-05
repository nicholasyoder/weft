# ADR-0067: The trail is the third vertical slice

- **Status**: accepted
- **Date**: 2026-12-05

## Context

The campsite ([ADR-0027](0027-vertical-slice-and-pain-point-loop.md)) and the alley ([ADR-0047](0047-the-alley-as-the-second-vertical-slice.md)) are both signed off at M4 and kept as regression scenes. Both are ~40 m across and a few dozen to a few hundred props, so neither needed terrain, level of detail, foliage by the thousand or a long view. Those are what a realistic outdoor game needs next, and the [large-worlds](../design/large-worlds.md) track had nothing driving it past frustum culling and shadow cascades.

ADR-0047's "revisit when" asked for a third slice once the alley reached M4. The user chose a hillside trail through woodland in daylight, a few hundred metres long, walked in first person, from CC0 assets, with water left for later. M0 was to build the hill however the engine allows today and log what hurts.

## Decision

1. **The third slice is `games/trail`.** It's a ~555 m footpath climbing ~50 m up a wooded hillside on a partly cloudy midday, in four switchbacks across the steep middle of the hill. It's built from Poly Haven's CC0 "pine_forest" collection: three fir trees, fir saplings, ferns, two mossy rock sets, a dead trunk and a stump, two ground scans and the `kloofendal_48d_partly_cloudy_puresky` sky. Its loop is the one in [`games/README.md`](../../games/README.md), and its pain points are tagged *trail P\<n\>*.
2. **The hill is generated, by a committed, deterministic script** (`games/trail/assets-src/hillside.py`, numpy, seeded). The engine has no terrain (trail P1) and no heightfield collider (P2), so the script does what terrain would:
   - It evaluates a height function on a 1 m grid and imports it as one mesh. The trail's path is a second mesh, a ribbon just above the ground.
   - It stands in for the ground's collider with ~10,500 tilted boxes, each fitted to within 8 cm.
   - It scatters the wood over the hill, with colliders on trunks, rocks and logs.

   It writes a committed prefab library (`scenes/hillside.toml`) that a short hand-written scene places. ADR-0047 set the precedent of generated scenes as the honest stopgap, each logged as a pain point. Here the generator is the whole hill, and it goes away piece by piece as terrain, a heightfield collider and a placement query land.
3. **The wood is thinned to what a frame can afford.** The firs are 0.5–4.2 million triangles each and draw in full at any distance (P5). The near wood is a fir every 6.5 m within 20 m of the trail, and a tenth of that beyond: 732 firs in all, ~0.35 s a frame. The full 1,370 took 0.65 s, and one frame of it hung the GPU (P6). M1 restores the density once LOD exists.
4. **Look defaults**, chosen for "hillside woodland trail in daylight", each one easy to swap:
   - Conifer woodland. Poly Haven's pine_forest collection is the only coherent woodland set it has, with saplings, understorey, rocks and deadwood in one look.
   - A partly cloudy midday sky with a high sun (48°), behind and to the right walking up. The sky is `kloofendal_48d_partly_cloudy_puresky`, and its sun is measured, as for the campsite.
   - A forest floor of leaf litter and needles (`forest_leaves_04`), and a path of packed earth and stones (`forest_ground_04`).
   - A path ~1.6 m wide on a bench cut ~2.8 m wide, at most ~27%.
   - The climb ~50 m, rising toward −Z, starting at the bottom looking up the trail.
   - Exposure −0.5.
5. **Nothing is built in the engine for M0.** The slice's M1 blockers, from its pain points, go into `/ROADMAP.md`'s Now section, in this order:
   1. Mesh LOD and impostors (P5).
   2. Heightmap terrain with blended ground materials (P1, P3, P11).
   3. Distance haze (P10).

   A heightfield collider, a placement query and a frame-time readout are provisional M2 blockers.

## Alternatives considered

- **A broadleaf or mixed wood.** Poly Haven has single broadleaf trees, but no understorey, saplings or deadwood that match them. A mixed wood from mismatched scans would look assembled.
- **A hill from a real elevation tile (a DEM).** It would be more natural, but it's a download and a licence to track for something a seeded function does well enough at this scale, and the trail would still have to be cut into it by the script.
- **One big ground collider shape instead of boxes**, by adding a mesh or heightfield collider to the engine first. That's engine work, which M0 was not to do. The boxes show what the cost of not having it is (P2, P4, P7).
- **The full-density wood at M0.** It's unplayable (0.65 s a frame) and once hung the GPU, so its numbers are logged (P5, P6) and the scene ships thinned.
- **The campsite's assets** (its ground, its sky). Its clearing is broadleaf and sandy, and its sky is a late-afternoon one; the trail wanted a coherent conifer look and a midday light.
- **Water** (a stream along the trail). Out of scope by the user's choice, for a later slice.

## Consequences

- The engine's next milestones are large-worlds work rather than lighting: LOD and impostors, terrain with material blending, haze. Then, for M2, a heightfield collider and a placement query.
- A third gitignored store, the largest yet: ~792 MB from ~537 MB of downloads, nearly all of it one fir file (P14). The fetch needs the release engine to be bearable.
- Three games' screenshots now judge renderer changes, and the trail is the first whose frame time matters more than its look.
- The trail's CI tests walk a scene with ~12,000 fixed colliders in a debug build, ~45 s each (P7). The whole-trail walk is ignored and run in release.
- `hillside.toml` is 4.7 MB of generated TOML (21,213 entities). Edits go in the generator.

## Revisit when

- Heightmap terrain lands: retire the generator's mesh, ribbon and boxes for a heightmap and weight maps the engine reads.
- LOD lands: restore the full-density wood (and denser), and re-measure.
- The trail reaches M4, or stops finding engine work: decide on the next slice (water, an interior, or streaming).
