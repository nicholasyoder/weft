# Weft

A game engine built from the ground up to be developed and operated primarily by AI coding agents — no GUI editor required for any core capability, and the engine's own development process is itself AI-driven.

## Why

Existing engines (Unity, Unreal, and to a lesser extent Godot) were designed around a human sitting at a monitor, dragging nodes in a viewport and eyeballing a running game. That model is a poor fit for an AI coding agent, which has a filesystem, a shell, and structured tool output — not eyes and a mouse. Binary scene formats, GUI-only operations, and unstructured error output force an agent to build an entire simulated human just to do what the engine assumes a person will do directly.

This project starts from the opposite assumption: every operation should be doable with a text editor, a compiler, and a CLI, and every result should come back as structured, parseable feedback.

## Status

Phases 0–19 are done:
- **Core:** a deterministic ECS (`engine-core`) and a text scene format (`engine-scene`).
- **Rendering:** headless-first `wgpu` rendering with live windowed play. It has basic PBR, up to 1024 lights, one shadow-casting sun, image-based lighting from HDR environment maps, GPU skinning, and screen-space text (`engine-render`).
- **Assets:** content-addressed glTF/image/font/audio import (`engine-assets`).
- **Simulation:** Lua scripting with hot-reload (`engine-script`), `rapier3d` physics with raycasts, sensors and a character controller (`engine-physics`), skeletal animation (`engine-anim`), splashes traced to where they land (`engine-fluids`), and audio with deterministic offline mixdown (`engine-audio`).
- **Interfaces:** all of it is exposed through a CLI and an MCP server (`engine-cli`, `engine-mcp`).
- **Games:** `games/sandbox` is a small physics playground built on all of the above. `games/campsite`, the first vertical slice (a sunlit clearing), is finished; `games/alley`, the second (a back alley at dusk), is finished too; `games/trail`, the third (a hillside trail through a fir wood), is under way; `games/lake` is a lake to wade into and float things on, with a live stream and waterfall, and needs no assets fetched (`cargo run --release -p lake`). See [`games/README.md`](games/README.md).

**What's next:** open terrain and foliage at scale (mesh LOD and impostors, heightmap terrain with blended ground materials, distance haze), driven by the trail vertical slice built from real scanned assets. See [ROADMAP.md](ROADMAP.md).

Language, scope, and build-vs-wrap decisions are locked: Rust, 3D from day one, built from scratch on focused libraries ([ADR-0001](docs/decisions/0001-rust-3d-from-scratch.md)).

## Getting started

### System dependencies

Rust (stable, with `rustfmt` and `clippy`) plus a C toolchain, and:

| What | Why | Debian/Ubuntu | Fedora |
|---|---|---|---|
| Vulkan driver | `engine render` and the golden-image tests; Mesa's `lavapipe` gives software rendering with no GPU | `mesa-vulkan-drivers` | `mesa-vulkan-drivers` |
| ALSA headers | audio output (`cpal`) | `libasound2-dev` | `alsa-lib-devel` |
| `pkg-config`, `cmake`, `clang` | native crate builds (Lua is vendored — no Lua package needed) | `pkg-config cmake clang` | `pkgconf-pkg-config cmake clang` |
| `cargo-nextest` | fast test runs (`cargo install cargo-nextest --locked`) | | |
| Xvfb *(optional)* | headless windowed tests (`xvfb-run`); not needed to play on a desktop | `xvfb` | `xorg-x11-server-Xvfb` |
| Blender *(optional)* | regenerating assets with `tools/asset-gen` | `blender` | `blender` |

Windowed play uses `winit`, which works on both X11 and Wayland (verified on native Wayland, Fedora).

### Build and test

```
cargo build --workspace
cargo nextest run --workspace
cargo test --doc --workspace      # nextest doesn't run doc-tests
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

### Run it

```
# Play the sandbox game (WASD to move, Space to jump, hold E near pickups/the lever; Esc quits)
cargo run -p sandbox

# Walk the vertical slice (fetch its CC0 assets once first; mouse or arrows look, WASD walks,
# Shift jogs, Space jumps, E picks up firewood, Esc quits; the sounds need ffmpeg and numpy to cut the wind loop)
cargo build -p engine-cli --bin engine
python3 tools/asset-fetch/polyhaven.py games/campsite/assets-src/polyhaven.toml --assets-dir games/campsite/assets
python3 tools/asset-fetch/direct.py games/campsite/assets-src/audio.toml --assets-dir games/campsite/assets
cargo run -p campsite

# Walk the second vertical slice, a back alley at dusk (same controls, no E yet)
python3 tools/asset-fetch/polyhaven.py games/alley/assets-src/polyhaven.toml --assets-dir games/alley/assets
python3 tools/asset-fetch/direct.py games/alley/assets-src/audio.toml --assets-dir games/alley/assets
cargo run -p alley

# Walk the third, a trail up a wooded hillside (slow for now: no LOD yet)
cargo build --release -p engine-cli --bin engine
python3 tools/asset-fetch/polyhaven.py games/trail/assets-src/polyhaven.toml --assets-dir games/trail/assets --engine target/release/engine
python3 games/trail/assets-src/hillside.py
cargo run --release -p trail

