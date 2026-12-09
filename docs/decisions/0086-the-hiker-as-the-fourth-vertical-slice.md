# ADR-0086: The hiker is the fourth vertical slice

- **Status**: accepted
- **Date**: 2026-12-09

## Context

The campsite, the alley and the trail ([ADR-0027](0027-vertical-slice-and-pain-point-loop.md), [ADR-0047](0047-the-alley-as-the-second-vertical-slice.md), [ADR-0067](0067-the-trail-as-the-third-vertical-slice.md)) are signed off at M4. All three are walked in first person, so they pushed the renderer and the world (lighting, terrain, foliage, LOD) and barely touched the character side: the only animated thing in any of them is the alley's rat. ROADMAP's "Fourth vertical slice scaffold" item asked for a realistic rigged character walked in third person, likely on the trail's hillside so the effort goes to the engine, with M0 proving the assets first under a licence that allows committing and packaging.

The asset pass chose Microsoft Rocketbox (MIT): a realistic adult with a full Biped rig and a large set of motion-captured locomotion clips. Poly Haven has no rigged humans, Quaternius is CC0 but stylized, and Mixamo's terms may not allow redistribution. Rocketbox ships locomotion with root motion, as 3ds Max FBX, so it needed a Blender conversion step (`tools/asset-fetch/rigs/rocketbox.py`) that takes each clip in place.

The trail's world is large and generated: `scenes/hillside.toml` is a 20,850-line prefab library written by `games/trail/assets-src/hillside.py`, it places the kit libraries in `scenes/kit/` written by the Poly Haven fetch, and its assets are ~270 MB of the trail's store. A game binary has one scene directory and one store, and `package` requires prefab libraries to sit in the scene's directory or below it (ADR-0044).

## Decision

1. **The fourth slice is `games/hiker`**: Rocketbox's Male_Adult_05 (1.81 m, 7,836 triangles in three skinned parts on one 80-joint skeleton, 14 in-place clips) walked in third person at the bottom of the trail on a partly cloudy midday. Its loop is the one in [`games/README.md`](../../games/README.md), and its pain points are tagged *hiker P\<n\>*.
2. **The world is the trail's, reused rather than copied.**
   - **Scene libraries by link.** `games/hiker/scenes/hillside.toml` and `games/hiker/scenes/kit` are symbolic links to the trail's generated files. The scene loader resolves `prefab_files` lexically (ADR-0056), so to the loader and to `package`'s portability check they sit in the hiker's scene directory; reading them follows the link, so a package gets real files. Nothing is duplicated, and a change to the trail's generator reaches both games.
   - **The store by re-running the trail's own steps.** The hiker's store is built by the trail's Poly Haven fetch and `hillside.py`, each given `--assets-dir games/hiker/assets`. Import is deterministic and content-addressed, so the hashes in the trail's committed libraries are the hiker's store's too, and the two runs rewrite the trail's generated files byte for byte unchanged. The downloads are shared through the trail's cache.
   - **The trail's registry.** The library carries a trail component (`Perch` on the firs' trunks), so `hiker::components()` starts from `trail::components()`, a crate dependency on the trail.
   - **The scene's own settings.** The sky, sun, haze and wind are written out in `hiker.toml`, copied from `trail.toml` with a note to keep them in step. They're a few lines, and a scene can't include another scene's settings.
3. **The game code is a minimal third-person controller, on purpose.** The engine's `FirstPerson` capsule is the body, and its yaw and pitch are the camera's orbit. That gives camera-relative WASD, Shift, a jump and the character physics with step-up for free. Two small game systems do the rest:
   - `hiker` puts the three parts on the body, turns them toward the direction of travel, and picks idle, walk or run by speed, with crossfades.
   - `orbit_camera` puts the camera behind the view and pulls it in short of one ray's hit.

   Everything they can't do well (root motion, one animator per character, clips by name, a camera that sweeps, input in a headless run) is logged as a pain point, not worked around in the crate.
4. **Its tests carry a 152 KB fixture store** (the skeleton and the walk clip), as the alley's do for its rat. The idle clip is 1.46 MB, so the CLI tests step a copy of the scene whose idle is the walk (hiker P13).
5. **Nothing is built in the engine for M0.** The M1 blockers go into `/ROADMAP.md`'s Now section, in this order:
   1. One animator per skeleton, and clips by name.
   2. Root motion.
   3. A third-person controller and camera with shape-casts in physics and Lua.
   4. Input in recordings.
   5. Mouse scroll.
   6. Finding out why the raised view costs twice the trail's frame.

## Alternatives considered

- **Copy the hillside library into `games/hiker/scenes`** (20,850 lines committed twice), or generate it there with an output option on `hillside.py`. Either way the file is a second committed copy that drifts from the trail's unless someone remembers to regenerate it. Kept as the fallback if links become a problem (a Windows checkout without symlink support).
- **A smaller cut of the hillside** (`hillside.py` writing only the wood near the start). That's less to load and draw, but a camera looking up the trail sees the far hill bare, and it's a second generator mode to keep byte-reproducible. The full hill also makes M2's walk up the whole trail possible.
- **Point the scene at `../../trail/scenes/hillside.toml`.** It loads, but `package` rightly refuses a library outside the scene's directory.
- **Share the trail's store** (the hiker's assets dir pointing at `games/trail/assets`, with the character imported into it). That's one store for two games, but one game's fetch writes into another's gitignored store, and the hiker would no longer build from its own manifest.
- **A game-side third-person controller from scratch** (the sandbox's is one). It would duplicate the movement, gravity, jump and step handling `FirstPerson` already does well. Reusing it shows exactly where a third-person body differs (hiker P14), which is what the engine item needs.
- **Root motion applied game-side** (the hook prints each clip's motion). It's engine work the slice exists to drive, and doing it in the game would hide P1.

## Consequences

- The engine's next milestones are character work: animation structure (one animator per character, names, root motion, later state machines, layers and IK), a third-person controller and camera, and physics queries (shape-casts).
- The trail's generated files now feed two games. A change to `hillside.py` or the trail's manifest changes the hiker's world, and its store needs the same re-run; the hiker's `the_hillside_is_the_trails` test pins the links.
- The hiker's store is ~280 MB, nearly all the trail's wood. The character is ~41 MB of it, nearly all textures (P7).
- The hiker depends on the trail crate. A change to the trail's registry reaches the hiker.
- The default `hiker render` is a third-person frame, and in a window it runs at 30 fps where the trail runs at 60 (P16).

## Revisit when

- Symbolic links cause trouble (a Windows checkout, a packaging tool that doesn't follow them): generate a copy instead, or let a scene name libraries from another game's directory with `package` copying them.
- The trail's hillside changes in a way the hiker doesn't want (a slice-specific edit): fork the library then.
- The hiker reaches M4, or stops finding engine work: decide on the next slice (water is the likely one).
