# ADR-0118: hecs by path, so a game can live in its own repository

- **Status**: accepted
- **Date**: 2027-01-01
- **Changes**: how [ADR-0077](0077-change-stamps-in-the-ecs-and-a-sync-that-skips-what-nothing-wrote.md)'s vendored hecs reaches the engine

## Context

Every game so far is a member of this workspace. The next one, a first-person game of fighting robots, gets its own repository, with weft as a Cargo dependency.

That didn't work. ADR-0077 put its hecs in with `[patch.crates-io]` in the root manifest, and Cargo reads `[patch]` only from the workspace being built. A game outside resolved crates.io's hecs 0.10.5, which has no change stamps, so `engine-render` couldn't compile. Nothing here could show it: a member always gets the patch.

## Decision

**The workspace's hecs is `{ path = "vendor/hecs" }`**, and the patch is gone. A path inside a repository is followed whether the crate is used by path or by git, so a game gets the vendored copy with nothing in its own manifest. `Cargo.lock` is unchanged.

**A game uses `engine_core::hecs`**, not a hecs of its own: crates.io's is another crate to Cargo, and its `World` another type.

**`tests/external-game` stands for such a game.** It's the smallest `engine_cli::Game` with a component and a system of its own, excluded from the workspace, so Cargo gives it none of the root's `[patch]`, profiles or lockfile. `tools/check-external-game.sh` formats, tests and lints it, and is to be a CI step. One test calls a function only the vendored hecs has, and one renders a frame.

It starts from a copy of weft's `Cargo.lock`, which a game is told to do as well, so it fails for what weft did and not for what a dependency released that day.

## Alternatives considered

- **Every game repeats the patch.** It works, but each has to know, and without it the error is a missing method deep in `engine-render`.
- **Our hecs under another name** (`weft-hecs`). No one could mix the two up, but hecs's derive macros write `::hecs`, and every `use` would change for nothing else.
- **Publishing to crates.io.** A path dependency can't be published without a version there, and there's one user.
- **The external game with a lockfile of its own, committed.** It would drift from weft's with every dependency change, and have to be kept up by hand.

## Consequences

- A game's repository needs only git dependencies on weft's crates at one commit. `AGENTS.md` says how.
- A `[patch]` added to the root manifest later would break such games the same way. The external game catches it if the engine doesn't compile or run without it.
- The check builds weft's own crates a second time. The third-party ones are shared.
- `cargo fmt --all` formats the vendored hecs too, since it follows path dependencies.

## Revisit when

- hecs gains change detection, or the engine leaves it (ADR-0077).
- Weft has users who want released versions rather than commits.