# Package it as a standalone directory someone else can run (Linux; see AGENTS.md)
cargo run --release -p campsite -- package --out dist/campsite
dist/campsite/campsite

# Drive the engine from the CLI (add --format json for structured output).
# The generic `engine` binary only knows the engine's built-in components, so it can't
# load games/sandbox's scene (that needs the game's own registry) — use a fixture scene:
cargo run -p engine-cli --bin engine -- run crates/engine-cli/tests/fixtures/scenes/basic.toml --ticks 60
cargo run -p engine-cli --bin engine -- render crates/engine-cli/tests/fixtures/scenes/basic.toml --to out.png
```

See [AGENTS.md](AGENTS.md) for the full CLI/MCP contract.

### Troubleshooting

- **Which Vulkan device is used:** the loader picks whatever is available, so on a machine with a real GPU you render on it rather than on lavapipe. Golden-image tests compare within a tolerance and pass on both, but bit-identical pixels are only a same-machine, same-driver property ([ADR-0004](docs/decisions/0004-headless-rendering-backend.md)). To force software rendering: `VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.x86_64.json` (path varies by distro).
- **"not a conformant Vulkan implementation" on stderr:** Mesa's RADV prints this banner. Set `MESA_VK_IGNORE_CONFORMANCE_WARNING=1` to silence it, which matters if you parse the CLI's stderr as JSON.
- **Window problems on Wayland:** try `WINIT_UNIX_BACKEND=x11` to run through XWayland.

## Where to start

- [ROADMAP.md](ROADMAP.md): the plan, as a checklist of what to build next.
- [`docs/design/`](docs/design/): the current approach for specific areas ([rendering](docs/design/rendering.md), [assets](docs/design/assets.md), [large worlds](docs/design/large-worlds.md)).
- [`docs/decisions/`](docs/decisions/): ADRs recording why each decision was made and what would change it.
- [`docs/history/`](docs/history/README.md): the build log of every completed phase.
- [AGENTS.md](AGENTS.md): the CLI/MCP contract for driving the engine.
- [`research/`](research/): the original research the architecture was built on.

## Repository layout

```
crates/
  engine-core/     ECS (hecs), fixed-timestep scheduler, seeded RNG, Resources; re-exports engine-types
  engine-types/    leaf crate of shared vocabulary (Transform, Input/KeyCode, AudioSettings, ...)
  engine-scene/    TOML scene format; registry-driven loader with no compile-time knowledge of game types
  engine-assets/   content-addressed asset store; glTF, image, font, audio import
  engine-render/   wgpu renderer: offscreen PNG export and live windowed presentation
  engine-physics/  rapier3d integration behind engine-native types
  engine-fluids/   drops traced to where they land, wet marks drying, water's ripples and sounds, ribbons
  engine-anim/     deterministic skeletal animation sampling
  engine-audio/    kira-backed live output plus deterministic offline mixdown
  engine-script/   mlua-backed Lua scripting and hot-reload
  engine-cli/      the `engine` binary: run/test/inspect/replay/render/mix/import/play
  engine-mcp/      MCP server wrapping engine-cli's operations as typed tools
  engine-controller/ the built-in first-person controller and camera rig
games/
  sandbox/         first test game: physics playground, character controller, pickups, HUD
  campsite/        first vertical slice: a sunlit clearing, finished; a regression scene
  alley/           second vertical slice: a back alley at dusk going into night, finished
  trail/           third vertical slice: a trail up a wooded hillside in daylight
  lake/            fifth vertical slice: a lake under a hillside, a stream and its waterfall
tests/
  external-game/   the smallest game outside the workspace, built as another repository would
tools/
  asset-gen/       headless-Blender asset generation scripts (outside the Cargo workspace)
  asset-fetch/     manifest-driven CC0 fetch + import (Poly Haven, pinned URLs)
docs/
  design/          living approach docs per area
  decisions/       ADRs
  history/       completed-phase build log
research/          original research and synthesis docs
```

## Research index

- [00 — Synthesis & architecture recommendation](research/00-synthesis-and-recommendations.md)
- [01 — Prior art: engines, frameworks, and tooling](research/01-prior-art-engines-tooling.md)
- [02 — Neural world models & generative tooling](research/02-world-models-and-generative-tooling.md)
- [03 — Design principles for agent-native engines](research/03-design-principles-for-agent-native-engines.md)

## Working thesis (short version)

Keep a deterministic, text-represented, ECS-based simulation core as the single source of truth. Expose it through a small, stable, headless-first CLI (mirrored by a thin MCP server) with structured diagnostics on every failure path. Prefer JSON world-state dumps and deterministic replay over screenshots for verifying gameplay logic; reserve rendering/vision-based feedback for genuinely visual questions. Treat generative AI (asset generation, NPC dialogue, eventually world-model-based rendering) as an optional layer on top of that core, never as the core itself.

Full reasoning and trade-offs in [research/00-synthesis-and-recommendations.md](research/00-synthesis-and-recommendations.md).
