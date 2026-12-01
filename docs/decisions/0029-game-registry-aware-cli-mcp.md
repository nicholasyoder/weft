# ADR-0029: Game-registry-aware CLI and MCP

- **Status**: accepted
- **Date**: 2026-12-01

## Context

Every `engine_cli` operation (`run_and_dump`, `render_scene`, `mix_scene`, `verify_scenario_determinism`, ...) built its `Sim` from one hardcoded registry, `engine_cli::registry::{components, systems}`. So the stock `engine` and `engine-mcp` binaries could load engine-only scenes and nothing else. A game's scene, with components like the campsite's `FirstPerson`, failed with `SCENE_UNKNOWN_COMPONENT`. Each game binary hand-rolled its own argument parsing and its own copy of `render_scene`, and no game could be driven through the documented CLI/MCP surface at all. That's campsite pain point P4.

[ADR-0007](0007-cli-mcp-code-sharing.md) requires exactly one implementation of each operation. Giving games their own entry points by copying the operations would break that rule. The registry has to become a parameter of the existing operations.

Two constraints shaped the design. First, `engine-mcp` depends on `engine-cli`, so `engine-cli` can't name the MCP server. Second, tests and `games/sandbox` call the engine-registry free functions in many places.

## Decision

**A `Game` value parameterizes everything.** `engine_cli::Game` holds a name, an about line, `components: fn() -> ComponentRegistry`, `systems: fn() -> SystemRegistry`, and CLI defaults: an optional `default_scene`, an `assets_dir`, an optional `resolution`, and an optional `mcp: fn(&Game) -> ExitCode` hook. `Game::engine()` is the built-in registry with the stock defaults. A game builds its own with `Game::new(name, components, systems).with_default_scene(..).with_assets_dir(..).with_resolution(..).with_mcp(engine_mcp::serve_stdio)`, extending `registry::components()`/`systems()` with its own registrations.

**The operations are `Game` methods.** `build_sim`, `run_and_dump`, `run_and_dump_snapshots`, `verify_determinism`, `render_scene`, `mix_scene`, and `play` each take `&self`. `SimSource::build` loads scenes against `game.components`/`game.systems`, and script dispatch uses the same component registry. The old free functions (`engine_cli::run_and_dump`, `render_scene`, ...) stay as one-line delegations to `Game::engine()`, so existing callers don't change and there's still one implementation of each operation.

**The clap CLI moved into the library.** `engine_cli::cli::main(&game)` is the whole CLI. The `engine` binary is `cli::main(&Game::engine())`, and a game's binary is `cli::main(&its_game())`. The `Game`'s defaults are applied to the clap command at runtime: the `--assets-dir` default; a default scene, which makes the positional `scene` optional and becomes `test`/`inspect`'s fallback instead of the `basic` scenario; and the `render`/`play` resolution. A game with a default scene also treats a bare invocation (no subcommand, or only flags and a scene path) as `play`, so `campsite` still opens the game.

**MCP is a hook, not a dependency.** `engine_mcp::WeftServer::for_game(game)` serves the seven tools over that game's registry and defaults, and its server instructions name the game, its assets dir, and its default scene. `engine_mcp::serve_stdio(&Game) -> ExitCode` is both the stock `engine-mcp` binary's whole `main` and the `Game::mcp` hook. The CLI's `mcp` subcommand calls the hook. It's hidden when there's no hook. The stock `engine` binary has none, because `engine-cli` can't depend on `engine-mcp`, so `engine mcp` fails with `MCP_UNAVAILABLE`.

Output shapes and the `{code, message, context}` error contract don't change. One addition: scene errors' `context` now names the unknown `component` (with its `entity`) or `system`, so an agent can tell "this scene needs its game's binary" apart from a typo without parsing `message`.

## Alternatives considered

- **A `--game` flag or dynamic plugin loading in the stock binaries.** Rejected. Rust has no stable ABI for loading a game's registry into a prebuilt `engine`. Compiling the game in, with the game binary as the entry point, is the normal Rust shape and costs nothing.
- **Add a registry parameter to every free function.** Rejected. It churns every test and caller, and the `_with_assets_dir` pairs would double again. Methods on `Game` plus thin engine-default wrappers give the same "one implementation" property with a smaller diff.
- **A trait (`trait Game { fn components() ... }`) instead of a struct of `fn` pointers.** Rejected for now. A struct is `Clone + Send + Sync` for free, can be held by the MCP server with no generics, and every registry is already built by a plain function. A trait earns its keep only if a game needs state or a per-game `Sim` setup hook beyond registries.
- **A separate `<game>-mcp` binary per game.** That works, but it's two binaries to build and document per game. The `mcp` subcommand keeps one binary per game and one dependency direction.
- **Change the game binary's working directory (the old campsite `main` did, for its asset store).** Rejected for the shared CLI. It breaks the caller's relative paths, and a `Game` with an absolute `assets_dir` and `default_scene` gets the same "works from anywhere" result. Scene `Script.path`s are still CWD-relative, so a scripted game that relied on a CWD pin (`games/sandbox`) isn't ported yet.

## Consequences

- A game gets `run`/`test`/`inspect`/`replay`/`render`/`mix`/`import`/`play`/`mcp` with one `Game` value and a one-line `main`. The campsite dropped its hand-rolled `render` and argument parser.
- Test helpers for game logic can call `game.run_and_dump(...)` in process instead of loading scenes by hand.
- `engine_cli` now owns the clap types. They stay private: games customize through `Game`, not by adding subcommands. A game that needs its own subcommand has to parse that one first and fall through to `cli::run_from` for the rest.
- Built-in scenarios (`--scenario basic`, ...) are still the engine's only. A game's `Game` can't add scenarios yet. Scenes cover that need today.
- `Game::default_scene` and `assets_dir` are `env!("CARGO_MANIFEST_DIR")`-based for the campsite. That's fine for development, and packaging (campsite M4) will need a runtime-relative layout.

## Revisit when

- A game needs per-game `Sim` setup beyond registries (resources inserted before tick 0, its own scenarios, a custom render pass). That's the trigger to turn `Game` into a trait or add setup hooks.
- A game needs its own CLI subcommand next to the shared ones.
- Scene `Script.path`s become scene-relative, which removes the last reason a game binary would pin its working directory, and lets `games/sandbox` move onto `cli::main`.
- Packaging needs asset and scene paths that don't come from `CARGO_MANIFEST_DIR`.
