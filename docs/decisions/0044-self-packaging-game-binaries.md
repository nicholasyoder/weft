# ADR-0044: Self-packaging game binaries

- **Status**: accepted
- **Date**: 2026-12-02

## Context

Campsite M4 is "a standalone build someone else can run". Until now a game ran only from its source tree: `cargo run -p campsite`, after the fetch scripts rebuilt the gitignored asset store. Three things tied it there:

- `Game::default_scene` and `assets_dir` are `env!("CARGO_MANIFEST_DIR")` paths baked in at compile time ([ADR-0029](0029-game-registry-aware-cli-mcp.md)), so a moved binary looks for its scene and store in the developer's checkout.
- A scene's `Script.path`s resolve against the working directory, so a scripted game only works when launched from one particular directory.
- The asset store is a flat, content-addressed directory of everything ever imported, with nothing saying which files a scene needs. The campsite's happens to be exactly what it uses (49 files, 90 MB), but a store shared by several scenes or left with stale imports isn't.

Ground rule 1 asks for a CLI command with `--format json` for every capability, and [ADR-0007](0007-cli-mcp-code-sharing.md) for one implementation of it.

## Decision

**`<game> package [scene] --out <dir>` packages the running binary.** It's a subcommand of the shared CLI ([ADR-0029](0029-game-registry-aware-cli-mcp.md)), so every game binary has it, and the stock `engine` can package an engine-only scene too. The executable it ships is `std::env::current_exe()`: the one running. A release package is `cargo run --release -p campsite -- package --out dist/campsite`. The engine never shells out to cargo, so the operation doesn't need a source tree or a toolchain. A debug build is refused (`PACKAGE_DEBUG_BUILD`) unless `--allow-debug` is given, since a debug renderer is far too slow to hand to a player and the mistake is easy to make. The one implementation is `Game::package(&PackageOptions)`, which takes the binary path explicitly, so Rust callers and tests can pass any.

**The package is a directory.**

```
campsite/
  campsite               the binary
  weft-package.toml      the manifest: format, game, engine version, profile, scene, assets_dir, notes
  scenes/campsite.toml   the scene, and its prefab files at the same relative paths
  scenes/props.toml
  assets/<xx>/<hash>     only the assets the scene uses, same store layout
  README.md              generated: how to run it, requirements, contents
  NOTES.md               the game's own: controls, credits, licences
```

Scripts keep their scene-given relative paths under the package root. A directory runs in place, can be inspected and diffed, and any archive format is one standard command away (`tar -czf campsite.tar.gz -C dist campsite`). Writing a `.tar.gz` would add two dependencies to the engine and pick the format for every platform; the README shows the `tar` line instead.

