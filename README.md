# Weft

A game engine built from the ground up to be developed and operated primarily by AI coding agents — no GUI editor required for any core capability, and the engine's own development process is itself AI-driven.

## Why

Existing engines (Unity, Unreal, and to a lesser extent Godot) were designed around a human sitting at a monitor, dragging nodes in a viewport and eyeballing a running game. That model is a poor fit for an AI coding agent, which has a filesystem, a shell, and structured tool output — not eyes and a mouse. Binary scene formats, GUI-only operations, and unstructured error output force an agent to build an entire simulated human just to do what the engine assumes a person will do directly.

This project starts from the opposite assumption: every operation should be doable with a text editor, a compiler, and a CLI, and every result should come back as structured, parseable feedback.

## Status

Phases 0–19 are done: a deterministic ECS core (`engine-core`), a text scene format (`engine-scene`), headless-first `wgpu` rendering with live windowed play, text/UI rendering, GPU skeletal animation, PBR materials, multi-light shading, shadow mapping, and hemisphere ambient lighting (`engine-render`), a content-addressed glTF/image/font/audio asset pipeline with multi-mesh/multi-primitive import (`engine-assets`), Lua scripting with hot-reload and a live/scripted-input API (`engine-script`), a `rapier3d` physics substrate with raycasts, sensor triggers, and a kinematic character controller (`engine-physics`), a deterministic skeletal-animation sampler (`engine-anim`), an audio playback + deterministic offline-mixdown layer (`engine-audio`), a CLI and MCP server exposing all of it (`engine-cli`, `engine-mcp`), and a first real test game (`games/sandbox` — a capsule character controller (WASD, jump, wall-sliding) collects sensor-trigger pickups with sound effects around a shadow-casting, point-lit, multi-material physics playground with a raycast-gated lever and scene-authored ambient lighting, in a custom imported font's HUD). The full build log is [`docs/roadmap/completed-phases.md`](docs/roadmap/completed-phases.md). **Tier 1 and all of Tier 2 are now closed**, as of Phase 19 (2026-09-10).

A 2026-09-01 capability audit weighed the engine against what a fully realized game — realistic graphics, audio, animation, UI, everything a shipped game needs — actually requires, closing Tier 1 and driving Tier 2's physics substrate (Phase 15) and PBR/multi-light/shadows (Phase 16) work. A follow-up 2026-09-04 audit then asked a narrower question — is that visual-realism work itself shaped so a genuinely full, high-quality-graphics game can be built on it, not just a proof that the pipeline works — and reprioritized what's still ahead accordingly, ranking multi-mesh/multi-part asset import and environment/IBL lighting above the remaining light-count/spot-light items. Phase 17 then gave `games/sandbox` its first real use of point lights, PBR roughness/metallic variation, normal mapping, and `engine.raycast`; Phase 18 closed the multi-mesh/multi-part import gap ([ADR-0020](docs/decisions/0020-multi-mesh-gltf-import.md)) — `engine import` now accepts any number of meshes/primitives per glTF file instead of just one. Phase 19 then closed the ambient-lighting gap ([ADR-0021](docs/decisions/0021-hemisphere-ambient-lighting.md)) with a Fresnel/metallic-weighted hemisphere ambient term, deliberately scoped to fit inside the existing lights uniform buffer rather than building a full cubemap/IBL pipeline — real reflective IBL stays a future item. [Tier 2](docs/roadmap/tier-2-visual-and-gameplay-realism.md)'s remaining open items are the light-count/spot-light/shadow-quality list and multi-part-asset follow-ons (a parent/child transform component, multi-part skinned animation) that no concrete consumer needs yet. [Tier 3](docs/roadmap/tier-3-polish-and-feel.md) gained a mipmapping item and a rendering-scalability section (frustum culling, `f32` world-position precision) alongside promoting the tone-mapping/HDR half of "post-processing" above the rest of that list. Ship-readiness concerns (packaging, additional input devices, CI, networking) remain the lowest-priority tier — see [ROADMAP.md](ROADMAP.md). Separately, [`docs/roadmap/known-issues.md`](docs/roadmap/known-issues.md) tracks places the code doesn't (yet) do what its own docs/tests/design already claim — architectural debt and process/testing gaps, kept trimmed to what's currently open. **The roadmap — phases, tiers, and known issues alike — is explicitly a living document**, and the tiers are a suggested order, not a queue: every boundary is a checkpoint to reconsider the plan as real constraints show up, never a fixed spec to build against on faith.

Language, scope, and build-vs-wrap decisions are locked (Rust, 3D from day one, built from scratch on focused libraries — see [ADR-0001](docs/decisions/0001-rust-3d-from-scratch.md)); RNG-algorithm and ECS-iteration-order determinism policy are in [ADR-0002](docs/decisions/0002-deterministic-rng-and-hecs-iteration-order.md).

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

- [ROADMAP.md](ROADMAP.md) — ground rules, workspace layout, and how the roadmap is organized: completed-phase history plus the four forward-looking capability tiers, all under [`docs/roadmap/`](docs/roadmap/).
- [`docs/decisions/`](docs/decisions/) — ADRs recording why a decision was made and what would change it.
- [`research/`](research/) — the original research and architecture proposal the early roadmap was built on.

## Research index

- [00 — Synthesis & architecture recommendation](research/00-synthesis-and-recommendations.md)
- [01 — Prior art: engines, frameworks, and tooling](research/01-prior-art-engines-tooling.md)
- [02 — Neural world models & generative tooling](research/02-world-models-and-generative-tooling.md)
- [03 — Design principles for agent-native engines](research/03-design-principles-for-agent-native-engines.md)

## Working thesis (short version)

Keep a deterministic, text-represented, ECS-based simulation core as the single source of truth. Expose it through a small, stable, headless-first CLI (mirrored by a thin MCP server) with structured diagnostics on every failure path. Prefer JSON world-state dumps and deterministic replay over screenshots for verifying gameplay logic; reserve rendering/vision-based feedback for genuinely visual questions. Treat generative AI (asset generation, NPC dialogue, eventually world-model-based rendering) as an optional layer on top of that core, never as the core itself.

Full reasoning and trade-offs in [research/00-synthesis-and-recommendations.md](research/00-synthesis-and-recommendations.md).
