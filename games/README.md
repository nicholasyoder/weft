# Games

The games in this directory are the engine's concrete consumers. The vertical slices decide what the engine builds next ([ADR-0027](../docs/decisions/0027-vertical-slice-and-pain-point-loop.md), [ADR-0047](../docs/decisions/0047-the-alley-as-the-second-vertical-slice.md), [ADR-0067](../docs/decisions/0067-the-trail-as-the-third-vertical-slice.md), [ADR-0086](../docs/decisions/0086-the-hiker-as-the-fourth-vertical-slice.md)):

- [`sandbox`](sandbox): the first test game, a physics playground (third person, pickups, a lever and a gate).
- [`campsite`](campsite/ROADMAP.md): the first vertical slice, a sunlit clearing walked in first person. Finished (M4 signed off 2026-12-02); kept as a regression scene.
- [`alley`](alley/ROADMAP.md): the second vertical slice, a back alley at dusk going into night. Finished (M4 signed off 2026-12-05); kept as a regression scene.
- [`trail`](trail/ROADMAP.md): the third vertical slice, a footpath up a wooded hillside in daylight, a few hundred metres long. Finished (M4 signed off 2026-12-09); kept as a regression scene. Its hill is generated (`assets-src/hillside.py`) until the engine has terrain.
- [`hiker`](hiker/ROADMAP.md): the fourth vertical slice, a realistic rigged character (Microsoft Rocketbox, MIT) walked in third person on the trail's hillside. Finished (M4 signed off 2027-01-01); kept as a regression scene. Its world is the trail's: `scenes/hillside.toml` and `scenes/kit` link to the trail's generated libraries, and its store is built by running the trail's fetch and generator into it. It walks on the engine's third-person controller and camera (ADR-0090).
- [`lake`](lake/ROADMAP.md): the fifth vertical slice, a lake under a hillside, in first person: wade in, go under, throw stones, push what floats, and follow the stream up from its waterfall. Its assets are generated and committed, so it needs nothing fetched. To judge in play.

Each game is a crate whose binary is the engine's shared CLI and MCP server over its own registry (`engine_cli::Game`, [ADR-0029](../docs/decisions/0029-game-registry-aware-cli-mcp.md)), so `cargo run -p <game> -- render|inspect|test|mcp|package ...` works the same for all of them. The first- and third-person controllers are the engine's (`engine-controller`, [ADR-0046](../docs/decisions/0046-shared-first-person-controller.md), [ADR-0090](../docs/decisions/0090-a-third-person-controller-and-camera-beside-the-first-person-one.md)); the sandbox and the hiker use the third-person one.

## The vertical-slice loop

Every slice works the same way.

- **Two lists.** The game's `ROADMAP.md` holds its milestones and a numbered **pain-point log**: anything hard, impossible, ugly or slow while building it. [`/ROADMAP.md`](../ROADMAP.md) stays the only plan for engine work; engine work is never tracked in a game's file.
- **Triage.** Each pain point is **engine** (an item is added or moved in `/ROADMAP.md`, tagged `<game> P<n>`, and listed under "Unblocked when" for the milestone it blocks), **game** (fixed in the crate), or **accepted** (with a reason). It closes when the game is re-run and the problem is gone.
- **Milestones** are judged by a reviewed screenshot or behavior, never by code compiling. Screenshots are 1280×720 JPEGs in `screenshots/`, named `<date>-<milestone or step>[-<view>].jpg`, from `cargo run -p <game> -- render` or a scratch copy of the scene for other views.
- **Assets** come from manifests in `assets-src/` (`polyhaven.toml` for `tools/asset-fetch/polyhaven.py`, `audio.toml` for `tools/asset-fetch/direct.py`). Except for the lake's, which is small and committed, the store `assets/` and the download cache `assets-src/.cache/` are gitignored and rebuilt from the manifests; import is deterministic and content-addressed, so the scene's hashes are reproducible.
- **Credits** for every fetched asset go in the game's `NOTES.md`, which `<game> package` ships; a test keeps it in step with the manifests.
- **Tests** load the real scene with the game's registry and need no GPU or store (scene load doesn't read assets), so CI runs them without fetching anything. Stepping a scene with an animated mesh does read its clips (the engine's `animation` system), so the alley's CLI tests point `--assets-dir` at a small fixture store holding just the rat's (alley P53), and the hiker's hold its skeleton, all its clips and the ground's layer masks (hiker P13, ADR-0097, ADR-0101). Rendering a slice is a dev-loop step, not a CI golden.