**A packaged binary finds its manifest next to itself.** At startup, `cli::run_from` calls `Game::resolve_package()`, which looks for `weft-package.toml` beside `current_exe()`. If it's there, the game's default scene, asset store, and notes come from the package, and `Game::script_root` is set to the package directory. If it isn't, nothing changes: `cargo run -p campsite` has no manifest next to `target/release/campsite`, so the development workflow and every compiled-in path keep working. A manifest that's present but unusable (malformed, another game's, a newer format, a path leaving the package) is `PACKAGE_MANIFEST_INVALID`, never a silent fall back to the build machine's paths. Because the paths are resolved from the executable, not the working directory, `--to shot.png` and other relative arguments still mean what the user typed.

**Relative script paths resolve against `Game::script_root` when it's set.** `ScriptHost::load_file_from(path, file)` reads the chunk from the resolved file but registers it under the scene's `Script.path`, which is what dispatch looks up. With no script root (every unpackaged binary) scripts resolve against the working directory, exactly as before.

**What goes in is what the loaded scene references.** `package` loads the scene the way `run` would (prefab expansion, every component through the game's registry, scripts compiled), dumps the world at tick 0, and collects every string that is an asset hash (64 lowercase hex digits) anywhere in the dump's components and `environment`, plus every such word in each script's source (`engine.play_sound("<hash>")`). The dump covers a game's own components, so hashes held by game data (the campsite's bird calls, the ember logs' hidden meshes) are found without the engine knowing their shapes. Every hash missing from the store is reported at once (`PACKAGE_ASSET_MISSING`, `context.missing` naming what referenced each). Prefab files must sit in the scene's directory or below, and script paths must be relative without `..` (`PACKAGE_UNPORTABLE_PATH`), so the package can keep them at the same relative place without rewriting the scene.

**Nothing is written until everything checks out, and the result is verified.** The package is staged at `<out>.partial`, loaded once from there the way the packaged binary will load it (`PACKAGE_VERIFY_FAILED` if it doesn't), then renamed to `<out>`. An existing `<out>` is replaced only if it's empty or an earlier package (it has a manifest); any other directory is `PACKAGE_OUT_UNUSABLE` and is left alone.

**Credits are the game's job.** The store is just hashes, and only the game knows where its assets came from. `Game::with_notes(path)` (or `--notes`) names a Markdown file the package copies as `NOTES.md`, and the generated README links to it. The campsite's `NOTES.md` has its controls and credits every Poly Haven and Freesound asset its fetch manifests list, and a test keeps the two in step.

**CLI-only.** There's no `weft_package` MCP tool, for the same reason `play` and `--watch` have none, though the shape is different: the artifact is the running executable, and an MCP server's executable is the server. For the stock `engine-mcp` that isn't a game binary at all. An agent packages through the CLI. The seven MCP tools are unchanged.

**Linux only, verified.** The package records the build's OS and architecture in its README and claims nothing else. The binary links glibc and `libasound.so.2` dynamically and loads Vulkan at runtime, which the README lists as requirements.

## Alternatives considered

- **Embed the assets in the binary (`include_bytes!` or an appended archive).** One file to ship, but a 90 MB executable rebuilt whenever an asset changes, and the engine's file-based store reads would need a second, in-memory path. A directory keeps the store as it is.
- **Change the working directory to the package on startup.** Rejected in ADR-0029 for the same reason: the user's relative paths (`--to shot.png`) would resolve against the wrong directory.
- **Look for `assets/` and `scenes/` next to the executable by convention, with no manifest.** Ambiguous (which scene?) and silent: a binary dropped next to an unrelated `assets/` would quietly use it. The manifest says exactly what the package is, and is checked.
- **Build the release binary from `package` (`cargo build --release`).** Couples a runtime command to the source tree and a toolchain, and builds a different binary from the one being run. Packaging what's running keeps it a pure copy, and a re-package from inside a package works the same way.
- **Copy the whole asset store.** Simple, and exact for the campsite today, but ships stale imports and every scene's assets, and can't tell anyone an asset is missing until a player hits it.
- **Find asset hashes from a fixed list of engine fields (`MeshRef.mesh`, `Material.texture`, ...).** Misses hashes in a game's own components and needs updating with every new asset field. The dump plus a hash-shaped-string scan is total over everything a scene can say. A false positive is only possible for a 64-hex-digit string that isn't an asset, and it would fail loudly as missing, not ship something wrong.
- **A `.tar.gz` or `.zip` output.** See the decision: a directory now, archives with standard tools.

## Consequences

- `cargo run --release -p campsite -- package --out dist/campsite` makes a directory of about 116 MB (the 27 MB binary and 90 MB of assets; 82 MB as `.tar.gz`) that runs from anywhere, and renders byte-for-byte the frame the source tree does.
- Scripted scenes package too, and `games/sandbox`'s old reason to pin its working directory (ADR-0029's last "revisit when") is half-gone: a packaged binary resolves its scripts itself. An unpackaged one still resolves against the working directory.
- Assets a game's Rust code names directly, rather than through scene data, aren't found. No game does that today; the fix would be a hook on `Game` listing extra hashes.
- Only the scene's tick-0 state is scanned. An asset hash that a system or script builds at runtime from parts, rather than writing out whole, isn't found.
- The package carries a binary built for the build machine's glibc. Older distributions may not run it. That's the usual cost of a dynamically linked Linux binary, and the README says so.
- `.gitignore` covers `/dist/`, the suggested output directory.

## Revisit when

- A second platform is verified (Windows, macOS): its executable naming, dynamic-library requirements, and maybe its archive format (`.zip`) belong here.
- A game wants several scenes in one package (a menu and levels): `package` takes one scene today, and the manifest names one.
- A game names assets from Rust or builds hashes at runtime, which this scan can't see.
- Players need one downloadable file badly enough that an archive (or an AppImage/Flatpak) should come from the engine rather than from `tar`.
