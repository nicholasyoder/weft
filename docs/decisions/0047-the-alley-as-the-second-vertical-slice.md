# ADR-0047: The alley is the second vertical slice

- **Status**: accepted
- **Date**: 2026-12-02

## Context

The campsite ([ADR-0027](0027-vertical-slice-and-pain-point-loop.md)) drove four milestones of engine work (HDR, IBL, MSAA, soft shadows, prefabs, emissives, bloom, particles, packaging) and was signed off at M4. It stays as a regression scene. Its slice was one sunlit clearing with a dozen props under one sun, so most of what a realistic game also needs never came up: night, many lights and their shadows, spot lights, transparency, enclosed spaces, large assembled scenes, and draw counts in the hundreds.

ADR-0027 asked, if a second game wanted the same process, to move its convention into a shared doc rather than copy it.

## Decision

1. **The second slice is `games/alley`**: a back alley at dusk going into night, built from Poly Haven's CC0 "hidden_alley" collection (modular apartment and factory facades, street lamps, a floodlight, a roller shutter, an iron gate, alley clutter, a rigged rat), with a small errand and ambient life to come. The user chose the setting, time of day and gameplay; the scale (a 6 m × 42 m alley, walls of 9–12 m) and layout were set at M0.
2. **Its pain points are tagged *alley P\<n\>*** in `/ROADMAP.md`, beside *campsite P\<n\>*. The engine's Now section groups items by the milestone they unblock, for whichever game; a backlog item that both games hit carries both tags.
3. **The loop is written down once**, in [`games/README.md`](../../games/README.md): two lists, pain-point triage, the gitignored store rebuilt from manifests, reviewed screenshots rather than CI goldens, and credits in `NOTES.md`. Each game's `ROADMAP.md` links there instead of restating it.
4. **The campsite stays as it is**: still built, tested and rendered by the same commands, and its scene should keep rendering the same unless an engine change means it to. It gets no new milestones unless one is needed.
5. **Scenes may be partly generated.** The alley's walls are assembled from kit modules by a dev-side script (`games/alley/assets-src/facades.py`) into a committed prefab library. The scene format can't express a kit yet (alley P2, P3), and a generator is the honest stopgap: it's logged as the pain point it is.

## Alternatives considered

- **Keep going on the campsite** (a bigger forest, night, more props). It would hit some of the same engine work, but a clearing under the sky never needs sky occlusion, enclosed lighting, or modular architecture, and its look is signed off.
- **An interior** (a room, a warehouse). Many lights and occlusion, but no sky, and Poly Haven's interior kits are thinner than its alley collection.
- **A larger open world** (terrain, streaming). That's the large-worlds track, and it's mostly scale rather than look; the alley pushes the renderer first, which is still the engine's weakest part for realism.
- **Copy the campsite's roadmap conventions into the alley's ROADMAP.md.** ADR-0027 said not to.

## Consequences

- The next engine milestones are night lighting: light probes, transparency, spot lights, local-light shadows, cascades. These are the alley's M1 blockers, and several were already in the rendering backlog with campsite tags.
- Two games' screenshots now judge renderer changes; a change meant for the alley gets checked against the campsite's standard view too.
- The repo carries a second gitignored store (~190 MB rebuilt from ~80 MB of downloads).
- `facades.toml` is generated: edits go in the generator's tables.

## Revisit when

- The alley reaches M4, or stops finding engine work: decide on a third slice (an interior, or the large-worlds track).
- Nested prefabs or kit import land (alley P2, P3): retire the facade generator for a hand-authored kit library.
