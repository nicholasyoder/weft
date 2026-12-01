# ADR-0027: The vertical slice keeps its own roadmap and pain-point log

- **Status**: accepted
- **Date**: 2026-12-01

## Context

The roadmap's direction says a realistic vertical slice should decide what the engine needs next. That needs a way to turn "this was hard while building the game" into engine work without mixing game tasks into the engine's plan. The slice also needs real scanned assets, and those are much larger than anything the repo has carried so far.

## Decision

1. **Two lists.** The slice, `games/campsite`, has its own `ROADMAP.md` with game milestones (M0–M4) and a numbered pain-point log (`P1`, `P2`, ...). `/ROADMAP.md` remains the only plan for engine work. Each pain point is triaged as **engine** (an item is added or reordered in `/ROADMAP.md`, tagged *campsite P<n>*), **game** (fixed in the crate), or **accepted** (with a reason). A pain point closes when the game is re-run and the problem is gone. Game milestones are judged by a reviewed screenshot or behavior.
2. **The slice's asset store isn't committed.** `games/campsite/assets/` is gitignored and rebuilt from `assets-src/polyhaven.toml` by `tools/asset-fetch/polyhaven.py`, which downloads each asset (cached in `assets-src/.cache/`) and runs `engine import`. Import is deterministic and content-addressed, so the hashes the scene file uses are reproducible. An optional per-asset `md5` pins an upstream version.
3. **Headless tests don't need the store.** Scene load doesn't read assets, so the game's controller tests run in CI without fetching anything. Rendering the slice is a dev-loop activity, not a CI golden.

## Alternatives considered

- **One roadmap with game items mixed in.** That's simpler to find, but the engine plan would fill up with game-specific tasks, and it would be harder to see which engine items exist *because of* the slice.
- **Commit the store.** It's 47 MB for eight assets (import re-encodes JPEG as PNG, about 2.5× the sources), and the scene will grow. Every revision would stay in git history forever.
- **Git LFS.** That's an extra tool and hosting dependency for every contributor and for CI, just to avoid a one-command fetch.
- **A golden image for the slice in CI.** CI would need network access to Poly Haven, and the slice's look is supposed to change on every rendering improvement. Screenshots in `games/campsite/screenshots/` are reviewed by hand instead.

## Consequences

- Running or rendering the slice needs network access once, to fetch the assets.
- If Poly Haven changes an asset upstream, its hash changes and the scene breaks loudly (an unknown hash), unless the manifest pins an `md5`, in which case the fetch fails loudly instead.
- Engine items that came from the slice are traceable both ways, through the *campsite P<n>* tags and the log's triage column.

## Revisit when

- The store's size problem is fixed (JPEG kept as-is, or KTX2 compression) and a slice's store is small enough to commit.
- A second game wants the same process. If so, move the pain-point convention into a shared doc rather than copying it.
- The slice needs a CI-checked visual regression. That would mean a small committed subset of assets, or a cached fetch in CI.
