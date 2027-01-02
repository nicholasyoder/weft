# Agent-facing guide to Weft

This is the CLI/MCP contract for driving the engine — build it, run it, inspect it, diagnose it — without reading engine source. For *why* the engine is shaped this way, see [README.md](README.md), [ROADMAP.md](ROADMAP.md) (the plan, as a checklist), `docs/design/` (per-area approach), and `docs/decisions/` (ADRs).

Two equivalent surfaces exist, both thin wrappers over the same `engine_cli` library code (see [ADR-0007](docs/decisions/0007-cli-mcp-code-sharing.md) — there is exactly one implementation of each operation). Each operation applies its defaults, checks its arguments and builds its JSON once, for both ([ADR-0081](docs/decisions/0081-one-operations-layer-for-cli-and-mcp.md)), and a parity test holds every operation's CLI and MCP answers identical:

- **`engine`**, a CLI binary (`cargo run -p engine-cli --bin engine --`).
- **`engine-mcp`**, an MCP server over stdio (`cargo run -p engine-mcp --bin engine-mcp`), exposing the same seven operations as typed tools for an MCP-aware agent runtime.

A game binary built on `engine_cli` (e.g. `campsite`) is the same CLI and, via its `mcp` subcommand, the same MCP server, over the game's own component/system registry. See [Driving a game](#driving-a-game-not-just-the-engine).

## Building

```
cargo build --workspace
```

`cargo nextest run --workspace` (plus `cargo test --doc --workspace` — nextest doesn't run doc-tests), `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all -- --check`, and `tools/check-external-game.sh` ([a game outside the workspace](#a-game-in-its-own-repository)) must all stay clean — every phase in [`docs/history/`](docs/history/README.md) has held to this gate. `cargo-nextest` (`cargo install cargo-nextest --locked`) runs the workspace's many integration-test binaries through one shared thread pool instead of one-by-one — dramatically faster wall-clock than plain `cargo test` for this workspace's shape (~7s warm vs. 120s+); prefer it for local runs. `.github/workflows/ci.yml` runs this same full gate on every push to `main` or `develop` and every PR — during iterative work, scope local runs to the crate(s)/test file you're touching (`cargo nextest run -p <crate>` or `--test <file>`) for fast feedback, and lean on CI as the authoritative full-workspace gate rather than re-running everything locally before every push.

## Committing and pushing

Standing permission: commit and push to `main` whenever it makes sense — a coherent, gate-clean unit of work (a phase step, a fix, a doc update) — without asking first. Keep commits focused, and don't push work that's knowingly broken or half-done.

## The seven operations

Each row: CLI subcommand, its args, and the equivalent MCP tool + params. Args not marked required have the CLI's default shown; MCP tool params use the same defaults when omitted.

| CLI | Args | MCP tool | Params |
|---|---|---|---|
| `engine run <scene> \| --recording <file>` | `--assets-dir assets`, `--seed 1`, `--ticks 60`, `--watch`, `--format human\|json` | `weft_run` | `scene` (required unless the game has a default scene) or `recording`, `assets_dir`, `seed`, `ticks` |
| `engine test [--scenario \| --scene \| --recording]` | `--scenario` (default `basic`), `--scene` or `--recording`, `--assets-dir assets`, `--seed 1`, `--ticks 60`, `--format` | `weft_test` | `scenario`/`scene`/`recording` (at most one; defaults to `"basic"`), `assets_dir`, `seed`, `ticks` |
| `engine inspect [--scenario \| --scene \| --recording]` | same as `test` | `weft_inspect` | `scenario`/`scene`/`recording` (at most one), `assets_dir`, `seed`, `ticks` |
| `engine replay <recording>` | `--assets-dir assets`, `--format` | `weft_replay` | `recording` (required), `assets_dir` |
| `engine render <scene> \| --recording <file> --to <file.png>` | `--to` (required), `--from` and `--every` ([a run's frames](#a-runs-frames)), `--assets-dir assets`, `--seed 1`, `--ticks 60`, `--width 256`, `--height 256`, `--frames 1`, `--moving`, `--no-gpu-times`, `--detail 1`, `--camera <spec>`, `--format` | `weft_render` | `to` (required), `from`, `every`, `scene` (required unless the game has a default scene) or `recording`, `assets_dir`, `seed`, `ticks`, `width`, `height`, `frames`, `moving`, `gpu_times` (default `true`), `detail` (default `1`), `camera` |
| `engine mix <scene> \| --recording <file> --to <file.wav>` | `--to` (required), `--assets-dir assets`, `--seed 1`, `--ticks 60`, `--sample-rate 44100`, `--format` | `weft_mix` | `to` (required), `scene` (required unless the game has a default scene) or `recording`, `assets_dir`, `seed`, `ticks`, `sample_rate` |
| `engine import <file>` | `--assets-dir assets`, `--out <path>` (optional — writes the fragment to a file), `--prefab <name>`, `--kit`, `--lod`, `--like <store>` (glTF only; see below), `--max-texture-size <texels>` ([below](#texture-size)), `--compress-textures` and `--texture-use color\|data\|normal` ([below](#texture-compression)), `--heightmap` (see [terrain](#heightmap-terrain)), `--format` | `weft_import` | `input` (required), `assets_dir`, `prefab`, `kit`, `lod`, `like`, `max_texture_size`, `compress_textures`, `texture_use`, `heightmap` |

Two deliberate differences, not omissions:

- **No `--watch`, no `--format` on the MCP side.** `--watch` is a long-running human/dev-loop feature; MCP tool calls are one-shot request/response. Every MCP tool always returns structured JSON — there's no human-text mode to select.
- **`weft_import` never writes a file.** The CLI's `--out` is optional convenience for humans; an agent driving `weft_import` already has filesystem tools of its own if it wants the fragment saved. The tool always returns `fragment` (the pasteable scene-text-file snippet) plus `mesh_hashes`/`texture_hash`/`font_hash`/`audio_hash`/`environment_map_hash` directly in its response. `.hdr`/`.exr` files import as environment maps, whose fragment is a `map = "<hash>"` line for the scene's `[environment]` table. A JPEG, loose or in a glTF, is stored as its own bytes, so its hash is the file's sha256; any other image is stored as an RGBA PNG ([ADR-0066](docs/decisions/0066-jpeg-textures-stored-as-jpeg.md)), unless [compressed](#texture-compression). Meshes and tangents are stored quantized and compressed ([ADR-0084](docs/decisions/0084-meshes-stored-quantized-and-compressed.md)): a position moves at most 1/131,072 of its mesh's longest side (on a power-of-two grid, so round numbers stay exact), a UV at most 1/65,536 of a texture, a normal or tangent at most 0.07°, and a triangle may start at another corner, its winding kept. Tangents, bounds and levels are made from the file's own precision. A mesh stored before that (plain `f32`) still loads as it was; a corrupt blob is `ASSET_ENCODE_ERROR`.

**Importing glTF: named parts, prefabs and kits** ([ADR-0057](docs/decisions/0057-import-names-parts-after-gltf-nodes.md)). Each part is named after its glTF node. If the node has no name, the part takes its mesh's name, and failing that `node_<index>`. Names are sanitized to `[A-Za-z0-9_-]` and made unique with `_2`, `_3`, .... When a mesh has several primitives, each part gets `_<material>` appended, with the prefix every material name in the file shares stripped first (`modular_factory_facade_windows_glass` → `windows_glass`). The default fragment has one `[[entity]]` per part, with the file's placement baked into the meshes, as before. Two layouts are opt-in:

- `--prefab <name>` / `prefab`: one `[prefab.<name>]` with a part per glTF part. The meshes and hashes are the default's.
- `--kit` / `kit: true`: a prefab library, one `[prefab.<node>]` per mesh node, each node's mesh in **its own space**, so a kit's module sits at its own origin and identical copies store once. A node's primitives become parts named after their materials (a one-primitive node has none), and a comment gives each prefab's bounds. Paste it into a library file and place modules with `prefab = "<node>"` ([nested prefabs](#prefabs-in-scene-files)).

**Cards modelled on both sides** ([ADR-0104](docs/decisions/0104-one-side-of-a-card-modelled-twice.md)): in a double-sided material, where two triangles share the same three points and UVs and are wound opposite ways (hair and leaf cards often are), only one is stored, from the side whose normals fit its faces better. Both would draw at one depth, and the wrong one shows as dark patches. `parts[].dropped_twins` counts them.

**Levels of detail** ([ADR-0068](docs/decisions/0068-mesh-lod-generated-at-import-and-chosen-by-screen-size.md)): `--lod` / `lod: true`, with any layout, also stores up to four coarser levels per part, each ~1/4 the triangles of the one before, and writes them as the part's `MeshRef.lod` ([below](#levels-of-detail)). Needle cards and leaves (many tiny separate pieces) are pruned to a seeded subset scaled up to keep their coverage; anything else is simplified with meshoptimizer. A part too small to reduce gets none. The parts of one kit node (or of the whole file) share one sphere, so they switch together. A skinned part's levels each have their own joints and weights (`skin`), and every skinned part of the file shares one sphere, in any layout, so a character's body, head and hair switch together ([ADR-0102](docs/decisions/0102-skinned-levels-of-detail.md)). A group of at least 20,000 triangles that isn't skinned also gets an **impostor** as its last level ([ADR-0069](docs/decisions/0069-impostors-baked-at-import-as-the-last-level.md)): it's baked from 8×8 directions into two 2048² atlases and drawn on one camera-facing card below a screen size of 0.237. It goes on the group's first part, and the others get an empty last level there. Expect a few seconds of bake per group. A fetch manifest's `[asset.kit] lod = true` passes it (`tools/asset-fetch/polyhaven.py`).

**Keeping a rig's hashes** ([ADR-0097](docs/decisions/0097-skeletons-and-clips-quantized-and-kept-across-reimports.md)): `--like <store>` / `like` names an asset store holding an earlier import's skeleton and clips. Each of this import's with the same joints, tracks and keys, and within one step of the stored precision at every value, is stored as that one, hash and all, so another Blender build or `libm` moving floats' last bits doesn't change what scenes name. Anything else is stored as its own. A store that can't be read is `ASSET_IO_ERROR`. `tools/asset-fetch/direct.py` passes it from an entry's `like = "<dir>"`, and then copies what that store holds into the assets dir (a mesh's levels of detail aren't matched, and another Blender build can give them other triangles); the hiker's is its committed fixture store.

<a id="texture-size"></a>**Texture size** ([ADR-0103](docs/decisions/0103-a-texture-size-cap-at-import.md)): `--max-texture-size <texels>` / `max_texture_size` caps the longest side of every texture a glTF's or an image's import stores. A larger one is averaged down to exactly that, its proportions kept, as the renderer averages mips: color in linear light, normals as vectors, a cutout's alpha keeping its coverage. Half the size is the mip the renderer would have made, byte for byte. One that fits is stored as without the option, which is off by default. A capped JPEG is stored as a PNG. A loose image is averaged as color unless `--texture-use` says what it holds ([below](#texture-compression)). The response's `resized_textures` lists `{hash, from: [w, h], to: [w, h]}` for each one made smaller. A cap of 0, one on a file without textures (audio, a font, an environment map) or one with `heightmap` is `IMPORT_INVALID_OPTIONS`. In a `tools/asset-fetch/direct.py` manifest entry it's `max_texture_size = 1024`, beside `lod = true`.

<a id="texture-compression"></a>**Texture compression** ([ADR-0106](docs/decisions/0106-textures-compressed-to-bc7-at-import.md)): `--compress-textures` / `compress_textures: true` stores every texture of a glTF or an image as BC7 with its whole mip chain, a quarter of the memory on the GPU. Off by default; without it a texture's stored bytes and pixels are as ever. It combines with `max_texture_size`, which applies first. It takes a second or so a 1,024² texture, and the same image always gives the same hash.

- What a texture holds decides its mips and format: `color` (sRGB), `data` (roughness, occlusion, ARM, masks, heights) or `normal`. In a glTF the material's slot says. A loose image is color unless `--texture-use` / `texture_use` says `data` or `normal`; that option needs `max_texture_size` or `compress_textures`, and doesn't apply to a glTF. Drawn as something else than it was compressed as, a texture is `RENDER_TEXTURE_USE_MISMATCH` (`context.hash`, `stored`, `used`): import it again with the use it has.
- Sides are multiples of 4: another size is averaged down to the one below and listed in `resized_textures`. One under 4 texels on a side is stored as without the option.
- The response's `compressed_textures` lists `{hash, size: [w, h], use}` for each one compressed. An impostor's atlases never are.
- A GPU without BC7 gets the same texels decoded to RGBA8, in four times the memory. In Rust, `RenderContext::set_texture_compression(false)` does that anywhere (before the first frame), and `texture_compression()` says which is on.
- Given for a file without textures, or with `heightmap`, either option is `IMPORT_INVALID_OPTIONS`. An encoder's failure or a corrupt blob is `ASSET_ENCODE_ERROR`.
- In a manifest: `compress_textures = true` on an entry of `tools/asset-fetch/direct.py` (with `texture_use = "normal"` for a loose image) or `polyhaven.py` (which knows each map's use).

Using both `--prefab` and `--kit` together, using `prefab`, `kit`, `lod` or `like` on a file that isn't glTF, or giving an invalid prefab name fails with `IMPORT_INVALID_OPTIONS` (`context.options`). The JSON from `engine import --format json` and from `weft_import` is the same object (the CLI adds `out`). Alongside `fragment` and every hash, it has `parts`, one entry per glTF part: `{name, node, primitive, prefab, node_index, node_name, mesh_name, material_name, mesh_hash, triangles, dropped_twins, bounds: {min, max}, node_transform: {translation, rotation, scale}, lod}`. `lod` is `null` or `{center, radius, levels: [{mesh_hash, tangent_hash, skin_hash, triangles, method, error, below}], impostor}` (`skin_hash` only for a skinned part, `method` is `"prune"` or `"simplify"`, `error` a simplified level's, in the mesh's units). `impostor` is `null` or `{below, color_hash, normal_hash, views}`, with the hashes and `views` `null` on every part of the group but the first. `bounds` is in the stored mesh's space, which is what to size a collider from. A skinned file also has `skeleton_hash`, `joints` (the skeleton's joint names, `null` for a nameless one, a joint's place in the list being its index in `FootIk`; [ADR-0098](docs/decisions/0098-joint-names-and-attachment-to-a-joint.md)) and `clips`, one `{name, hash, duration, root_motion}` per glTF animation in file order, named like parts (`clip_<index>` when unnamed); `clip_hash` is the first. `root_motion` is the clip's ground motion start to end, `{x, z, turn, distance, speed}` (metres and radians in the skeleton's space, `speed` = `distance / duration`), extracted from the skeleton's first root joint ([root motion](#root-motion)), and the fragment's clip table notes it (`# 1.067 s, moves 1.50 m`, `turns 90°`). Any number of mesh nodes may share the file's one skin (a body and its clothes); the fragment has one `Animator` for them all, with every clip by name, playing the first ([skeletal animation](#skeletal-animation)). Animation channels must be linear (`ASSET_GLTF_UNSUPPORTED` otherwise). A primitive with no `TEXCOORD_0` imports when its material has no textures, and otherwise fails with `ASSET_GLTF_MISSING_UVS` (`context`: `path`, `node`, `node_index`, `mesh`, `mesh_index`, `primitive`, `material`, `textures`, the slots that need UVs), since each texture would be sampled at one texel over the whole surface.

`run`/`render`/`mix` only ever take a scene file (no `--scenario`); `test`/`inspect` accept either a built-in scenario name or a scene file, defaulting to the `basic` scenario if neither is given (a game binary with a default scene uses that scene instead — see below). Every operation but `import` also takes a [recording](#recordings-input-by-tick) instead: its scene (or, for `test`/`inspect`/`replay`, scenario), seed, ticks and every tick's input.

A `mix` sample rate outside 8,000–192,000 Hz is `INVALID_SAMPLE_RATE`. A GPU error that slipped past these checks is `RENDER_GPU_ERROR`, and a device the driver reset or dropped (a frame long enough to time out) `RENDER_DEVICE_LOST` ([ADR-0072](docs/decisions/0072-backstops-for-panics-gpu-faults-and-runaway-scripts.md)), as is an offscreen frame that came back undrawn (a pixel with alpha below 1, which the tone map never writes: its submission was dropped in a reset). Asset uploads go to the GPU in submissions of at most 16 MB, so loading a large scene is never one long job ([ADR-0079](docs/decisions/0079-uploads-paced-in-bounded-submissions.md)). A `render`/`play` side of 0 or past the GPU's largest texture is `RENDER_INVALID_SIZE` (`context.width`, `height`, `max`). A `Camera` with a non-finite position or target, its target at its position, `near` ≤ 0, `far` not beyond `near` or `fov_y_degrees` outside (0, 180) is `RENDER_INVALID_CAMERA` (`context.entity`); one looking straight up or down is fine. `render --camera` / `weft_render`'s `camera` ([ADR-0093](docs/decisions/0093-render-from-another-viewpoint.md)) renders from another viewpoint without editing the scene: either a `Camera` entity's `SceneName` (even in a multi-camera scene), a shorthand `[entity:]px,py,pz@tx,ty,tz[@fov]`, or an object `{position, target, relative_to?, fov_y_degrees?}` that inherits optical/post settings from the scene's camera (`relative_to` adds the named entity's final `Transform.position` in world space). A missing or ambiguous camera or `relative_to` anchor is `RENDER_UNKNOWN_CAMERA` (`context.camera` + `context.available`, or `context.relative_to`); an invalid override is `RENDER_INVALID_CAMERA` (`context.entity = "<camera>"`). When used, `render`'s JSON adds `camera`. A drawn mesh's non-finite `Transform` is `RENDER_INVALID_TRANSFORM`, and a non-finite `Material` factor (or one out of its documented range) `RENDER_INVALID_MATERIAL`, both with `context.entity`. `engine mix`/`weft_mix` never open a real audio device — the same offline/deterministic posture `render`/`weft_render` already has for graphics (see ADR-0016). Only `engine play` (CLI-only, no MCP tool — see below) touches a live device, and does so gracefully: no device available just means no sound, not a crash.

### A run's frames

`render --every <n>` draws the run as it goes, in one simulation and on one GPU context ([ADR-0129](docs/decisions/0129-a-runs-frames-in-one-render-and-text-beyond-ascii.md)):

```
engine render s.toml --to out/walk.mp4 --ticks 300                       # a video: every tick, 60 a second
engine render s.toml --to out/walk.png --ticks 300 --from 120 --every 2  # out/walk_00000.png and on: after 120 ticks, 122, ... 300
```

- `from` is the first frame's tick (`every` by default) and `every` how many lie between frames (1 by default). Either one, or a `to` ending `.mp4`, makes it a sequence. Everything else is `render`'s: a `recording`, a `camera`, a size.
- Each picture is the one `render --ticks <that tick>` gives, but for [live water](#live-water), which runs on from frame to frame.
- The response adds `sequence: {from, every, frames, fps, files}`. `fps` is the sim's own speed, and `files` the PNGs' pattern, `out/walk_%05d.png` (`null` for a video), as `ffmpeg -framerate <fps> -i` takes it. Give PNGs an empty directory: an earlier, longer run's aren't removed. `stats` is the last frame's, its times over them all.
- A video needs `ffmpeg` with libx264 on the `PATH`, and has no sound: join it to `engine mix`'s WAV of the same run. An odd side is padded by a pixel.
- Failures: `INVALID_SEQUENCE` (`context.field`: an `every` of 0, a first frame that isn't from tick 1 to the last, or `frames` or `moving`, which time one world), `RENDER_NO_FFMPEG`, before anything is simulated, and `RENDER_VIDEO_ERROR`, with what `ffmpeg` said. A failed video leaves the last one there.

## Driving a game, not just the engine

`engine` and `engine-mcp` know only the engine's built-in components. A scene that uses a game's own components (the campsite's `Gatherer`, say) fails on them with `SCENE_UNKNOWN_COMPONENT`, and `context.component` names the missing one. Drive that scene through **the game's own binary** instead. It has the same subcommands, flags, output shapes, and error contract, plus an `mcp` subcommand that serves the same seven tools over stdio:

```
cargo run -p campsite -- inspect --format json          # the game's default scene
cargo run -p campsite -- render --to shot.png           # 1280x720, the game's asset store
cargo run -p campsite -- mcp                            # MCP server over the game's registry
cargo run -p campsite                                   # no subcommand: play
```

The first-person controller is not a game component: `FirstPerson` (on a kinematic capsule) and `FirstPersonCamera` (on the `Camera`), with the systems `first_person` (before `physics`) and `first_person_camera` (after it), are engine built-ins ([ADR-0046](docs/decisions/0046-shared-first-person-controller.md)), and so is the third-person one: `ThirdPerson` (on a kinematic capsule), `Locomotion` (beside the `Animator` it carries) and `ThirdPersonCamera` (on the `Camera`), with the systems `third_person` (before `physics`) and `third_person_camera` (after it) ([ADR-0090](docs/decisions/0090-a-third-person-controller-and-camera-beside-the-first-person-one.md), [below](#third-person)). `engine` loads a scene that only uses them. The games in `games/` (`campsite`, `alley`, `trail`, `hiker`, `lake`, `sandbox`) are listed in [`games/README.md`](games/README.md).

A game binary's defaults can differ from `engine`'s. With a default scene, the positional `scene` is optional (and so is MCP's `scene` on `weft_run`/`weft_render`/`weft_mix`; on a server with no default scene, leaving it out is `INVALID_PARAMS`), `test`/`inspect` fall back to that scene instead of the `basic` scenario, and a bare invocation means `play`. `--assets-dir`, the `render`/`play` size and their `--detail` ([levels of detail](#levels-of-detail)) can also have their own defaults: the hiker's detail is 0.8. `<game> --help` shows them, and the MCP server's instructions name the default scene and assets dir, and the detail when it isn't 1.

To give a new game this surface ([ADR-0029](docs/decisions/0029-game-registry-aware-cli-mcp.md)), build an `engine_cli::Game` from `engine_cli::registry::components()`/`systems()` plus the game's own registrations, and make `main` one line:

```rust
pub fn game() -> engine_cli::Game {
    engine_cli::Game::new("mygame", components, systems)        // fn() -> ComponentRegistry / SystemRegistry
        .with_default_scene(concat!(env!("CARGO_MANIFEST_DIR"), "/scenes/main.toml"))
        .with_assets_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/assets"))
        .with_detail(engine_cli::Detail::Scale(0.8))            // optional: default `--detail` (1 if unset)
        .with_window_title("My Game")                           // optional: `play`'s window; "Weft" if unset
        .with_mcp(engine_mcp::serve_stdio)                      // optional: `mygame mcp`
        .with_notes(concat!(env!("CARGO_MANIFEST_DIR"), "/NOTES.md")) // optional: controls/credits for `mygame package`
}
fn main() -> std::process::ExitCode { engine_cli::cli::main(&mygame::game()) }
```

In Rust (tests, tools), the same operations are methods on the `Game`. The seven take a request, as a tool call does, with the same defaults and checks: `game.run_op(RunRequest { scene: Some(..), ticks: Some(5), ..Default::default() })`, `test_op`, `inspect_op`, `replay_op`, `render_op`, `mix_op`, `import_op`, each giving a response whose `into_json()` is the CLI's and the tool's JSON. Below them are the building blocks, which take every argument and apply no defaults (0 ticks is a tick-0 dump, not `INVALID_TICKS`): `game.run_and_dump(..)`, `verify_determinism`, `render_scene`, `mix_scene`, `build_sim`, `play`. `engine_mcp::WeftServer::for_game(game)` is the MCP server. The engine-only free functions (`engine_cli::run_and_dump`, ...) are just `Game::engine()` versions of these. The stock `engine` binary has no MCP server built in, so `engine mcp` fails with `MCP_UNAVAILABLE`. Use `engine-mcp` there.

## A game in its own repository

A game needn't be in `games/`. In another repository it depends on weft's crates by git, all at one commit ([ADR-0118](docs/decisions/0118-hecs-by-path-so-a-game-can-live-in-its-own-repository.md)). `tests/external-game` is a whole one, as small as it gets, and `tools/check-external-game.sh` checks it still builds, in CI too.

```toml
[dependencies]
engine-cli = { git = "https://github.com/nicholasyoder/weft", rev = "<commit>" }
engine-core = { git = "https://github.com/nicholasyoder/weft", rev = "<commit>" }
# ... and engine-mcp, engine-scene, engine-render, engine-physics as it uses them

[profile.dev.package."*"]      # a dependency's profiles aren't used, and physics and
opt-level = 1                  # image decoding crawl without this
```

- **hecs is `engine_core::hecs`.** Don't depend on hecs: crates.io's is another crate, whose `World` isn't the engine's and which has no change stamps. For `glam` (and `rapier3d` or `wgpu`, if it needs them), ask for the version in weft's root `Cargo.toml`, for the same reason.
- **Copy weft's `Cargo.lock`** beside the game's `Cargo.toml` to start with. Cargo drops what it doesn't need, and everything else is at the versions weft is tested with.
- **Assets** are imported by the game's own binary, `cargo run -- import model.glb`, into the store `Game::with_assets_dir` names. The fetch tools (`tools/asset-fetch`) stay in a weft checkout: give them the game's manifest, `--assets-dir` and, as `--engine`, its binary.
- **Gameplay in Rust** needs no paths. A Lua `Script.path` that's relative is looked for in the working directory, not beside the scene, so a game with scripts sets the public field `game.script_root = Some(..)` to its own directory (`env!("CARGO_MANIFEST_DIR")`). A package sets it itself.
- **Working on both at once**: leave the game's dependencies as they are, and point them at a checkout in its `.cargo/config.toml`, uncommitted. List every weft crate the game's `Cargo.toml` names, or Cargo builds that one from git and its types don't match the rest's (what those crates use in turn comes from the checkout by itself):

  ```toml
  [patch."https://github.com/nicholasyoder/weft"]
  engine-cli = { path = "../weft/crates/engine-cli" }
  engine-core = { path = "../weft/crates/engine-core" }
  # ... and so on, for each one the game names
  ```

  When the engine's change is pushed, move `rev` to it and take the patch out.

## Packaging a game (CLI-only)

`<game> package [scene] --out <dir> [--assets-dir] [--notes <file>] [--allow-debug] [--format json]` writes a standalone directory someone else can run ([ADR-0044](docs/decisions/0044-self-packaging-game-binaries.md)). It packages **the running binary**, so build it in release first; a debug build fails with `PACKAGE_DEBUG_BUILD` unless `--allow-debug`:

```
cargo run --release -p campsite -- package --out dist/campsite --format json
tar -czf campsite.tar.gz -C dist campsite                # optional: one file to hand over
dist/campsite/campsite                                    # play, from any working directory
dist/campsite/campsite render --to shot.png               # every headless subcommand works too
```

- The package holds the binary, `weft-package.toml`, `scenes/` (the scene and its prefab files), the scene's scripts at their relative paths, `assets/` with **only** the store files the scene references, a generated `README.md`, and the game's `NOTES.md` (`Game::with_notes` or `--notes`).
- At startup a binary with `weft-package.toml` beside it uses the package's scene, assets and notes, and resolves relative script paths against the package directory. Without one (`cargo run`), nothing changes.
- `--format json` reports `{status, game, out, binary, profile, scene, prefab_files, scripts, assets, notes, files, bytes}`, with paths relative to `out`.
- Referenced assets are every asset hash in the loaded scene's tick-0 world dump (game components included), in its [spawnable prefabs](#spawning-prefabs-while-the-game-runs) and in their scripts' source. An asset that only game code names isn't found. Failures: `PACKAGE_ASSET_MISSING` (`context.missing` lists every `{hash, referenced_by}`), `PACKAGE_UNPORTABLE_PATH` (a prefab file outside the scene's directory, or an absolute or `..` script path), `PACKAGE_PATH_CONFLICT`, `PACKAGE_OUT_UNUSABLE` (`--out` is a file, or a non-empty directory that isn't an earlier package), `PACKAGE_NOTES_NOT_FOUND`, `PACKAGE_IO_ERROR`, `PACKAGE_VERIFY_FAILED` (the staged package didn't load; `context.cause`), and, from a packaged binary at startup, `PACKAGE_MANIFEST_INVALID`.
- There's no MCP tool: the artifact is the running executable, and an MCP server's executable is the server. Only Linux is verified.

## Output shape

**CLI, `--format json`** (default is human-readable text): one JSON object printed to stdout on success, e.g. `engine run`:
```json
{"status": "ok", "scene": "...", "seed": 1, "ticks": 60, "world": {"tick": 60, "seed": 1, "entities": [...]}}
```
`inspect` and `replay` print the world/recording dump directly, with no `status` wrapper. `render` (and `weft_render`) also returns `stats`, what the frame drew ([ADR-0055](docs/decisions/0055-frustum-culling-and-instanced-batches.md)): `drawables`, then `main`, `shadow` and `probes`, each `{views, draws, instances, culled}`. They count mesh draw calls only, `probes` only on a frame that captured them. A hidden mesh (`MeshRef.visible = false`, [ADR-0060](docs/decisions/0060-a-visibility-switch-for-drawables.md)) counts in `drawables` and in no pass. Each pass also has `levels` (instances drawn at each level of detail, `[0]` being meshes' own, every mesh without levels included, an impostor at its level's index) and `faded` (instances drawn dithered in a crossfade, both sides counted); `drawables` and `culled` count entities, whatever their levels. `terrain_chunks` counts the chunks of every terrain; each chunk counts in `drawables` and in every pass like one more entity ([ADR-0070](docs/decisions/0070-heightmap-terrain-with-blended-ground-layers.md)). `scatter_cells` counts the cells of every scatter, one per cell and level of detail, each counting the same way ([below](#instanced-scatter)); a scatter's placements count in `instances`, `levels` and `faded` like entities.

Culling runs on the GPU where the device has `INDIRECT_FIRST_INSTANCE` ([ADR-0085](docs/decisions/0085-gpu-driven-culling-indirect-draws-and-a-depth-prepass.md)), and on the CPU otherwise or for a frame too large for one 128 MiB storage binding (about 1.2 million candidates, each entity or placement once per level it may draw). The stats are the same either way, counted on the GPU and read back with the frame. In Rust, `RenderContext::set_gpu_culling(false)` and `set_depth_prepass(false)` switch the GPU's culling and the cutouts' depth prepass off, and `last_culled_on_gpu()` says how the last frame was culled.

**Frame time** ([ADR-0075](docs/decisions/0075-frame-time-from-timestamp-queries-and-repeated-frames.md)): `stats.timing` is how long the frame took, in milliseconds rounded to the microsecond. It's measured, so it differs run to run and is never in a world dump; compare `stats` without it. `--frames N` (1–1,000, else `INVALID_FRAMES` with `context.frames`, `max`) renders the final world N times on one context: the image and the counts are the last frame's (identical to one frame's), and each time is the median over the frames after the first, since the first creates pipelines and uploads every asset. `--moving` makes each frame forget what the views saw, as a moving camera does: every view is culled and every shadow view drawn again (still, a shadow layer already holding its depth isn't redrawn). Measure the trail with `--frames 30`, standing and with `--moving`.

```json
"timing": {"frames": 30, "measured": 29, "moving": false, "gpu_timestamps": "sections",
  "cpu_ms": {"extract", "probes", "prepare", "cull", "upload", "shadow", "main", "post", "ui",
             "submit", "acquire": null, "readback", "total"},
  "gpu_ms": {"frame", "cull", "clusters", "shadow", "shadow_views": [..], "main",
             "main_sections": {"meshes", "terrain", "impostors", "sky", "particles"},
             "ambient_occlusion", "see_through", "bloom", "tonemap", "ui"},
  "first_frame_ms": {"cpu", "gpu"}, "min_frame_ms": {"cpu", "gpu"}}
```

- `cpu_ms` is per step on the rendering thread: `extract` syncs the world's components into the kept drawables, `prepare` readies pipelines, targets and new drawables' GPU state, `cull` lays out every view's culling (on the CPU path, culls and batches them), `shadow`/`main`/`post`/`ui` record those passes, and offscreen `readback` runs from submission until the pixels are on the CPU (the GPU's frame plus a copy, ~7 ms at 1280×720 that a window doesn't pay). `probes` is a light-probe capture, GPU wait included, and isn't timed on the GPU.
- `gpu_ms` comes from timestamp queries around each pass. `cull` is the compute pass that culls every view, chooses levels and compacts the draws ([ADR-0085](docs/decisions/0085-gpu-driven-culling-indirect-draws-and-a-depth-prepass.md)), `null` on a frame culled on the CPU; `clusters` the one that sorts lights and [decals](#decals-and-wet-surfaces) ([ADR-0109](docs/decisions/0109-lights-and-decals-in-one-set-of-clusters.md)), `null` in a frame with no spot light, point light or decal. `shadow_views` is per view in `stats.shadow`'s order (the sun's cascades nearest first, then local lights), `null` for one not redrawn; `ambient_occlusion` is its own passes together, `null` with it [off](#ambient-occlusion); `see_through` is the [see-through pass](#see-through-surfaces) with its copies of the scene and any [water](#water), `null` in a frame without one (its CPU time is in `main`); `bloom` is `null` with bloom off, `ui` with no text or quads. A frame with [view models](#view-models) also has `view_models`. A frame with [live water](#live-water) also has `water_sim` and `water_surface`, and one with [liquid in three dimensions](#boxes-of-liquid) `liquid_sim`, `liquid_sort` (every fourth tick) and `liquid_surface`; other frames don't have the keys. `water_surface` is part of `see_through`. `main_sections` splits the main pass by its draws (approximate: draws overlap) and is `null` without `TIMESTAMP_QUERY_INSIDE_PASSES`; `meshes` includes the depth prepass of cutouts and crossfades. `frame` runs from the first pass's start to the last one's end.
- Without timestamp queries, or with `--no-gpu-times` (`gpu_times: false`), `gpu_timestamps` and every GPU value are `null`; nothing fails.

A world dump (`inspect`'s output, `run`/`test`'s `world`, each `replay` snapshot) always has the same five keys ([ADR-0041](docs/decisions/0041-scene-settings-in-the-world-dump.md)), and a sixth, `fluids`, when the scene defines any ([below](#fluids)):
```json
{"tick": 60, "seed": 1, "entities": [{"entity": "0v1", "components": {"SceneName": "camera", ...}}],
 "environment": {"sky_color": [...], "ground_color": [...], "intensity": 0.35, "map": "<hash>" | null,
                 "map_intensity": 1.0, "map_rotation": 0.0, "map_lighting_clamp": 16.0,
                 "map_b": "<hash>" | null, "map_b_intensity": 1.0, "map_b_rotation": 0.0,
                 "map_b_lighting_clamp": 16.0, "map_blend": 0.0,
                 "sun_disc_size": 0.53, "sun_disc_intensity": 1.0,
                 "ground_albedo": [r, g, b] | null,
                 "haze": {"density": 0.0, "height_falloff": 0.0, "base_height": 0.0,
                          "start_distance": 0.0, "color": "sky" | [r, g, b],
                          "sun_scatter": 0.0, "sun_anisotropy": 0.7},
                 "wind": {"strength": 0.0, "direction": [1.0, 0.0], "gust": 0.5,
                          "gust_size": 40.0, "gust_speed": 6.0},
                 "ambient_occlusion": {"strength": 0.0, "radius": 0.5, "quality": "medium"}},
 "audio": {"master": 1.0, "music": 1.0, "sfx": 1.0}}
```
`environment` and `audio` are the live `[environment]`/`[audio]` settings at that tick, so a system's writes (a day cycle's `map_blend`) show here and `engine test` diffs them. They are always present with every field, defaults included, even when the scene has no table. `f32` values widen to `f64` (`0.35` prints as `0.3499999940395355`), the same as components. To write a dumped environment back as `[environment]`, drop the `null` keys and write the rest as they are, `haze`, `wind` and `ambient_occlusion` as `[environment.haze]`, `[environment.wind]` and `[environment.ambient_occlusion]` tables ([below](#distance-haze), [wind](#wind-sway), [ambient occlusion](#ambient-occlusion)): it loads to the same dump. A key that applies only with a `map` (`map_*`, `sun_disc_*`), only with a `map_b` (`map_b_*`, `map_blend`) or only without a map (`sky_color`, `ground_color`, `intensity`) loads at its default whatever else is set, and is `SCENE_PARSE_ERROR` at any other value, since it would do nothing (`ground_albedo` and `map_b` need a `map` at any value).

**MCP**: each tool's `structuredContent` is exactly that same JSON object (`CallToolResult::structured`) — an agent reading a `weft_run` response sees the identical shape a CLI `--format json` caller would.

## Errors — the one contract that matters most

Every failure, on both surfaces, is `{"code": "STABLE_UPPER_SNAKE_CODE", "message": "human-readable sentence", "context": {...}}` (`context` may be `null`). This is `engine_cli::diagnostics::CliError`'s `Serialize` shape — see `crates/engine-cli/src/diagnostics.rs` for the full constructor list, and each `engine-*` crate's `src/error.rs` for the domain-specific codes it wraps (`SCENE_*`, `RENDER_*`, `ASSET_*`, `SCRIPT_*`, `IMPORT_*`, `RECORDING_*`, plus CLI-level ones like `SCENARIO_NOT_FOUND`/`INVALID_TICKS`). Codes are stable and meant to be pattern-matched on, not just read. A recording that can't be replayed as written is `RECORDING_INVALID` (`context.field`), and one holding an unknown key `RECORDING_UNKNOWN_INPUT` ([recordings](#recordings-input-by-tick)); `Game::run_and_dump_snapshots` called from Rust with a `dump_every` of 0 is `INVALID_DUMP_EVERY`.

- **CLI**: non-zero exit code; the error is always on **stderr**, regardless of `--format`. `--format json` prints `{"error": {...}}`; the default human format prints `error[CODE]: message`. A command line clap rejects (an unknown flag, a bad value) is `INVALID_ARGS` (`context.kind`, e.g. `"unknown_argument"`, and `context.argument`), exit code 2; `--help` prints as usual.
- **MCP**: `isError: true` with `structuredContent: {"error": {...}}` — the identical envelope, reached via `CallToolResult::structured_error`, never a raw MCP protocol-level error. A domain failure like an unknown scenario is something the calling agent is meant to see and act on, not something hidden behind an opaque JSON-RPC error (see the doc comment on `CallToolResult::error` in `rmcp` for the distinction, and [ADR-0007](docs/decisions/0007-cli-mcp-code-sharing.md)).

**A failure during a tick or a render names its entity** as `context.entity`, by the scene's name for it (a raw id like `3v1` only for one spawned in Rust or already despawned). A failing system's context is `{system, tick, entity}`.

**A bug still answers in the envelope** ([ADR-0072](docs/decisions/0072-backstops-for-panics-gpu-faults-and-runaway-scripts.md)): a panic is `INTERNAL_PANIC` (`context.location`; set `RUST_BACKTRACE=1` for the trace), exit code 1 on the CLI, and an MCP tool call answers with it and the server carries on. `run --watch` reports it and keeps watching.

**A component without what it needs fails the load** ([ADR-0064](docs/decisions/0064-components-declare-what-they-need.md)). No system skips an entity for lacking part of a set: a scene entity with `RigidBody` or `Collider` but not both plus a `Transform`, a `MeshRef` without a `Transform` and a `Material`, a `ViewModel` without a `Transform` and a `MeshRef`, a `Camera`, `Light`, `LightProbe`, `ParticleEmitter`, `Decal`, `DropletBurst`, `FluidVolume`, `Stream`, `Ribbon`, `Combustion` or `AudioSpatial` without a `Transform`, a `WaterSounds` without a `FluidVolume` or a `Stream`, a `LiveWater` without a `FluidVolume`, a `LiquidBox` without a `Transform`, a `Buoyancy` without a `Transform`, `RigidBody` and `Collider`, an `Animator` without a `MeshRef`, a `FootIk` or `Footsteps` without an `Animator` and a `Transform`, a `PosedBy` without a `Transform` and a `MeshRef`, an `AttachedTo` or `ChildOf` without a `Transform`, a `StateMachine` without an `Animator`, a `Terrain` or `Grounded` without a `Transform`, a `CharacterSettings`, `InitialVelocity`, `FirstPerson` or `ThirdPerson` without a `Transform`, `RigidBody` and `Collider`, a `MovedBy` or `Teleport` without a `FirstPerson` or a `ThirdPerson`, a `FirstPersonCamera` or `ThirdPersonCamera` without a `Transform` and a `Camera`, or a `Locomotion` without an `Animator` fails with `SCENE_MISSING_COMPONENT` (`context.entity`, `prefab`, `component`, `missing`). Nothing is defaulted: a prefab instance whose layers write no `Transform` has none, so place it with `components.Transform = {}` for the origin. A game declares its own components' needs with `ComponentRegistry::require("Door", &["Transform"])`; a need written `"A|B"` is met by either.

A request that can't be satisfied always fails loudly with one of these — no command silently no-ops on bad input (this is a first-class design goal, not incidental; see `research/03 §7`). If you hit a failure mode that *doesn't* produce a structured `{code, message, context}` error on either surface, that's a bug worth filing/fixing, not a case to work around.

## Prefabs in scene files

A scene can define a prop once and place it many times ([ADR-0035](docs/decisions/0035-load-time-prefabs.md)). Prefabs are `[prefab.<name>]` tables, written inline or in library files that the scene lists in a top-level `prefab_files = ["props.toml"]` (resolved against the scene file's directory). An instance is an `[[entity]]` with `prefab = "<name>"`, usually plus a `Transform`:

```toml
[[entity]]
name = "barrel"
prefab = "barrel"
components.Transform = { position = [2.7, 0, -0.2] }
components.Material = { roughness = 0.6 }      # optional per-field override
```

- An instance's components override the prefab's one field at a time. A field is replaced whole, and a component the prefab lacks is added. `Transform` composes instead: instance, then prefab, then part.
- A multi-part prefab (`[[prefab.<name>.part]]`, each with a `name`) expands to `<instance>/<part>` entities, in part order. Its top-level `components` are shared by every part. To override one part, write `[entity.parts.<part>.components.<C>]`.
- **Kits (nested prefabs, [ADR-0056](docs/decisions/0056-nested-prefabs-and-library-includes.md)).** A part can place another prefab with `prefab = "<module>"`. Its `components` (the `Transform` is where the module sits) and `parts` then override that module, like an instance's do. This nests to any depth, and names are paths: `<instance>/<part>/<subpart>`. A module without parts is one entity, named after the part. To override one leaf at any depth, quote its path, which is its `inspect` name minus the instance: `[entity.parts."f1c01/glass".components.Material]`. A path must name an entity that spawns, and the error lists the valid ones. Precedence goes outermost first, with the outer prefab's shared components last. `Transform` composes through every level.

  ```toml
  # kit/facades.toml
  prefab_files = ["modules.toml"]               # relative to this file
  [[prefab.wall.part]]
  name = "f1c00"
  prefab = "window_small"                       # defined in modules.toml
  components.Transform = { position = [0.0, 3.0, 0.0] }
  [prefab.wall.part.parts.glass.components.Material]
  emissive = [2.0, 1.4, 0.8]
  ```
- A library file holds `[prefab.*]` tables and its own `prefab_files`, resolved against that file's directory. Each file is read once per scene, so diamond includes are fine. Prefab names are one namespace across all files.
- Expansion happens at load. `inspect` shows plain entities, each carrying a `ScenePrefab` next to its `SceneName`. For a nested part, `ScenePrefab` is the innermost prefab, the one that defines its mesh and material. `run --watch` also reruns when any library changes, including those reached through other libraries, and `package` carries them all (each must sit in the scene's directory or below).
- Failures: `SCENE_UNKNOWN_PREFAB` (`context.available` lists the defined prefabs; `context.entity`, or `in_prefab`/`part` for a nested part), `SCENE_DUPLICATE_PREFAB`, `SCENE_PREFAB_READ_ERROR`/`SCENE_PREFAB_PARSE_ERROR` (`context.prefab_file`, plus `included_from` for a library reached through others), `SCENE_PREFAB_ERROR` (a bad definition, checked even when unused; `context.part` for a nested part's override path), `SCENE_PREFAB_INSTANCE_ERROR` (a bad instance or override; `context.entity`/`part`), `SCENE_PREFAB_CYCLE` (prefabs placing each other; `context.chain`), and `SCENE_PREFAB_INCLUDE_CYCLE` (libraries including each other; `context.chain` of files). An expanded entity missing what its components need (a collider-only part of an instance placed without a `Transform`) is `SCENE_MISSING_COMPONENT` (see [Errors](#errors--the-one-contract-that-matters-most)). Unknown keys in `[[entity]]` and prefab tables are `SCENE_PARSE_ERROR`.

`games/campsite/scenes/props.toml` is a working library. `crates/engine-cli/tests/fixtures/scenes/kit_alley.toml` (with `kit/`) is a small kit: module prefabs, a wall library including them, and overrides at depth.

### Spawning prefabs while the game runs

A scene lists the prefabs its game may spawn, and a system in Rust spawns them by name ([ADR-0120](docs/decisions/0120-prefabs-spawned-while-the-sim-runs-from-a-list-the-scene-gives.md)):

```toml
prefab_files = ["robots.toml"]
spawnable = ["hound", "grenade"]                 # top level, before the first table; names from any library
```

```rust
let hound = engine_scene::spawn_prefab(args.world, args.resources, "hound", at, Some("rex"))?;  // at: Transform
let core = hound.part("core").unwrap();          // by part path: "left/foot" through a nested prefab
hound.entities();                                // all of them, in part order: to exclude from a ray, say
let grenade = engine_scene::spawn_prefab(args.world, args.resources, "grenade", at, None)?;     // named "grenade_1"
args.world.insert_one(grenade.first(), InitialVelocity::linear(throw))?;
hound.despawn(args.world);
```

- It's the same as an `[[entity]]` with that `prefab` and `Transform`: nested parts, names (`rex/left/foot`), checks, `Grounded` settling. On an error nothing is spawned. `?` passes it on as the system's.
- Spawned before `physics` in a tick, its bodies move in that tick. Until physics has run, or the next tick has begun, `PhysicsState` calls naming them are `PHYSICS_UNKNOWN_BODY`.
- What moves one part moves only it and its children: give the others a [`ChildOf`](#parents-and-children) it. A `ChildOf` put on a part after spawning carries those on it along.
- A name given must be free. One written inside a prefab (`MovedBy.animator`, `ThirdPerson.model`) is a whole name, so set it after spawning. `AttachedTo` without an `animator` finds its own.
- `engine_core::entity_named(world, "rex/core")` finds any entity by name.
- Each listed prefab is checked when the scene loads, its scripts are loaded then, and a [package](#packaging-a-game-cli-only) has its assets and scripts.
- Failures: `SCENE_PREFAB_NOT_SPAWNABLE` (not in `spawnable`; the message lists what is), `SCENE_UNKNOWN_PREFAB` (also for a name in `spawnable`), `SCENE_PREFAB_INSTANCE_ERROR` (a name that's taken or empty, a `Transform` that isn't finite), and the loader's own.

## Parents and children

A `ChildOf` keeps an entity where it is on another ([ADR-0125](docs/decisions/0125-children-placed-on-their-parents-after-every-system.md)). In a prefab, write each part where it stands, as ever, and say what it's on:

```toml
[prefab.drone.components]
ChildOf = { parent = "chassis", inherit_scale = false }   # every part that says nothing else, but the chassis
[[prefab.drone.part]]
name = "chassis"
components.Transform = { scale = [0.5, 0.12, 0.5] }
# ... its mesh, kinematic body
[[prefab.drone.part]]
name = "left"
prefab = "rotor"                             # a module: what it leaves free goes on the chassis,
components.Transform = { position = [-0.4, 0.05, 0.0] }   # and its blades stay on its own duct
[[prefab.drone.part]]
name = "eye"
components.Transform = { position = [0.0, 0.0, 0.3] }
components.Light = { type = "point", range = 4.0 }

[[entity]]                                   # outside a prefab, by whole name
name = "tag"
components.Transform = {}
components.ChildOf = { parent = "scout/chassis", offset = { position = [0.0, 0.5, 0.0] }, inherit_scale = false }
```

| Field | |
|---|---|
| `parent` | in a prefab, one of its parts (`"left/duct"` through a nested one); in an `[[entity]]`, a script or Rust, a whole name as `inspect` shows it |
| `offset` | its `Transform` in the parent's space. Left out, it's where it stands relative to the parent when first placed, and is filled in then |
| `inherit_scale` | `true` by default: the parent's `scale` scales it and its offset. `false` for what's on a scaled cube |
| `orphan` | when the parent is despawned: `"despawn"` (the default) goes too, with its own children; `"detach"` stays where it was, free |

- The engine writes the child's `Transform`, in the world like any other, at the start of every tick, after every system and after scripts. No system needs listing, and every one sees children in place. **Move a child by its `offset`**, blades say: `world.get::<&mut ChildOf>(blades)?.offset.as_mut().unwrap().rotation = ...`. What's written to its `Transform` is replaced.
- **Detach** it with `world.remove_one::<ChildOf>(entity)`: it stays where it is. For a part that then falls, set its `RigidBody.body_type` to `dynamic` in the same tick, or insert a `RigidBody` and `Collider`.
- **Attach** in Rust: `ChildOf::new("scout/chassis")` or `ChildOf::of(world, entity)`, then `.at(offset)`, `.without_scale()`, `.detached_by_despawn()`. Without `.at` it keeps its place. To change parents and keep its place, insert a new one.
- **Bodies**: a kinematic child's collider goes with its parent, in the same step if the parent is kinematic, a tick behind if it's dynamic. A character isn't stopped by what it carries, and a query that leaves an entity out (`exclude`, `engine.raycast`'s caller) leaves out its children too. On a dynamic parent give them `filter = 0`, or they push it.
- View models can be each other's children. A child `Camera` keeps its `target`.
- In Rust, after moving a parent outside a tick, `engine_core::place_children(world)`.
- Failures, all with `context.entity`, the child: `HIERARCHY_UNKNOWN_PARENT` (no entity has the name, or two do), `HIERARCHY_CYCLE`, `HIERARCHY_NO_TRANSFORM` (either of them), `HIERARCHY_INVALID_OFFSET` (not finite, or turned on a parent whose scale is uneven: set `inherit_scale = false`), at load, on spawning or in a tick (system `hierarchy`); `SCENE_PREFAB_INSTANCE_ERROR` for a `parent` that isn't a part of the prefab; `PHYSICS_BODY_NOT_KINEMATIC` for a dynamic body, or a fixed one whose parent moves; `SCENE_COMPONENT_CONFLICT` with what else places an entity (`AttachedTo`, `PosedBy`, `CharacterSettings`, the controllers and their cameras, `Buoyancy`, `InitialVelocity`, `Terrain`, `Scatter`).

`crates/engine-cli/tests/fixtures/scenes/drone.toml` is a whole one.

## Scripts

A `Script` runs sandboxed Lua 5.4 ([ADR-0012](docs/decisions/0012-expanded-scripting-api.md), [ADR-0072](docs/decisions/0072-backstops-for-panics-gpu-faults-and-runaway-scripts.md)):

- Each file has its own globals, `_G`, `math`, `string`, `table`, `coroutine`, `utf8` and `load`: nothing one script writes is seen by another. There's no file or OS access, no `collectgarbage`, no `__gc`, and `print` goes to stderr.
- One call (and one file's top level) may run 10 million VM instructions, and all scripts together may hold 256 MiB: past either is `SCRIPT_BUDGET_EXCEEDED`, and no later script runs that tick. A single library call isn't counted (a pathological string pattern can still stall).
- A returned table deeper than 64 levels or with over a million values is `SCRIPT_RESULT_ERROR`.
- `pairs` and `next` walk keys in sorted order: numbers ascending, then strings by bytes, then `false`, `true` ([ADR-0073](docs/decisions/0073-what-byte-for-byte-covers-sorted-lua-pairs-and-one-tick-number.md)). Lua's own order changes from run to run. Walking a table that has a table, function or coroutine key is `SCRIPT_RUNTIME_ERROR`; looking such a key up is fine. A `__pairs` metamethod keeps its own order.
- A script's function is called as `on_tick(components, tick, dt, self_id)`. `tick` is the tick being stepped, the same number systems get: 0 in the first, so a write made when `tick == 30` shows in the dump after 31 ticks. A script error's `context.tick` is that tick.
- A returned component is merged over the entity's current one, a field at a time, like a prefab override ([ADR-0080](docs/decisions/0080-live-component-edits-rebuilt-in-place.md)): `{Transform = {position = {1, 0, 0}}}` keeps rotation and scale, and a returned field (`shape`, say) is replaced whole. A component the entity lacks is added as returned. `Scatter` is replaced whole; a game declares such a component of its own, one whose dump its loader can't read, with `ComponentRegistry::written_whole`. The entity's resulting components are checked before anything is written: one left without what it needs is `SCRIPT_MISSING_COMPONENT`, one with a component it excludes `SCRIPT_COMPONENT_CONFLICT`.
- `engine.raycast(origin, direction, max_distance)` and `engine.shape_cast(shape, origin, direction, max_distance)` look for the first thing hit, skipping sensors and the calling entity's own body. The shape is `{kind = "sphere", radius}` or `{kind = "capsule", half_height, radius}` (upright), swept from `origin`. Each returns `{id, distance, point, normal}` or nil; a shape that starts touching something hits it at distance 0. A bad shape table fails the call, and so does a bad query (a radius that isn't positive, a zero direction, a negative distance: `[PHYSICS_INVALID_QUERY]` in the message).
- `engine.burst{...}` throws drops and `engine.decal{...}` lays a mark ([below](#bursts-of-drops)).
- `engine.water_at(x, z)` and `engine.water_height(x, z)` are where water is, and `engine.apply_force(id, {x, y, z}, point)` pushes a dynamic body ([below](#water)). `id` is `nil` for the calling entity, and without `point` (world) it's at the body's middle.
- `engine.overlapping(id)` on an entity without a body, `engine.raycast` with no physics in the scene, and the like fail the call with the physics error's code in the message.

## Skeletal animation

One `Animator` poses every skinned mesh on its skeleton, sampled once a tick ([ADR-0087](docs/decisions/0087-one-animator-per-skeleton-and-clips-by-name.md)). Clips are by name, as `engine import` names them (the glTF animation's name, else `clip_<index>`), and the import writes the set:

```toml
[prefab.hiker.components.Animator]               # on the prefab: the placement's
skeleton = "<hash>"
clip = "idle"                                    # a key of `clips`; write another to switch
fade = 0.25                                      # seconds a switch crossfades over; 0 (default) cuts
[prefab.hiker.components.Animator.clips]
idle = "<hash>"  # 11.667 s
walk = "<hash>"  # 1.067 s
```

- Other fields: `playing`, `looping` (both true by default), `speed` (1), `time` (seconds into `clip`; write 0 with a new `clip` to start it from the top). `sampled` and `fading` are the system's, by name ([ADR-0061](docs/decisions/0061-an-animated-rat-rig-from-skin-weights-and-clip-crossfades.md)).
- **`PosedBy { animator = "<entity>" }`**: a skinned mesh posed by another entity's `Animator`, named as `inspect` names it. Every tick, after sampling, it takes that entity's `JointPalette` and `Transform`, so a character is one thing to move: move the animator's entity from a system before `"animation"` (a script's write reaches the followers the tick after).
- **In a prefab, `Animator` is a placement**, like `Sway`: on the prefab or an instance (`components.Animator = { clip = "walk" }`, field by field over the prefab's), the expansion puts it on the placement's first skinned entity and a `PosedBy` naming that entity on each other skinned one. A part override can't set it. The import's `--prefab` and kit layouts write it there; the entity layout writes it on the first skinned entity and `PosedBy` on the rest.
- **`sync = true`**: a change of `clip` starts the new clip at the old one's phase (time over length) instead of at `time`, so a walk's stride carries into the run. Not dumped when false.
- Failures: `SCENE_COMPONENT_ERROR` at load (empty `clips`, a `clip`, `sampled.clip` or `fading.clip` not in it, the message listing the names; a negative or non-finite `fade`, non-finite `speed` or `time`; unknown keys), `SCRIPT_COMPONENT_ERROR` for a script writing the same, `ANIMATION_UNKNOWN_CLIP` (`context.entity`) for a Rust system's write, `ANIMATION_UNKNOWN_ANIMATOR` (`context.entity`, the follower) for a `PosedBy` naming no `Animator` or a name two share, `SCENE_COMPONENT_CONFLICT` for a `PosedBy` with an `Animator`, `FootIk`, `RigidBody`, `Collider` or `CharacterSettings`, and `ASSET_NOT_FOUND` naming the entity for a clip or skeleton the store lacks (only the clip playing, and one fading, are read).
- **`FootIk`** (optional, on an entity with `Animator` and `Transform`; [ADR-0095](docs/decisions/0095-analytical-2-bone-foot-ik-on-terrain.md)): analytical 2-bone leg IK on terrain, run inside `animation` before writing `JointPalette` (so `PosedBy` followers inherit the lowered pelvis and upper body on the same tick). Fields: `pelvis` (joint index, ancestor of every hip), `legs` (`1..=8` entries of `{ hip, knee, ankle, toe? }` in root-first joint order), optional `body` (physics body entity name to exclude from ground probes; defaults to this entity if it has a body), `max_lift` (0.35 m), `max_drop` (0.35 m), `probe_up` (0.6 m), `probe_radius` (0.03 m), `max_foot_angle` (π/4 rad), `pelvis_smooth` (0.06 s), `air_fade` (0.15 s), and system-written `pelvis_offset`, `let_go` and `left`. A `ThirdPerson` writes `airborne` to its figure's: off the ground the legs go to the clip's own over `air_fade`, and back on landing ([ADR-0100](docs/decisions/0100-a-state-machine-as-data-speed-blends-and-clip-events.md)). Failures: `SCENE_COMPONENT_ERROR` / `SCRIPT_COMPONENT_ERROR` on bad fields, `SCENE_MISSING_COMPONENT` without `Animator` or `Transform`, `SCENE_COMPONENT_CONFLICT` with `PosedBy` or `Scatter`, `ANIMATION_INVALID_FOOT_IK` (`context.entity`) for out-of-range joints or invalid parent links, and `ANIMATION_UNKNOWN_BODY` (`context.entity`) for a `body` naming no unique physics body.

- **`Animator.layers`** ([ADR-0099](docs/decisions/0099-animation-layers-and-additive-clips.md)): clips laid over the animator's own, in order, before foot IK. Each is `{ clip, mode?, joint?, weight?, fade?, speed?, looping?, time?, pause? }`: `mode` `"replace"` (the default) or `"additive"` (what the clip has done since its first frame, added on), `joint` limits it to one joint and all below it by name, `weight` (0–1, 1 by default) eases over `fade` seconds, and `pause` rests a looping clip on its last frame that long between rounds. `shown`, `sampled` and `fading` are the system's. A layer never moves the figure over the ground. A bad one is `SCENE_COMPONENT_ERROR` (`SCRIPT_COMPONENT_ERROR`) or, from a Rust system, `ANIMATION_INVALID_LAYER`; a `joint` the skeleton lacks `ANIMATION_UNKNOWN_JOINT`, all with `context.entity`.
- **`AttachedTo { animator, joint, offset }`** ([ADR-0098](docs/decisions/0098-joint-names-and-attachment-to-a-joint.md)), on any entity with a `Transform`: `animation` places it at the animator's named joint, after foot IK, the same tick, times `offset` (a `Transform` in the joint's space, `{}` by default). In a prefab a part can leave out `animator` for the placement's own. The joints are the import's `joints`. Failures: `ANIMATION_UNKNOWN_JOINT` (`context.entity`, the attached one; the message lists the joints; also for a name two share, and a skeleton stored without names, to be imported again), `ANIMATION_UNKNOWN_ANIMATOR`, `SCENE_COMPONENT_ERROR` for an empty name or a bad offset, and `SCENE_COMPONENT_CONFLICT` with what else places an entity (`Animator`, `PosedBy`, `RigidBody`, `Collider`, `CharacterSettings`, `Terrain`, `Grounded`, `Scatter`, a controller's camera).

### State machines and clip events

A `StateMachine` beside an `Animator` chooses and mixes its clips from data ([ADR-0100](docs/decisions/0100-a-state-machine-as-data-speed-blends-and-clip-events.md)):

```toml
[entity.components.StateMachine]
state = "idle"                                   # where it starts, and is; written, it cuts there
parameters = { speed = 0.0, moving = false }     # what conditions and blends read (true is 1)
any = [{ to = "air", when = ["!grounded"], after = 0.15, fade = 0.2 }]   # from every other state
[entity.components.StateMachine.states.idle]
clip = "idle"                                    # a key of the Animator's clips
transitions = [{ to = "walk_start", when = ["moving", "speed > 0.1"], fade = 0.25 }]
[entity.components.StateMachine.states.walk_start]
clip = "walk_start"
looping = false                                  # a one-shot: holds its last frame, and has `ended`
transitions = [{ to = "move", when = ["ended"] }]
[entity.components.StateMachine.states.move]     # a blend instead of a clip
blend = { parameter = "speed", match_speed = [0.5, 1.25], rate = 4.0, clips = [
  { clip = "walk", at = 1.4 }, { clip = "run", at = 3.07 },
] }
```

- **A state** has a `clip` or a `blend`, and `looping` (true), `speed` (1), `start` (0–1, how far through it begins), `carry` (true: its clips' root motion moves the figure; false: the machine's `velocity`, `[x, z]` m/s, does), `steer` (what turns a `ThirdPerson`'s figure in it: `"free"`, the controller; `"hold"`, nothing; `"clip"`, the clip's own turn, scaled to end the right way) and `transitions`.
- **A blend** mixes the two clips either side of its parameter's value, each as far through as the other, so strides stay in step. `match_speed = [least, most]`, for a parameter that is a ground speed, plays them that many times faster or slower to cover the ground at it. `rate` is the most the mix follows the parameter by, in its units a second.
- **A transition** is taken when all of `when` have held for `after` seconds (0): at most one a tick, `any`'s first, in order. It crossfades over `fade` seconds (0 cuts); fades overlap without a jump. `enter` is where the new state begins: `"start"` (default), `"phase"` (as far through as the old one) or `"time"` (as many seconds in).
- **A condition** is `"name"`, `"!name"` or `"name > 1.5"` (`<`, `<=`, `>`, `>=`), of a parameter or of the state's own `ended`, `time` (seconds into its clip), `phase` (0–1) and `elapsed` (seconds since it was entered).
- `playing` (the states in the pose, oldest first: `state`, `phase`, `elapsed`, `fade`, `value`) and `held` are the system's. The `Animator`'s `clip`, `time` and `looping` then show what's mostly playing, its `fade` and `sync` aren't used, `playing = false` pauses and `speed` scales it all.
- A `ThirdPerson` writes the parameters `speed` (asked for, m/s), `vertical` (m/s up), `turn` (radians from its facing to where it's to go, or standing, to where the camera looks; positive left), `moving`, `running`, `blocked` and `grounded` to its figure's machine, and `velocity`. For anything else a script or a system writes them. In Rust: `machine.set("speed", 2.0)`, `set_flag("moving", true)`.
- **Clip events**: `Animator.events = { walk = [{ name = "foot_down_left", at = 0.3 }] }`, `at` a share of the clip (0–1), with or without a machine. The entity then carries `AnimationEvents { fired, recent }`: `fired` is what this tick passed, `[{ name, clip, weight }]`, for a system after `animation` the same tick and a script the next. Each pass fires once; a clip under a quarter of the pose doesn't fire, and the same name from another clip within 0.2 s is one moment, not two.
- Failures: `SCENE_COMPONENT_ERROR` at load (a `state` or `to` that isn't one, neither or both of `clip` and `blend`, an empty `when`, a malformed condition, a parameter named like the state's own, a blend's clips out of order, a range, an unknown key, `events` of a clip not in the set), `SCRIPT_COMPONENT_ERROR` for a script writing the same, `ANIMATION_INVALID_STATE_MACHINE` for one built in Rust, `ANIMATION_UNKNOWN_CLIP` (a state's clip isn't in the `Animator`'s set), `ANIMATION_UNKNOWN_PARAMETER` (nothing has set what a condition or blend reads; the message lists what's set), `CONTROLLER_TURN_CLIP` (`steer = "clip"` with a clip that doesn't turn, or `root_motion` not `"controller"`), all with `context.entity`; `SCENE_COMPONENT_CONFLICT` with a `Locomotion` or `Scatter`.

### Footsteps, and the ground underfoot

A `Footsteps` beside an `Animator` plays a one-shot for each foot coming down, where it is, of the ground it's on ([ADR-0101](docs/decisions/0101-the-ground-underfoot-read-on-the-cpu-and-footsteps-by-clip-event.md)). The system `footsteps` runs after `animation` and before `audio`:

```toml
[entity.components.Footsteps]
feet = { foot_down_left = "Bip01 L Toe0", foot_down_right = "Bip01 R Toe0" }   # clip event -> joint
surfaces = { leaves = ["<hash>", "<hash>"], stone = ["<hash>"] }               # by the terrain layers' `surface`
default = "stone"                                # off the terrain (0.3 m or more), or a surface not listed
pace = [0.5, 3.0]                                # m/s over the ground; [0, 3] by default
volume = [0.18, 0.5]                             # at the first pace and at the second; 1 by default
pitch = [0.96, 1.04]                             # playback speed, 0.25-4; 1 by default
vary = [0.15, 0.06]                              # how far volume and pitch stray, as shares, 0-0.5; 0 by default
landing = 1.5                                    # a landing's loudness over a step's; 0 (the default) is silent
[entity.components.AudioSpatial]                 # how far it carries; needs the scene's one Camera
```

- A surface's clips are picked at random (by the sim's seed), never one twice running. After 0.15 s or more in the air (`FootIk.airborne`), coming down is one sound between the feet, event `"landing"`, and steps within 0.15 s are part of it.
- `last` in the dump is the last step heard: `{tick, event, surface, clip, position, volume, pitch}`. `speed`, `was`, `airborne` and `landed` are the system's too.
- It reads the terrain's heightmap and masks and the skeleton from the store in every command; the clips only in `mix` and `play`.
- In Rust, `engine_physics::ground_at(world, resources, x, z)` is what the ground is at a point, for any system: `Some(Ground { entity, height, normal, weights, layer, surface })` of the highest terrain there, `None` off them all. `weights` is each layer's share, as drawn but for the layers' own relief. It fails as a terrain collider does (`PHYSICS_NO_ASSET_STORE`, `PHYSICS_INVALID_COLLIDER`, `ASSET_NOT_FOUND`). `SoundEvent.speed` is a one-shot's playback speed.
- Failures: `SCENE_COMPONENT_ERROR` at load (`SCRIPT_COMPONENT_ERROR` from a script; no `feet`, a surface without clips, a `default` that isn't one, a range, an unknown key), `ANIMATION_INVALID_FOOTSTEPS` for one built in Rust, `ANIMATION_UNKNOWN_JOINT` when a step names a joint the skeleton lacks, all with `context.entity`, and `SCENE_MISSING_COMPONENT` without an `Animator` and a `Transform`.

### Root motion

A clip's ground motion, its first root joint's x, z and turn about +Y since its start, is stored with it at import ([ADR-0088](docs/decisions/0088-root-motion-extracted-at-import-and-carried-by-the-body.md)). An `Animator` uses it with `root_motion`:

- `"off"` (the default): the clips as authored, the root walking away from the entity. Exactly as before.
- `"transform"`: each tick the motion moves the entity's `Transform` (in its rotation and scale) and turns it about +Y, and the pose stays over it.
- `"controller"`: the motion is left for a body's controller, which moves by it on the next tick, and the pose is drawn ahead of the entity by it until then, so the feet stay planted. A body gets it with **`MovedBy { animator = "<entity>" }`**, named like `PosedBy`'s: a `FirstPerson` or `ThirdPerson` capsule with one moves along the ground by that animator's motion instead of `velocity · dt`, through the same character physics (walls, steps, slopes; gravity and jumps as ever). `FirstPerson.velocity` is still the keys' ask, for a game to choose clips from; `ThirdPerson.velocity` is what got through, and its `Locomotion` chooses the clips itself ([below](#third-person)).

With `root_motion` on, the entity carries **`RootMotion { translation, turn, pivot? }`**, the motion of the tick just sampled (world metres; radians about up), in the dump; `translation / dt` is the clip's velocity. `pivot`, with `"controller"` and a `FootIk`, is where the planted foot is (world metres over the ground from the origin as moved): a `ThirdPerson` body steered off its clips' way turns about it, so the foot stays put ([ADR-0096](docs/decisions/0096-turning-on-the-spot-by-clips-and-about-the-planted-foot.md)). Crossfades blend the motion by the fade's weight, loops add a whole cycle per wrap, `speed` scales it, and writing `time` moves nothing. With no asset store nothing moves. In Rust, `engine_anim::clip_info(resources, animator, "walk")` gives a clip's `duration` and whole `root_motion` (`ground_speed()`), and `engine_anim::moved_by(world, body)` the motion a body moves by. `games/hiker/scenes/hiker.toml` drives starts, loops, stops and turns by them.

- Skeletons and clips are stored quantized and compressed ([ADR-0097](docs/decisions/0097-skeletons-and-clips-quantized-and-kept-across-reimports.md)): a rotation moves at most 0.0009°, a length at most 1/131,072 of its track's largest value (or 1/524,288 of the clip's, if that's more), a ground turn 2⁻¹⁷ rad; key times are exact, and a track that doesn't move is one key. Stored clips start `weftclp3`, skeletons `weftskl1`. Those stored before (`weftclp2`, and plain ones) still load as they were, one from before root motion without motion.
- Failures: `SCENE_COMPONENT_ERROR` (`SCRIPT_COMPONENT_ERROR` from a script) for a mode other than the three, `ANIMATION_NO_ROOT_MOTION` (`context.entity`) with `root_motion` on and a clip stored before it (import it again), `ANIMATION_UNKNOWN_ANIMATOR` (`context.entity`, the body) for a `MovedBy` naming no `Animator` or a name two share, `ANIMATION_ROOT_MOTION_MODE` (`context.entity`) for one whose `root_motion` isn't `"controller"`, `SCENE_MISSING_COMPONENT` for a `MovedBy` without a `FirstPerson` or `ThirdPerson`, and `ASSET_ENCODE_ERROR` for a motion track that isn't finite keys at non-decreasing times.

## Third person

The engine's third-person controller, gait choice (`Locomotion`, or a [`StateMachine`](#state-machines-and-clip-events) for more than it does) and orbit camera ([ADR-0090](docs/decisions/0090-a-third-person-controller-and-camera-beside-the-first-person-one.md)), with the systems `third_person` before `physics` and `third_person_camera` after it (and `animation` between, for a carried character):

```toml
[[entity]]
name = "player"
components.Transform = { position = [0.45, 1.66, 185.05] }
components.RigidBody = { body_type = "kinematic_position_based" }
components.Collider = { shape = { kind = "capsule", half_height = 0.6, radius = 0.3 } }
components.CharacterSettings = { step_height = 0.25 }
components.ThirdPerson = { walk_speed = 1.4, run_speed = 3.07,
                           model = "hiker/body", model_offset = [0.0, -0.915, 0.0] }
components.MovedBy = { animator = "hiker/body" }    # optional: carried by the clips (root motion)

[[entity]]
name = "camera"
components.Transform = {}
components.Camera = { target = [0.0, 0.0, -1.0] }   # placed every tick
components.ThirdPersonCamera = { distance = 3.6, shoulder = 0.5 }

# on the entity with the Animator (here the hiker prefab's body part):
# components.Locomotion = { walk_start = "walk_start", walk_stop = "walk_stop", walk_stop_in_step = 0.55 }
```

- **`CharacterSettings`** (optional, on any kinematic body; [ADR-0094](docs/decisions/0094-corner-safe-step-up-and-character-settings-on-the-body.md)): the body's own character-physics knobs, shared by `FirstPerson`, `ThirdPerson`, and any game system calling `PhysicsState::move_character`. Defaults: `step_height` 0 (off; 0.25 m is a tall stair riser), `min_step_width` 0.2 (metres, the narrowest tread it steps up onto: a step whose next riser is nearer its edge stops it as a wall does; a lone kerb or root has none, and is climbed however narrow; in the dump only when not 0.2; [ADR-0131](docs/decisions/0131-stairs-as-steep-as-people-build-and-terrain-rays-without-cracks.md)), `max_slope_climb` π/4, `min_slope_slide` π/4 (radians in `[0, π/2)`), `push` 0 (newtons: how hard it pushes a dynamic body it walks into, and no faster than it walks; 0 stops at it as at a wall. A collider weighs 1 kg a cubic metre, so 6 moves a crate). Fails with `SCENE_COMPONENT_ERROR` (`SCRIPT_COMPONENT_ERROR` from a script) on invalid fields, `SCENE_MISSING_COMPONENT` without `Transform`, `RigidBody` and `Collider`, `PHYSICS_BODY_NOT_KINEMATIC` on a non-kinematic body, or `PHYSICS_INVALID_CHARACTER` from Rust.
- **`ThirdPerson`** (on a kinematic capsule): WASD asks to go relative to the lowest-id `ThirdPersonCamera`'s yaw, Shift runs in any direction, Space jumps; it moves through the same character physics as `FirstPerson` (using the body's `CharacterSettings`, plus gravity). The facing (`facing`, radians about +Y, 0 toward −Z) turns toward where it's asked to go at `turn_rate` (9 rad/s), and takes the clip's own turn under `root_motion = "controller"`. Defaults: `walk_speed` 1.4, `run_speed` 3.5, `acceleration` 8, `deceleration` 12, `air_acceleration` 2, `jump_height` 0.4, `gravity` 9.81. With a `MovedBy` the clips carry it, and the speeds only set the loops' playback (make them the clips' own). Written by the system: `wish` (the steered ask), `velocity` (what got through, world x/z: zero against a wall), `vertical`, `grounded`, `jump_held`, `running`, `blocked` (the way is blocked head-on by something it can't climb, within 12 cm).
- **`model`**: an entity, named as `inspect` names it, placed every tick at the body plus `model_offset` (in the facing's frame) and turned to face its way, `model_forward` `"+z"` (the default, glTF's) or `"-z"`. Without one the body itself turns.
- **`Locomotion`** (on the entity with the `Animator` the body carries: its `model`, or the body): the clip names the gait is chosen from, each a key of the `Animator`'s `clips`: `idle`, `walk`, `run` (those names by default) and optional `walk_start`, `run_start`, `walk_stop`, `run_stop`. A start plays once from standing and hands over to its loop when it ends, a stop to the idle; walk ↔ run switch in step (`sync`); blocked head-on goes to the idle. `walk_stop_in_step`/`run_stop_in_step` (seconds) let a stop begin at the loop's own time when the loop is no further in, else it waits for the loop to come round. `fade` 0.25 s, `step_fade` 0.1 s (into a stop in step), `handover_fade` 0 (a start's or stop's end: cut). The loops play at the asked speed over the gait's (walk 0.5–1.25, run 0.7–1.25). `gait` is the system's.
- **Turning on the spot** ([ADR-0096](docs/decisions/0096-turning-on-the-spot-by-clips-and-about-the-planted-foot.md)): `Locomotion`'s optional `turn_left_90`, `turn_right_90`, `turn_left_180` and `turn_right_180` name clips whose root motion turns the figure (`root_motion = "controller"`). Standing, and facing more than `turn_threshold` (π/3) from where the camera looks (or, blocked, from where it's asked to go) for `turn_delay` (0.2 s), it plays one: a 180 from 135°, a 90 under it, either filling in for a missing other (a 180 alone from 90°). The clip's own turn, scaled 0–2 times, lands it facing where the camera looks by then; still off, it turns again. Walking off interrupts it. Without the clips, or without an asset store, a standing figure keeps its facing while the camera orbits. `turn_wait` is the system's.
- **`ThirdPersonCamera`** (on the `Camera`): `yaw`/`pitch` turn with the mouse (`mouse_sensitivity` radians a count) and the arrows (`turn_rate`, 100°/s), pitch clamped to `min_pitch`..`max_pitch` (−1.0..0.6, within ±1.5); each line of scroll away brings `distance` (3 m) in by `zoom_per_line` (15%), within `min_distance`..`max_distance` (1.5–8). After physics it sits `distance` behind a pivot `pivot` metres over the body's centre (0.65) and `shoulder` to its right (0.4), looking past it; a sphere of `radius` (0.2) swept from the pivot, skipping the body, pulls it in at once and lets it back out eased over `let_out` (0.3 s), and the zoom eases over `zoom_time` (0.12 s). Easing snaps within 10⁻⁴, so a still camera rests exactly. `zoomed` and `pulled_in` are the system's.
- A body placed up to 7 cm over walkable ground (either controller) stands from its first tick.
- Input is read in `third_person` only; batch commands have none, so nothing moves.
- Failures: `SCENE_COMPONENT_ERROR` at load (a non-finite value, a negative speed or acceleration, a non-positive `turn_rate`, a `turn_threshold` outside (0, π), a camera range out of order, an empty clip name, an unknown key), `SCENE_MISSING_COMPONENT` (above), `SCENE_COMPONENT_CONFLICT` for a `ThirdPerson` with a `FirstPerson` or a `ThirdPersonCamera` with a `FirstPersonCamera`, `CONTROLLER_UNKNOWN_MODEL` (`context.entity`) for a `model` naming no entity or the body itself, `ANIMATION_UNKNOWN_CLIP` (`context.entity`) for a `Locomotion` clip not in the `Animator`'s set, and `CONTROLLER_TURN_CLIP` (`context.entity`, the figure) for turn clips on an `Animator` whose `root_motion` isn't `"controller"`, or one that doesn't turn the way it's named.

`crates/engine-cli/tests/fixtures/scenes/third_person.toml` is a small working scene; `games/hiker/scenes/hiker.toml` a carried character and `games/sandbox/scenes/playground.toml` a body moved at its own speed.

### Respawning and teleporting

A `FirstPerson` or `ThirdPerson` is put somewhere else in one tick, at rest ([ADR-0128](docs/decisions/0128-a-body-put-somewhere-else-within-a-tick.md)):

```rust
use engine_controller::{teleport, Teleport};
teleport(args.world, args.resources, player, &Teleport::to(spawn).looking(yaw, pitch))?;   // radians, as FirstPerson's
```

- From any system, before or after the controller's and `physics`: the move it was making is dropped, nothing on the way is pushed, and it goes on from there on the next tick. Its `Transform`, children, model and camera are there at once. Don't write its `Transform` yourself.
- Without `.looking(..)` it looks as it did. `.keeping_velocity()` is for a portal.
- **From a script or a scene**, a component: `return { Teleport = { position = {30, 1, -4}, yaw = 1.5, pitch = 0.0, keep_velocity = false } }`, all but `position` optional. The controller's system takes it up as it next begins, and removes it.
- **Any other kinematic or dynamic body**: `physics.teleport(args.world, entity, position, Some(rotation))`, at rest too, and what's [`ChildOf`](#parents-and-children) it comes along. `None` keeps its rotation.
- Nothing checks that the place is free: ask `overlap_shape` first.
- Failures: `CONTROLLER_INVALID_TELEPORT` (not finite, or an entity with neither controller), `PHYSICS_UNKNOWN_BODY`, `PHYSICS_BODY_NOT_KINEMATIC` (a fixed body), `PHYSICS_INVALID_POSE`, all with `context.entity`; `SCENE_COMPONENT_ERROR` and `SCRIPT_COMPONENT_ERROR` for a bad component, `SCENE_MISSING_COMPONENT` without a controller.

## Levels of detail

A `MeshRef` can carry coarser stand-ins, drawn as it gets small on screen ([ADR-0068](docs/decisions/0068-mesh-lod-generated-at-import-and-chosen-by-screen-size.md)). `engine import --lod` writes it; by hand it is:

```toml
components.MeshRef = { mesh = { asset = "<hash>" }, lod = { center = [0, 9.4, 0], radius = 10.5, levels = [
  { below = 0.9, mesh = "<hash>", tangent = "<hash>" },
  { below = 0.2, mesh = "<hash>" },
  { below = 0.05 },                              # no mesh: draws nothing below this
] } }
```

The last level can instead be an impostor, the object baked from many directions onto one card (`{ below = 0.237, impostor = { color = "<hash>", normal = "<hash>", views = 8 } }`, [ADR-0069](docs/decisions/0069-impostors-baked-at-import-as-the-last-level.md)). Only `engine import --lod` makes its atlases. It's lit like a mesh (sun, shadows, ambient) with the `Material`'s roughness, but the material's textures and factors don't apply: what was imported is what's baked. It casts a shadow and isn't seen by light probes.

- A *screen size* is the share of the view's height the sphere (`center` in the mesh's space, moved by the `Transform`) covers: `radius / (distance * tan(fov/2))`. It doesn't depend on resolution. The mesh itself draws down to the first `below`, then each level down to the next.
- The camera's view crossfades two levels, dithered, from `below / 1.1` to `below * 1.1`. Shadow views switch outright at `below`, chosen from the camera, except that a sun cascade never casts a level finer than its texels resolve ([ADR-0076](docs/decisions/0076-sun-cascades-cast-what-they-resolve-and-what-can-be-seen.md)); light-probe captures choose from the probe. Nothing depends on earlier frames, so `render` is deterministic.
- The `Material`, `visible`, `casts_shadow` and `in_light_probes` apply to every level.
- **A skinned mesh** ([ADR-0102](docs/decisions/0102-skinned-levels-of-detail.md)): each level with a `mesh` has its own `skin = "<hash>"`, and every level is posed by the entity's one pose, crossfading and casting shadows like any other. Its sphere is the bind pose's, moved by the `Transform`. An impostor holds one pose, so it can't have one. `games/hiker/scenes/group.toml` is 96 hikers from 4 to 200 m.
- **Detail** ([ADR-0092](docs/decisions/0092-a-detail-setting-for-levels-of-detail-and-shadow-layers-kept-by-their-casters.md)): `render --detail` / `detail`, `play --detail`, and `RenderContext::set_detail(Detail)` in Rust, multiply every screen size the camera's view and its shadow views choose by, for mesh levels, impostors, terrain chunks and scatter cells alike: above 1 finer levels draw further out, below 1 coarser ones nearer (a 1.5 holds each level to 1.5 times the distance). `1`, the engine's default, is what the importer budgeted for, the same at any resolution; a game can set its own with `Game::with_detail` (the hiker's is 0.8, [above](#driving-a-game-not-just-the-engine)). `resolution` is the image's height over 1,080, so a 720p frame keeps the triangles per pixel a 1080p one does. A sun cascade still casts no level finer than its texels resolve, and light-probe captures choose as before. It's a setting of the renderer, not the scene: no scene key, nothing in the world dump. `render`'s JSON gives it as `detail` (a number, or `"resolution"`). Anything but a finite number above 0 or `resolution` is `RENDER_INVALID_DETAIL` (`context.detail`).
- Failures: `SCENE_COMPONENT_ERROR` at load (1–4 levels, each `below` positive and at most 0.8 of the one before, a positive `radius`, a finite `center`, no `tangent` without a `mesh`, an `impostor` only on the last level, without a `mesh`, with 2–16 `views`; on a skinned mesh, a level's `mesh` without a `skin`, or an `impostor`; a `skin` in a level of a mesh without one), and `RENDER_INVALID_MESH_LOD` (`context.entity`) for the same in a world built in Rust.

## Heightmap terrain

Ground can be a `Terrain`: a heightmap from the store, drawn in chunks with levels of detail and painted with blended ground layers, plus a `kind = "terrain"` collider that is the same surface ([ADR-0070](docs/decisions/0070-heightmap-terrain-with-blended-ground-layers.md)). `engine import --heightmap <file.png>` / `heightmap: true` stores the heights and writes a ready entity; the response adds `heightmap_hash` and `heightmap_samples: [width, depth]`. A 16-bit grayscale PNG is stored byte for byte; 8-bit gray (or color with equal channels) is widened to 16 bits; color fails (`ASSET_HEIGHTMAP_ERROR`), as does a side outside 2–8,193 samples. `--heightmap` with `--prefab`, `--kit` or `--lod` is `IMPORT_INVALID_OPTIONS`.

```toml
[[entity]]
name = "ground"
components.Transform = {}                       # places and turns it; scale must be 1
components.RigidBody = { body_type = "fixed" }
components.Collider = { shape = { kind = "terrain" } }
[entity.components.Terrain]
heightmap = "<hash>"
size = [320.0, 400.0]                           # metres along x and z, corner sample to corner sample, centred on the Transform
height_range = [-5.0, 54.0]                     # metres at sample 0 and at 65535
macro_variation = 0.35                          # 0-1, a slow brightness/warmth drift; 0.3 by default
layers = [                                      # bottom first, 1-8
  { texture = "<hash>", normal_texture = "<hash>", arm_texture = "<hash>", tile = 1.5 },
  { texture = "<hash>", normal_texture = "<hash>", arm_texture = "<hash>", tile = 2.0,
    mask = "<hash>", height_blend = 0.7, color = [0.85, 0.82, 0.78] },
]
```

- `surface` (optional, on any layer) names what it is underfoot, a name of the scene's own that [`Footsteps`](#footsteps-and-the-ground-underfoot) picks sounds by; an empty one is `SCENE_COMPONENT_ERROR`.
- The first layer covers everything and has no `mask`; every later one has one, a grayscale image stretched over the whole terrain (0 none, 1 all, row 0 toward −Z), laid over the layers below. `height_blend` (0–1, 0.5 by default) lets the higher surface show first along a mask's edge; a layer's height is its `height_texture`, else its ARM occlusion. `tile` is metres per repeat (2 by default); `color` tints, `roughness` and `normal_scale` multiply. Layer textures are resized to a common size of at most 1,024, masks to at most 4,096. Import masks and textures as ordinary images, or [compressed](#texture-compression) (`texture_use = "data"` for masks, ARM and height maps): the color, ARM and mask layers stay compressed on the GPU when every one of that kind is and has the same size; normals are always decoded.
- `casts_shadow`, `in_light_probes` and `visible` work as on `MeshRef`. A hidden terrain still collides.
- It's cut into 64 × 64-cell chunks, each with up to five levels chosen by screen-space error and crossfaded like mesh levels; skirts hide the cracks between levels. Every level splits its cells along the collider's diagonal, so the finest is exactly the collider. `render`'s `stats.terrain_chunks` counts the chunks, which also count in `drawables` and each pass's numbers like a mesh entity.
- The collider needs a `Terrain` on its entity, a `fixed` body, a scale of 1 and a zero offset (`PHYSICS_INVALID_COLLIDER`), and reads the heightmap from the assets dir every operation passes in (`--assets-dir`/`assets_dir`). A `Sim` built in Rust without an `AssetsDir` resource fails with `PHYSICS_NO_ASSET_STORE`. In Rust, `engine_assets::TerrainGrid::height_at`/`normal_at` read the same surface; a scene puts things on it with `Grounded` ([below](#things-on-the-ground)).
- Failures: `SCENE_COMPONENT_ERROR` at load (a non-positive `size`, an inverted `height_range`, 0 or more than 8 layers, a mask on the first layer or none on a later one, a value out of range, an unknown key), `SCENE_MISSING_COMPONENT` without a `Transform`, `RENDER_INVALID_TERRAIN` (`context.entity`: a scaled or non-finite `Transform`, or the same checks in a world built in Rust), `ASSET_NOT_FOUND`/`ASSET_HEIGHTMAP_ERROR` from physics and `RENDER_ASSET_ERROR` from `render` for a heightmap, mask or texture that can't be read, or a `Material` texture with more than the GPU's largest texture (8,192) on a side (`context.hash`, `width`, `height`, `max`). A heightmap of any size import takes draws: its normals take a texel per sample, and a side past the GPU's largest texture (an 8,193-sample one) is resampled to the most that fit.

## Things on the ground

A `Grounded` placement is settled on the scene's terrain when the scene loads, so it stands on the ground wherever the ground is ([ADR-0074](docs/decisions/0074-grounded-placements-settled-on-the-terrain-at-load.md)):

```toml
[prefab.fir]                                    # a prefab's Grounded is its placements' default
components.Grounded = { feet = [[0.5, 0.1, -0.5], [-0.5, -0.05, 0.4]], sink = 0.03 }
[[prefab.fir.part]]
name = "tree"
prefab = "fir_tree_01_a_LOD0"

[[entity]]
name = "fir"
prefab = "fir"
components.Transform = { position = [12.0, 0.0, -40.0], rotation = [0.0, 0.38, 0.0, 0.92] }   # y is replaced
components.Grounded = { sink = 0.05 }           # overrides the prefab's field by field
```

- `feet` are points in the placement's own space (its `Transform` scales and turns them): the underside that must reach the ground, a root plate, a log's length, a stump's rim. The origin by default; 1 to 64. Its height becomes the one at which every foot is at or below the ground and the one that would float most is `sink` metres below it (0 by default; negative lifts). x, z, turn and scale are kept.
- `align`, 0 (the default, upright) to 1, first tilts it toward the ground's normal, the mean under its feet: 1 lays a log along the slope.
- It's a placement, like `Transform`: a multi-part instance or a part placing a prefab can set it, and every entity that placement spawns moves together. A part override can't (`SCENE_PREFAB_INSTANCE_ERROR`).
- A foot is grounded on the highest `Terrain` under it, moved and turned with its `Transform`. Settling happens after loading and before the first tick, in every command and `play`, reading the heightmap from `--assets-dir`. It consumes `Grounded`: `inspect` shows the settled `Transform` only. A scene loaded in Rust with `engine_scene::load` settles with `engine_scene::settle_on_ground(&mut sim, path)` once its `AssetsDir` is in.
- The engine doesn't read meshes for this: the feet come from whoever writes the scene. The trail's generator takes them from the glTFs (`games/trail/assets-src/hillside.py`, `underside`).
- Failures: `SCENE_GROUND_NO_TERRAIN` (`context.entity`), `SCENE_GROUND_OFF_TERRAIN` (`context.entity`, `point`: the foot's x and z), `SCENE_GROUND_HEIGHTMAP_ERROR` (`context.terrain`, `hash`, `cause`), `SCENE_GROUND_NO_ASSET_STORE` (Rust, without an `AssetsDir`), `SCENE_COMPONENT_ERROR` at load (no feet or more than 64, a non-finite foot or `sink`, an `align` outside [0, 1], an unknown key), and `SCENE_MISSING_COMPONENT` without a `Transform`.

## Instanced scatter

One entity's mesh drawn at many placements that have no entities of their own, for foliage by the thousand ([ADR-0078](docs/decisions/0078-instanced-scatter-placements-without-entities-culled-by-cell.md)):

```toml
[[entity]]
name = "ferns"
components.Transform = {}                       # the mesh's pose inside each placement
components.MeshRef = { mesh = { asset = "<hash>" }, lod = { ... } }
components.Material = { ... }
components.Grounded = { feet = [[0.15, 0.0, 0.0], [-0.15, 0.0, 0.0]], sink = 0.02 }   # optional
components.Scatter = { cell = 64.0, placements = [
  [12.0, 0.0, -40.0],                           # [x, y, z]
  [13.5, 0.0, -41.2, 1.57],                     # [x, y, z, yaw]: radians about +Y, 0 by default
  [15.1, 0.0, -38.9, 4.71, 1.8],                # [x, y, z, yaw, scale]: uniform, 1 by default
] }
```

- Placement `p` draws the `MeshRef` and `Material` at `p · Transform`. It's an ordinary mesh at every placement: levels of detail and impostors chosen per placement, crossfades, shadows, haze and `visible`/`casts_shadow` as on one entity. It draws exactly what an entity at each placement would: the same pixels and the same `stats` counts.
- The placements are grouped into square cells `cell` metres on a side (64 by default, 1–10,000), on the world grid along x and z. Each cell is culled as one, then each of its placements by its own bounds and level, so a view costs CPU per cell, not per placement. A cell counts in `stats.drawables` and `stats.scatter_cells` once per level of detail.
- A scatter isn't seen by light probes (`in_light_probes` is ignored).
- With `Grounded` on the same entity, each placement is settled on the terrain at load ([above](#things-on-the-ground)): its feet are in the placement's space, and its height and (with `align`) tilt become the settled ones. The entity's own `Transform` isn't settled.
- In a prefab, `Scatter` is a placement, like `Transform` and `Grounded`: on an instance or on a part that places a prefab, it reaches every entity the placement spawns, so a multi-part module is scattered whole (one scatter per part). A part override can't set it.
- `inspect` and every world dump show a summary, not the rows: `{placements, cell, bounds: {min, max}, digest}`, `bounds` around the positions and `digest` a 64-bit FNV-1a (16 hex digits) of every placement's bits and the cell, so `engine test` diffs every placement. A script sees the summary; it can replace a scatter by returning one with `placements`, not edit it.
- Failures: `SCENE_COMPONENT_ERROR` at load (no placements or more than 1,000,000, a row that isn't 3–5 finite numbers, a scale that isn't positive, a `cell` out of range, an unknown key), `SCENE_MISSING_COMPONENT` without a `Transform` or `MeshRef`, `SCENE_COMPONENT_CONFLICT` (`context.entity`, `component`, `conflicts`) with a `RigidBody`, `Collider`, `CharacterSettings`, `Animator`, `FootIk`, `PosedBy`, `Camera`, `Light`, `LightProbe`, `ParticleEmitter`, `Decal`, `DropletBurst`, `FluidVolume`, `LiveWater`, `LiquidBox`, `Stream`, `Ribbon`, `Beam`, `Combustion`, `Buoyancy`, `AudioSource`, `AudioSpatial`, `Text`, `HudQuad`, `ViewModel`, `Terrain`, `FirstPerson`, `FirstPersonCamera`, `ThirdPerson` or `ThirdPersonCamera`, which would act once at the entity rather than at every placement; `SCENE_GROUND_OFF_TERRAIN` with `context.placement`, the row's index; and at render `RENDER_INVALID_SCATTER` (`context.entity`: a scatter built in Rust that fails the same checks, or a skinned mesh) and `RENDER_TOO_MANY_INSTANCES` (`context.instances`, `max`: drawables and placements past 16,777,216). A game declares its own components' conflicts with `ComponentRegistry::exclude("Scatter", &["Door"])`.

## Distance haze

Aerial perspective: far surfaces fade toward the sky's own color, less higher up ([ADR-0071](docs/decisions/0071-distance-haze-as-analytic-height-fog-per-fragment.md)). It's part of the environment, off by default:

```toml
[environment.haze]
density = 0.0008          # extinction per metre at base_height; 0 (the default) is off
height_falloff = 0.015    # it's 1/e as dense every 1/height_falloff metres up; 0 (the default) is uniform
base_height = 0.0         # world metres
start_distance = 20.0     # the first metres of every view ray are clear; 0 by default
color = "sky"             # the default: the sky in the view direction, blurred; or a linear radiance [r, g, b]
sun_scatter = 0.2         # 0 (the default) to 1: the shadow-casting sun's light scattered toward the eye
sun_anisotropy = 0.7      # its Henyey-Greenstein lobe, strictly between -1 and 1
```

- The transmittance to a surface `d` metres away over level ground is `exp(−density · (d − start_distance))`: 0.002 fades half at ~350 m. With a falloff it's integrated exactly along the ray.
- It applies to every mesh (opaque, cutout, see-through, skinned), impostors and terrain, per fragment, before bloom and the tone map. Additive particles are dimmed by it and add nothing; blended ones take it like a surface. The sky, shadow maps and light probes aren't hazed.
- The world dump's `environment.haze` always has all seven keys, and a system can write it (a day cycle thinning the haze), like the rest of `[environment]`.
- With `density = 0` a frame is byte-identical to one rendered before haze existed. With it on, the main pass costs ~0.3–0.9 ms more at 1280×720 on the trail.
- Failures: `SCENE_PARSE_ERROR` at load for an unknown key or a `color` that isn't `"sky"` or three numbers; `RENDER_INVALID_ENVIRONMENT` at render (the message names `haze.<field>`) for a negative or non-finite value, a non-finite `base_height`, or `sun_anisotropy` outside (−1, 1).

## Ambient occlusion

The environment's light darkened where things on screen hide the sky from each other: under a shoe, in a fold, where a trunk meets the ground ([ADR-0105](docs/decisions/0105-screen-space-ambient-occlusion.md)). It's part of the environment, off by default:

```toml
[environment.ambient_occlusion]
strength = 1.0            # 0 (the default) is off; 1 is as measured, up to 4 darker: the power the share of sky seen is raised to
radius = 0.5              # metres within which a surface hides the sky, 0.01-10; 0.5 by default
quality = "medium"        # "low", "medium" (the default) or "high": 8, 18 or 48 depth samples a pixel
```

- It darkens only the environment's light (the map's or the gradient's, light probes', the ground's; diffuse and reflected). The sun, lamps and emission are never touched, and it multiplies a material's `occlusion_texture`.
- It works on everything the main pass draws, from the depth of what's on screen: what's out of view or behind something hides nothing. Light probes are captured without it, and the sky, see-through surfaces and particles aren't darkened (what's seen through them is).
- Nothing is random or kept between frames, so `render` is as deterministic with it as without.
- With `strength = 0` a frame is byte-identical to one rendered before it existed. On the hiker at 1280×720 on an RTX 5000, medium adds 0.8 ms of GPU to the frame (0.7 low, 1.2 high); `stats.timing.gpu_ms.ambient_occlusion` is its own passes.
- The world dump's `environment.ambient_occlusion` always has all three keys, and a system can write it.
- Failures: `SCENE_PARSE_ERROR` at load for an unknown key or `quality`; `RENDER_INVALID_ENVIRONMENT` at render (the message names `ambient_occlusion.<field>`) for a `strength` outside 0–4 or a `radius` outside 0.01–10, even with it off.

## See-through surfaces

A `Material` with `alpha_mode = "blend"` is drawn back to front over the finished opaque scene, after ambient occlusion and before bloom ([ADR-0107](docs/decisions/0107-see-through-surfaces-in-their-own-sorted-pass.md)). On its own that's tinted film: its whole shaded color times alpha, over what's behind. These make it glass or water:

```toml
components.MeshRef = { mesh = "cube", casts_shadow = false }   # it casts an opaque surface's shadow otherwise
components.Material = { color = [1.0, 1.0, 1.0], roughness = 0.03, alpha_mode = "blend",
  transmission = 1.0,                    # 0 (default) to 1: how much of its body is clear, showing the scene bent behind it
  ior = 1.33,                            # 1-3: how much it reflects and bends; 1.5 (glass) by default, 1.33 is water
  refraction = 1.0,                      # 0-1: how much of that bending to show; 1 by default
  thickness = 0.0,                       # metres through it (a pane, a ball); 0 (default): it ends at the opaque surface behind, as water does
  absorption_color = [0.25, 0.7, 0.8],   # what's left of white light after absorption_distance; white (default) absorbs nothing
  absorption_distance = 0.8 }            # metres; 1 by default
```

- `alpha` (times the texture's) is how much of what's behind is covered at all; `transmission` is how much of the covered part is glass rather than paint. Clear glass has `alpha = 1`. `color` tints what's seen through it once, whatever its depth; absorption deepens with the metres.
- It reflects the environment, light probes and lights like any surface, more at a slant. `roughness` blurs reflections, not what's seen through it.
- Things are sorted by their centers: split a big surface that surrounds or crosses another. Clear surfaces show in each other. A surface in front never leaks into the bent view, and what's off screen can't be seen in it.
- `double_sided` draws back faces, then front ones.
- Light probes capture a `"blend"` surface over black, and one with `transmission` not at all.
- In `stats` its meshes count in `main`. A frame with nothing see-through in view is byte-identical to one rendered before the pass existed, and pays nothing.
- The six fields are in a dump only when they aren't at their defaults. In glTF, `KHR_materials_transmission` and its kin aren't imported: set the fields in the scene.
- Failures: `RENDER_INVALID_MATERIAL` (`context.entity`; the message names the field) for a `transmission` or `refraction` outside 0–1, an `ior` outside 1–3, a negative `thickness`, an `absorption_color` outside 0–1, an `absorption_distance` that isn't positive, anything non-finite, or any of the six set on a material that isn't `"blend"`.

`crates/engine-cli/tests/fixtures/scenes/render_see_through.toml` shows all of it: panes, balls, a pool, smoke.

## View models

A `ViewModel` is a mesh held up to the camera, a weapon or arms, that no wall cuts into ([ADR-0122](docs/decisions/0122-view-models-in-the-cameras-space-over-the-finished-world.md)):

```toml
[[entity]]
name = "camera"
components.Transform = { position = [0.0, 1.6, 0.0] }
components.Camera = { target = [0.0, 1.6, -1.0], fov_y_degrees = 75.0,
  view_model_fov_y_degrees = 55.0 }      # view models'; the camera's own if left out

[[entity]]
name = "rifle"
components.Transform = { position = [0.14, -0.15, -0.5] }   # in the camera's space: +x right, +y up, -z ahead
components.MeshRef = { mesh = { asset = "<hash>" } }
components.Material = { color = [0.1, 0.1, 0.1] }
components.ViewModel = {}
```

- It goes with the camera by itself. Move its `Transform` for sway, recoil and aiming, and `MeshRef.visible` to put it away.
- It's drawn over the whole world, see-through things too, with the scene's lights, shadows, environment and probes on it where it is. It casts no shadow, and ambient occlusion, light probes and decals don't see it. Keep it at least 1 cm away.
- Skinned meshes work, with an `Animator` and `PosedBy`. Otherwise make the others [`ChildOf`](#parents-and-children) one, and move that. Levels of detail aren't used.
- **A muzzle flash or tracer** goes where the muzzle is seen, which with two fields of view isn't where it is: `camera.view_model_point(camera_position, muzzle)` in Rust gives the world point, `muzzle` in the camera's space, and `camera.view_rotation(camera_position)` the way the camera is turned. For a flash of burning gas see [muzzle flashes](#muzzle-flashes-and-explosions).
- `render --camera` from a position leaves it out; the scene's own camera, or one by name, has it. In `stats` it counts in `main`.
- Failures: `SCENE_COMPONENT_ERROR` for a key in it (it has none), `SCENE_MISSING_COMPONENT`, `SCENE_COMPONENT_CONFLICT` with what acts at a place in the world (`RigidBody`, `Collider`, `CharacterSettings`, `Buoyancy`, `FirstPerson`, `ThirdPerson`, `FootIk`, `Footsteps`, `Camera`, `Light`, `LightProbe`, `ParticleEmitter`, `Decal`, `DropletBurst`, `FluidVolume`, `LiquidBox`, `Stream`, `Ribbon`, `Beam`, `Combustion`, `AudioSpatial`, `Terrain`, `Grounded`, `Scatter`, `Sway`); at render `RENDER_INVALID_VIEW_MODEL` (`context.entity`) for an `alpha_mode = "blend"` material, or a `Scatter` or `Sway` added in Rust, and `RENDER_INVALID_CAMERA` for a `view_model_fov_y_degrees` outside (0, 180).

## HUD

`Text` and `HudQuad` are drawn on the finished picture, in pixels, and need no `Transform` ([ADR-0123](docs/decisions/0123-hud-anchors-flat-quads-and-the-viewports-size.md)):

```toml
components.Text = { content = "24 / 90", anchor = "bottom_right", x = -24, y = -20,
  size = 32,                             # pixels tall; 24 by default
  color = [1.0, 1.0, 1.0] }              # linear; also font = "<hash>"

components.HudQuad = { width = 200, height = 16, anchor = "bottom_left", x = 24, y = -24,
  color = [0.8, 0.1, 0.1],               # linear, 0-1; white by default
  alpha = 1.0,                           # 0-1
  layer = 0 }                            # higher is over lower; in one layer, later entities are over earlier
```

- **`anchor`**: `"top_left"` (the default), `"top_center"`, `"top_right"`, `"center_left"`, `"center"`, `"center_right"`, `"bottom_left"`, `"bottom_center"`, `"bottom_right"`. That point of the element goes on that point of the screen, at any size. `x` and `y` (0 by default) then move it right and down, so in from the right or the bottom is negative. Each line of a text is aligned by it too.
- Every text is over every quad.
- **Any character** the font has is drawn: `—`, `…`, `•`, `×`, `°`, curly quotes, accents ([ADR-0129](docs/decisions/0129-a-runs-frames-in-one-render-and-text-beyond-ascii.md)). One it lacks is the engine's own font's, and one neither has is a box. There's no shaping: no ligatures, right-to-left or combining accents.
- **The size**, for a system that lays things out itself: `args.resources.required::<engine_core::ViewportSize>()` is `{ width, height }` in pixels: the window in `play`, kept as it's resized, and the image in `render`. `run`, `test`, `inspect`, `replay` and `mix` draw nothing and have the game's default render size (256×256, or `Game::with_resolution`'s), so a dump of what a system computes from it can differ from a `render` at another size. `anchor.place(viewport, size, offset)` is an element's top left corner.
- Failures: `SCENE_COMPONENT_ERROR` at load (a negative or missing size, a color or alpha outside 0–1, an unknown anchor or key), and `RENDER_INVALID_HUD_QUAD` (`context.entity`) for one built in Rust.

## Particles

A `ParticleEmitter` on an entity with a `Transform` draws camera-facing billboards, a pure function of its fields, `seed` and `age` ([ADR-0039](docs/decisions/0039-additive-particles-as-a-function-of-age.md)); the `particles` system advances `age`, and `emitting` switches it. By default they add light: fire, sparks. For smoke, dust and mist ([ADR-0108](docs/decisions/0108-blended-soft-and-lit-particles.md)):

```toml
components.ParticleEmitter = { rate = 9.0, lifetime = 5.0, shape = "disc", radius = 0.12, velocity = [0.0, 0.75, 0.0],
  size_start = 0.35, size_end = 1.7, color_start = [0.3, 0.3, 0.3], color_end = [0.55, 0.55, 0.55],
  blend = "alpha",         # over what's behind, sorted with every see-through thing; "additive" by default
  opacity_start = 0.3,     # 0-1, at birth and at death; 1 by default. An additive particle's light is multiplied by it
  opacity_end = 0.0,
  fade_in = 0.15,          # the share of its life it takes to appear; 0 by default
  soft_distance = 0.4,     # metres over which it fades toward the surface behind it, or the camera; 0 (default) cuts it off
  lit = true }             # color_* is what it reflects of the sun (shadowed), lights, sky and probes; false by default: what it gives off
```

- `lit` and `soft_distance` work on additive ones too. An emitter with none of these draws exactly as before.
- **`space = "world"`** ([ADR-0126](docs/decisions/0126-particles-that-stay-where-theyre-born-and-bursts.md)) leaves each particle where the emitter was when it was born: a rocket's smoke, dust behind feet. `"local"`, the default, carries them all along. List `particles` after what moves the emitter. The dump's `EmitterTrack`, `{points, digest}`, is the system's.
- **A one-shot**: `{ rate = 0.0, burst = 40, lifetime = 0.3, despawn = true, ... }` has 40 born at once as it begins, and its entity goes with the last of them. `burst` can go with a `rate` too. Without `despawn` it rests when it's over; `emitter.restart()` in Rust, or writing `age = 0`, fires it again, ending what was alive. In Rust, `ParticleEmitter::one_shot(40, 0.3)` and `is_finished()`. A prefab of one, listed in [`spawnable`](#spawning-prefabs-while-the-game-runs), is a muzzle flash or a hit.
- `despawn` with a `rate` takes the entity away once it's switched off (`emitting = false`) and the last particle has died.
- Smoke casts no shadow, and light probes don't see it.
- Failures: `RENDER_INVALID_PARTICLE_EMITTER` (`context.entity`; the message names the field) for an opacity or `fade_in` outside 0–1 or a negative `soft_distance`, `SCENE_COMPONENT_ERROR` at load for an unknown `blend` or key, and `RENDER_TOO_MANY_PARTICLES` past 65,536 alive.

## Fire, smoke and blasts

A `Combustion` is a box of burning gas, solved on the GPU: a candle, a campfire, a muzzle flash or an explosion, by its `fuel` and `sources` ([ADR-0130](docs/decisions/0130-combustion-one-gas-solver-for-every-fire.md)). The system `combustion` keeps its time, and without it nothing burns: list it after `physics` and after what moves, aims and fires them.

```toml
components.Transform = { position = [0.0, 0.1, 0.0] }     # the middle of its bottom; what burns stays behind when it moves
[entity.components.Combustion]
fuel = "wood"                        # or "wax", "petrol", "gas", "propellant", "explosive"
with = { smoke = 0.5 }               # the fuel's own numbers, changed for this one; none by default
size = [1.5, 3.0, 1.5]               # metres along x, y and z
cells = 64                           # along the longest of them, 32-192: cost goes with its cube
anchor = [0.5, 0.0, 0.5]             # where in the box the Transform is, 0-1 along each side
ahead = 0.0                          # metres the box is moved on the way it's aimed: room for a jet
aim = [0.0, 0.0, 0.0, 1.0]           # turns sources, light and `ahead`, after the Transform's rotation; the box stays along the world's axes
sources = [{ at = [0.0, 0.1, 0.0],   # metres from the Transform; also to = [..], the other end of a line
  radius = 0.2, fuel = 1.0, temperature = 1100.0, smoke = 0.0,   # kelvin
  velocity = [0.0, 0.0, 0.0], blast = 0.0,   # m/s, and m/s outward
  uneven = 0.5,                      # 0-1
  start = 0.0, duration = 0.01,      # seconds from when it's lit or fired; without a duration it goes on for good
  every = 0.1, count = 3 }]          # again and again
triggered = false                    # true: waits to be fired
linger = 6.0                         # seconds its gas takes to thin away once its sources are over; by default its fuel's (below)
despawn = false                      # true: takes its entity with it when it has burnt out
solids = true                        # fixed colliders are solid to it
over_view_models = false             # true: a held gun's flash (below)
debris = { count = 14, speed = [9.0, 20.0], radius = 0.16, life = 1.5 }   # burning bits thrown out; none by default, at most 20
sparks = { count = 160, speed = 1.2, life = 2.2, size = 0.006, burst = false }   # none by default
light = { at = [0.0, 0.7, 0.0], range = 14.0, shadows = true, gain = 1.0 }       # what it casts on the scene; none by default
floor = true                         # false: open below
wind = [0.0, 0.0]                    # m/s along x and z; gusts (0.5) is how much of it comes and goes
start = 0.0                          # seconds into the sim it's lit at
rate = 1.0                           # under 1 is slow motion
substeps = 1                         # 1-16: more for what's fast
iterations = 16                      # 2-100, of its pressure
detail = 0.5                         # 0-1: folds finer than a cell, only drawn; 0 for a candle
brightness = 1.0
```

- **It's only drawn**: nothing is burnt or pushed by it. The dump has its fields and the system's `CombustionTrack`, `{awake, shots, solids, digest}`. A `render` at a tick steps every tick since it was lit, 3,600 at most.
- **Firing**: `combustion.fire()` in Rust, or `return { Combustion = { fire = true } }` from a script (taken up the tick after), starts the sources that have a `duration` again. What's still in the box stays, so a burst's smoke builds up. Firing one that isn't `triggered` does the same.
- **Sleep**: once its sources are over and `linger` has passed, it costs the GPU nothing until it's fired again. `linger` is 0.6 s for wax, 2 for gas and propellant, 6 for wood, 9 for petrol and 12 for explosive. A source without a `duration` keeps it awake for good: to put a fire out, give its sources one.
- **What's solid**: `fixed` colliders, terrain and meshes included, but no sensor and nothing with `filter = 0`. Each is at least a cell thick. Gas and sparks go round them; a door that's taken away is open in the next tick. What a source itself is inside of doesn't count, and nothing that moves does.
- At most 32 are awake at once. Asleep, any number.
- `stats.timing.gpu_ms` has `combustion_sim`, `combustion_light` and `combustion_draw` in a frame with one awake. `render --frames N` steps a tick again for each frame only with `--moving`: measure with that.
- Failures: `SCENE_COMPONENT_ERROR` at load (a range, an unknown key or fuel, an `aim` that isn't a unit quaternion) and `SCRIPT_COMPONENT_ERROR` from a script, `SCENE_MISSING_COMPONENT` without a `Transform`, `SCENE_COMPONENT_CONFLICT` with a `ViewModel` or `Scatter`; `COMBUSTION_INVALID` from the system and `RENDER_INVALID_COMBUSTION` at render for a bad one from Rust, or a 33rd awake, all with `context.entity`.

### Muzzle flashes and explosions

In Rust, by name:

| | |
|---|---|
| `MuzzleFlash::CARBINE` | an M4A1: a jet and a small star |
| `MuzzleFlash::BRAKED_RIFLE` | an AK-74: as much to its sides as ahead |
| `MuzzleFlash::SHOTGUN` | a Benelli M4: long, wide and smoky |
| `MuzzleFlash::PISTOL` | a Glock 19: short and round |
| `MuzzleFlash::DRONE_GUN` | a drone's: a star of four |
| `Combustion::explosion(radius)` | a fireball about `radius` metres from its middle, lit as it's spawned, with `despawn`; 2 is a drone's, 4 a car's |

```rust
let blast = Combustion::explosion(2.0);
args.world.spawn((Transform { position: at, ..Default::default() }, blast));

// A held gun: one flash entity, kept as long as the gun.
let mut flash = MuzzleFlash::CARBINE.combustion();
flash.over_view_models = true;
args.world.spawn((Transform::default(), flash));
// Every tick, before `combustion`:
transform.position = camera.view_model_point(eye, muzzle);   // the barrel's tip, in the camera's space
flash.aim = camera.view_rotation(eye) * gun.rotation;        // gun: the view model's Transform
if shot { flash.fire(); }
```

- **`over_view_models`** draws it after the [view models](#view-models), hidden by them and by no wall near the muzzle. Leave it off for everyone else's guns. It's another entity than the gun's: a `ViewModel` can't have a `Combustion`.
- -z is ahead. On a drone make the flash a [`ChildOf`](#parents-and-children) of its gun, whose rotation turns it, or use `flash.aim_along(direction)`.
- A `MuzzleFlash`'s fields (`size`, `jet`, `bore`, `ports`, `side`, `lasts`, `burns`, `smoke`, `brightness`, `gain`, `range`) make other guns: `MuzzleFlash { smoke: 2.0, ..MuzzleFlash::CARBINE }`.
- **Cost** on a Quadro RTX 5000: a flash awake takes 2.6 to 2.8 ms of GPU to step, whatever the picture's size, and up to 0.7 to draw at 960×540; an `explosion(2.0)` 2.4 to 2.7 and up to 0.9. A flash is awake about 1.8 s after a shot. Lower `substeps` and `cells` for guns far away.

`games/campsite/scenes/combustion` has one of each, a held carbine on full auto (`carbine.toml`) and a blast between a wall and a roof (`cover.toml`): `cargo run --release -p campsite -- play games/campsite/scenes/combustion/carbine.toml`.

## Fluids

A fluid is a named profile that everything made of it uses ([ADR-0110](docs/decisions/0110-fluid-profiles-and-drops-traced-once.md)). `water`, `blood`, `oil` and `mud` are built in; a scene changes one or adds its own in a table, whose fields lie over the built-in `like` names (or the one of the same name, else `water`):

```toml
[fluid.paint]
like = "blood"
color = [0.0, 0.3, 0.05]
dry_time = 20.0
```

| Fields | |
|---|---|
| `ior` (1–3), `absorption_color`, `absorption_distance` | as a [see-through](#see-through-surfaces) `Material`'s |
| `color`, `opacity` | what it scatters itself, and how much a film of it hides |
| `drop_opacity`, `foam` | how much a drop in the air hides, and how white with air it is |
| `wet_roughness`, `wet_darken`, `wet_smoothing`, `bead` | a wet surface: its gloss, how much darker it's soaked, how far its bumps are levelled, how round the film's edge is |
| `dry_color`, `dry_alpha`, `dry_roughness`, `dry_time` | what's left when dry (`dry_alpha = 0`: nothing), and after how many seconds (0: never dries) |
| `viscosity`, `density`, `surface_tension`, `drag`, `decal_scale` | Pa·s, kg/m³, N/m, 1/s, and a factor on its marks' size |

- Colors are linear, 0–1; shares are 0–1. The dump's `fluids` has every profile the scene defined, whole, and isn't there when it defines none.
- Failures: `SCENE_INVALID_FLUID` (`context.fluid`; the message names the field) for a value out of range, an unknown key or a `like` that isn't built in, and `SCENE_UNKNOWN_FLUID` (`context.entity`, `fluid`, `available`) for a `Decal`, `DropletBurst`, `FluidVolume`, `Stream` or `LiquidBox` naming none.

### Decals and wet surfaces

A `Decal` wets what's in its box before it's lit: darker, glossier, tinted, then drying from its edge in ([ADR-0109](docs/decisions/0109-lights-and-decals-in-one-set-of-clusters.md)):

```toml
[[entity]]
name = "puddle"
components.Transform = { position = [2.0, 0.0, -1.0] }   # y points out of the surface: no rotation is on a floor
components.Decal = { fluid = "water", size = [1.4, 0.9],   # metres along its x and z
  depth = 0.2,                       # metres of its box along y, half each side of the Transform
  shape = "blob",                    # or "box": the whole of `size`, for a wet shore or a soaked strip
  softness = 0.15,                   # how wide its edge fades, a share of its half size
  irregularity = 0.35,               # how ragged its outline is, `seed`'s own way (0)
  film = 0.001,                      # metres deep in the middle: how much it tints
  angle_fade_degrees = [50, 75],     # fades on faces turned this far from facing it
  strength = 1.0, dry_rate = 0.0 }   # 1 by default; 0 stays wet
```

- It marks static opaque and cutout meshes, scatters and terrain. Skinned meshes, impostors, see-through surfaces and light probes take none, nor does a mesh with `MeshRef.receives_decals = false` (true by default, in the dump only when false). It stays where its `Transform` is, whatever moves under it.
- `age` (seconds since wet) is advanced by the system `fluids`; without it a decal doesn't dry. `despawn = true` despawns the entity once it has dried clear.
- Later entities lie over earlier ones. Lights and decals cost only where they reach. In Rust, `RenderContext::set_clustering(false)` loops over all of them instead, for comparing, and `set_fluids` gives a context the profiles.
- Failures: `SCENE_COMPONENT_ERROR` at load (a `size` or `depth` that isn't positive, a share outside 0–1, angles that don't rise within 0–90, an unknown key), `SCENE_MISSING_COMPONENT` without a `Transform`; from a system's write, `FLUID_UNKNOWN_PROFILE` and `FLUID_INVALID_DECAL` in the `fluids` system, or `RENDER_UNKNOWN_FLUID` and `RENDER_INVALID_DECAL` at render, all with `context.entity`; and `RENDER_TOO_MANY_DECALS` past 4,096, landed drops included.

### Bursts of drops

A `DropletBurst` throws drops once. On the tick it fires, the system `fluids` follows each one's arc through the physics world to what it will hit; from then on the picture is a function of the tick ([ADR-0110](docs/decisions/0110-fluid-profiles-and-drops-traced-once.md)):

```toml
components.Transform = { position = [0.0, 1.2, 0.5] }
components.DropletBurst = { fluid = "blood", count = 200,   # 64 by default, 1-1024
  direction = [0.0, 0.2, -1.0],      # in the Transform's space; up by default
  speed = 4.0, speed_jitter = 0.4,   # m/s, and how far each strays, as a share
  spread_degrees = 25.0,             # the cone's half angle, 0-180
  radius = 0.02,                     # metres around the Transform they start in
  size = [0.003, 0.012],             # drops' widths, metres; most are small
  lifetime = 3.0,                    # seconds one that hits nothing flies, at most 20
  delay = 0.0, decal_scale = 1.0, dry_rate = 1.0 }   # also seed (the sim's by default) and despawn (false)

[[system]]
name = "physics"
[[system]]
name = "fluids"
```

- A drop that lands on a `fixed` body is a wet mark there from that tick, larger the faster it came and drawn out along its way at a slant. On anything that moves, or after `lifetime`, it's gone. What moves into its way after it was thrown isn't hit. It leaves its own entity's body without hitting it.
- The dump's `thrown` is the system's, once fired: `{tick, age, airborne, marks, gone, digest}`, `digest` covering every drop, so `engine test` diffs them all. Without the `fluids` system a burst never fires.
- **Lua**: `engine.burst{fluid = "water", position = {x, y, z}, direction = {0, 0, -1}, speed = 5, spread_degrees = 15, count = 40}` (the component's fields, and `position` in the world; the drops don't hit the calling entity's body) and `engine.decal{fluid = "oil", position = {x, y, z}, normal = {0, 1, 0}, size = 0.6, turn = 1.0}` (`size` a number or `{x, z}`, `normal` up by default, `turn` radians about it). They appear on the next tick, and despawn once dried clear unless `despawn = false`; past 3,072 marks of entities that despawn, the oldest go. A bad call is `SCRIPT_RUNTIME_ERROR` naming the call and the field, as is either in a scene without the `fluids` system. In Rust, push to the `FluidEventQueue` resource.
- A drop that falls into [water](#water) is gone there.
- Failures: `SCENE_COMPONENT_ERROR` at load (a range, an unknown key), `SCENE_MISSING_COMPONENT` without a `Transform`, and while running `FLUID_NO_PHYSICS`, `FLUID_UNKNOWN_PROFILE` and `FLUID_INVALID_BURST`, all with `context.entity`.

`crates/engine-cli/tests/fixtures/scenes/spatter.toml` throws one burst as blood and as water against a wall and floor (`render --ticks 14`, `60`, `1400`); `splash.toml` does it from Lua.

### Water

A `FluidVolume` is a lake, pool or tank: a level box of a [fluid](#fluids), with waves, reflections and a view from under it ([ADR-0111](docs/decisions/0111-a-lakes-surface-drawn-from-the-waves-bodies-float-on.md)):

```toml
[[entity]]
name = "lake"
components.Transform = { position = [0.0, 0.0, 0.0] }     # the middle of its surface; no rotation or scale
[entity.components.FluidVolume]
fluid = "water"                      # the default
size = [90.0, 7.0, 74.0]             # metres along x, down, and along z: let the ground hide its sides
waves = { height = 0.1,              # trough to crest of the larger ones; 0 is flat, at most a tenth of `length`
  length = 5.0, direction = [1.0, 0.0], spread_degrees = 50.0,
  chop = 0.5 }                       # 0-1: how rough between them; only drawn
ripples = { strength = 1.0,          # 0 for none
  size = 16.0, cells = 128,          # a square this many metres and cells (16-512) across
  speed = 2.2, damping = 0.5 }       # also follow = "<entity>"; the camera by default
turbidity = 0.12                     # how much a metre scatters of the fluid's `color`: how cloudy it is
shore_foam = 0.12                    # foam where it's shallower than this, metres; times the fluid's `foam`
crest_foam = 0.3                     # 0-1
current = [0.0, 0.0]                 # m/s along x and z that it all goes, at most 10 each
reflections = 1.0                    # 0-1: what's on screen, over the sky and light probes
caustics = 0.8                       # 0-1: the moving light on the bed
wet_shore = 0.15                     # metres over the surface that what stands in it is wet
wading = 0.55                        # 0-1: how much slower someone walks in it up to the chest
splashes = true                      # drops from what falls or wades in
visible = true
```

- All but `size` have the defaults shown. `time` is the tick's, so `render --ticks N` is the same every run.
- It's drawn in the [see-through pass](#see-through-surfaces) and isn't counted in `stats`' draws. It reflects what's on screen, and where that's nothing the sky and probes: a `LightProbe` over a lake gives it the hills. Skinned meshes get no wet band.
- A frame without one is byte-identical to one rendered before they existed.
- The system `fluids` floats bodies and steps the ripples. List it before `physics`, and after what moves things. Without it the water still has waves.

**Floating** ([ADR-0112](docs/decisions/0112-floating-wading-and-ripples.md)): a `dynamic` body with `components.Buoyancy = { density = 400.0 }` is lifted and dragged in parts, so it bobs, tilts and drifts. `density` (500 by default) is kg/m³ against the fluid's: 400 floats with two fifths under, 2,600 sinks. `drag` is 1 by default (0–100), and `points` (at most 64, in its own space) say where its parts are instead of the collider.

**Wading**: a `FirstPerson` or `ThirdPerson` slows with depth and sinks gently past its chest. It walks on the bed; there's no swimming. Give it `CharacterSettings.push` to shove what floats.

**Ripples**: what moves in the surface inside the square rings it: waders, hulls, things dropped in. The dump's `WaterRipples` is the system's: `{center, cells, highest, disturbers, digest}`, `digest` covering every cell.

- **Lua**: `engine.water_at(x, z)` is `{id, fluid, height, bottom, rise, normal, flow}` or nil (`height`, `bottom` in world metres, `rise` m/s up, `flow` the current, m/s), and `engine.water_height(x, z)` the height or nil. Ripples aren't in them.
- **Rust**: `engine_physics::water_height_at(world, water_time(tick, dt), x, z)`; `Waters::of(world, time)` for many points; `PhysicsState::apply_force_at_point`, `velocity_at_point` and `mass`.
- Failures: `SCENE_COMPONENT_ERROR` at load for a value out of range or an unknown key, `SCENE_UNKNOWN_FLUID` (`context.entity`), `SCENE_MISSING_COMPONENT` without a `Transform` (or, for `Buoyancy`, a `RigidBody` and `Collider`); while running, `FLUID_INVALID_VOLUME` (also a turned or scaled `Transform`), `FLUID_UNKNOWN_PROFILE`, `FLUID_UNKNOWN_FOLLOW` (`ripples.follow` names no entity, or a name two share) and `PHYSICS_INVALID_BUOYANCY` (also on a body that isn't `dynamic`); at render `RENDER_INVALID_FLUID_VOLUME` and `RENDER_UNKNOWN_FLUID`. All name `context.entity`.

`games/lake` is a whole one. `crates/engine-cli/tests/fixtures/scenes/water.toml` is small.

### Streams, waterfalls and currents

A `Stream` is water running down a path: a brook, rapids, a waterfall ([ADR-0113](docs/decisions/0113-streams-run-down-a-path-and-patterns-are-carried-in-two-phases.md)):

```toml
[[entity]]
name = "brook"
components.Transform = {}            # its position moves the path; no rotation or scale
[entity.components.Stream]
path = [                             # [x, y, z, width] of its surface's middle, downstream; 2-1,024
  [0.0, 2.8, -14.0, 2.9], [0.0, 2.7, -6.2, 2.9],
  [0.0, 1.5, -5.3, 2.9], [0.0, -0.1, -4.9, 3.0],   # steep: it falls
]
fluid = "water"                      # the default, like all below
speed = 1.2                          # m/s where it's level; it gains going down, and a fall gains what falling does
depth = 0.4                          # metres in the middle at that speed
chop = 0.5                           # 0-1, only drawn
foam = 0.7                           # 0-1: how readily it whitens where it's fast and steep
turbidity = 0.12
reflections = 1.0
wet_shore = 0.35                     # metres past its edges that are wet
wading = 0.55
splashes = true
visible = true
```

- A smooth curve goes through the points. None can be straight above the one before: lead a fall outward, as `games/lake` does. Shape the ground under it yourself.
- **Currents.** What has a `Buoyancy` is carried down it, over the edge and on. Waders are pushed along too. End the path within 1.5 m of a `FluidVolume`'s surface, a little under it, and it churns there and runs on as a current that widens and dies down, for the nearest 4 ends. `FluidVolume.current` moves a whole volume.
- Ripples and foam go with the water without stretching or jumping, by the sim's time.
- It's drawn before other see-through things: they show in front of it, and not through it. It has no ripples and no view from under.
- **Rust**: `Stream::course(origin)` is a `StreamCourse`, whose `at(x, z)` is the surface's height, normal, flow and bed there. `Waters` has volumes and streams, and `WaterAt.flow`.
- Failures: `SCENE_COMPONENT_ERROR` at load (a path of fewer than 2 points, a width that isn't positive, a range, an unknown key), `SCENE_UNKNOWN_FLUID` (`context.entity`), `SCENE_MISSING_COMPONENT` without a `Transform`; while running `FLUID_INVALID_STREAM` (also a turned or scaled `Transform`) and `FLUID_UNKNOWN_PROFILE`; at render `RENDER_INVALID_STREAM`. All name `context.entity`.

`crates/engine-cli/tests/fixtures/scenes/stream.toml` has a brook, a fall, a pool, a crate riding them, a wake and a flare's trail.

### Live water

A `LiveWater` beside a `FluidVolume` has its water, and the stream that runs into it, move by themselves on the GPU: round stones, over a ledge and into the pool under it ([ADR-0116](docs/decisions/0116-live-water-shallow-water-round-the-camera-and-its-fall-in-three-dimensions.md)):

```toml
[entity.components.LiveWater]        # on the FluidVolume's entity
springs = [{ at = [12.5, -74.5],     # [x, z] in the world; at most 4, none by default
  radius = 0.9, flow = 0.8 }]        # metres, 0.1-20, and m³/s, 0-50
solids = ["cliff", "rock_"]          # what the names of entities that stand in it start with; none by default
roughness = 0.06                     # Manning's n of the bed, 0.005-0.3
stirring = 1.0                       # 0-2: how turbulent it is between the grid's cells
cell = 0.0625                        # metres of its finest grid's: 0.0625, 0.125, 0.25 or 0.5
levels = 4                           # grids nested round the camera, each twice as coarse as the last, at most to 0.5 m
falls = "volume"                     # how the stream's last fall comes down, below
```

- All have the defaults shown but `springs` and `solids`. Coarser cells and fewer levels cost less.
- **It's only drawn.** What floats, wades, sounds or asks for `engine.water_at` uses the `FluidVolume` and the `Stream`s, so keep both, the stream along the bed it runs down. Nothing of it is in a dump, and bodies don't push it. Where it's live the `Stream`'s own surface isn't drawn.
- It runs over the scene's `Terrain` (the first by entity, if there are more) and the `MeshRef`s `solids` names, within 96 m of the volume's middle along x and z. It reads the heightmap and the meshes from the store.
- **`falls`**, where the stream drops 3 m or more into the lake: `"volume"` has water leave the lip as parcels that fall into a box of liquid at the foot (while the camera is within 40 m), `"parcels"` has them land on the lake, and `"sheet"` draws the `Stream`'s sheet. Ground counts as a cliff where it drops over 2 m within about a quarter of a metre: give the terrain samples that fine there, or name a cliff's mesh in `solids`.
- **The same every run**: a headless frame is a function of the scene, the camera and the tick. It settles the water first (about 1.5 s on an RTX 5000, on a context's first frame) and runs 240 ticks up to the one drawn. A window runs on from its last frame, so it isn't the same as a `render` at that tick. An adapter that's a CPU settles far less, and its water has hardly got going.
- `render --frames N` takes a tick again for each frame only with `--moving`: measure with that.
- **Rust**: `RenderContext::measure_live_water()` is the last frame's coarsest grid (`at(x, z)` gives depth, speeds and bed; `volume()`, `fastest()`), and `measure_liquids()` what the fall's foot and each `LiquidBox` held. Both wait for the GPU: for tests and tools.
- Failures: `SCENE_COMPONENT_ERROR` at load (a range, an unknown key or `falls`, an empty name in `solids`; the message names the field), `SCENE_MISSING_COMPONENT` without a `FluidVolume`, and at render `RENDER_INVALID_LIVE_WATER` (`context.entity`): no `Terrain`, a second `LiveWater` in the scene, a `FluidVolume` over 180 m along x or z, a spring out of reach, a name in `solids` that starts no name of an entity with a `MeshRef` or starts a `Scatter`'s, or a bad value from Rust.

`games/lake/scenes/lake.toml` has one.

### Boxes of liquid

A `LiquidBox` is a small box of any [fluid](#fluids) in three dimensions, poured and running over what's in it ([ADR-0117](docs/decisions/0117-liquids-in-three-dimensions-one-solver-for-any-fluid.md)):

```toml
components.Transform = { position = [-0.3, 0.0, -0.2] }    # its low corner; no rotation or scale
[entity.components.LiquidBox]
fluid = "blood"
size = [0.6, 0.4, 0.4]               # metres along x, y and z: 4-120 cells each
cell = 0.01                          # metres, 0.001-1
pour = { at = [0.09, 0.33, 0.20],    # metres from its low corner, in the box
  radius = 0.03, velocity = [0.55, -0.45, 0.0],   # m/s, at most 20
  until = 3.5 }                      # seconds into the sim
blocks = [{ low = [0.0, 0.0, 0.0], high = [0.22, 0.20, 0.40] }]   # what's solid in it, from the same corner; at most 64, none by default
stiff = 0.0                          # 0-0.4: how far it's strained before it yields. 0 (the default) flows, 0.2 piles like mud
particles = 65536                    # the most it holds, 1-262,144; what's poured past that isn't there. 8 fill a cell
```

- It's only drawn, and not in a dump beyond its fields: nothing floats in it or is hit by it. Draw its tray and blocks yourself.
- The fluid's `viscosity` and `density` say how it moves; `absorption_*`, `color`, `opacity`, `foam`, `ior` and `wet_roughness` how it looks. Real viscosities look thin at this size: `liquids.toml` thickens its blood.
- `render --ticks N` steps all N ticks. Every run moves the same; a few pixels may round differently.
- Failures: `SCENE_COMPONENT_ERROR` at load (the message names the field), `SCENE_UNKNOWN_FLUID` and `SCENE_MISSING_COMPONENT` (`context.entity`), and at render `RENDER_INVALID_LIQUID_BOX` (`context.entity`: a turned or scaled `Transform`, a 17th box, or a bad value from Rust) and `RENDER_UNKNOWN_FLUID`.

`games/lake/scenes/liquids.toml` pours water, blood and mud over the same step: `cargo run --release -p lake -- play games/lake/scenes/liquids.toml`.

### What water sounds like

`components.WaterSounds = { splash = ["<hash>"], plop = ["<hash>"], wade = ["<hash>", "<hash>"], volume = 1.0, vary = 0.12 }` beside a `FluidVolume` or a `Stream` plays one where something falls in (`splash` over about 0.4 m across, `plop` under) and at each stride of a wader ([ADR-0115](docs/decisions/0115-water-heard-and-everything-muffled-under-it.md)). `volume` is 0–4, and `vary` (0–0.5) how far the pitch strays. It needs the systems `fluids` and `audio`. With the camera under water everything heard is [muffled](#spatial-audio). Failures: `SCENE_COMPONENT_ERROR` (no clips, a range), `FLUID_INVALID_SOUNDS` for one built in Rust.

## Ribbons

A `Ribbon` leaves a strip behind its entity as it moves: a wake, a flare's or a shot's trail ([ADR-0114](docs/decisions/0114-ribbons-laid-by-the-tick-in-world-space.md)). The system `ribbons` lays it; list it after what moves the entity (`physics`).

```toml
components.Ribbon = { lifetime = 1.0,      # seconds a point of it lasts
  width_start = 0.1, width_end = 0.0,      # metres, where it's laid and at the end of its life
  spacing = 0.1,                           # metres between its points
  offset = [0.0, 0.0, 0.0],                # where on the entity, in its Transform's space
  facing = "camera",                       # or "flat": along the entity's up, or the water's
  color_start = [1.0, 1.0, 1.0], color_end = [1.0, 1.0, 1.0],   # linear; over 1 glows
  opacity_start = 1.0, opacity_end = 0.0,
  blend = "alpha",                         # or "additive"
  lit = false,                             # true: the colors are what it reflects
  pattern = "smooth",                      # "streaks", "foam", or "wake": foam along both edges
  tile = 1.0, scroll = 0.0,                # metres the pattern repeats over, and m/s it runs back along it
  soft_distance = 0.0,                     # metres it fades over toward what's behind it
  min_speed = 0.0,                         # lays none slower than this, m/s
  on_water = false,                        # true: lies on the water the entity is in, and drifts with it
  emitting = true }
```

- All have the defaults shown. With `on_water`, `min_speed` is against the water, so what drifts with a current leaves none. Put `offset` near the waterline.
- The dump's `RibbonTrail` is the system's: `{points, length, digest}`, `digest` covering every point. At most 1,024 points: longer trails need more `spacing`.
- It's sorted with see-through things, by its middle. An entity put somewhere else starts a new strip.
- Failures: `SCENE_COMPONENT_ERROR` at load (a range, an unknown key or value), `SCENE_MISSING_COMPONENT` without a `Transform`, `RIBBON_INVALID` from the system and `RENDER_INVALID_RIBBON` at render for one built in Rust, all with `context.entity`.

## Beams

A `Beam` is a strip of light between two points: a shot's tracer, a laser sight, a turret's ray ([ADR-0127](docs/decisions/0127-beams-from-one-point-to-another.md)). It needs no `Transform`.

```toml
components.Beam = { start = [0.0, 1.4, 0.0], end = [0.0, 1.0, -40.0],   # in the world
  width = 0.02,                            # metres; never drawn thinner than 2 pixels
  color = [1.0, 1.0, 1.0],                 # linear radiance: over 1 glows
  opacity = 1.0,                           # 0-1
  blend = "additive",                      # or "alpha"
  duration = 0.1,                          # seconds it lasts; none by default: until the game ends it
  fade = 1.0,                              # the share of its duration, at the end, it fades away over
  despawn = true }                         # false by default: takes the entity with it once it's over
```

- **Fired**: `args.world.spawn((Beam { color: [8.0, 5.0, 2.0], ..Beam::tracer(muzzle, hit, 0.08) },))` is all of a tracer. The system `beams` ages it and despawns it. List it before what fires, so each is drawn whole in its first tick.
- **Held**: a laser without a `duration` is the game's: write `start`, `end` and `opacity` (0 hides it) each tick. One kept with a `duration` shows again on `beam.fire(start, end)`.
- From a [view model](#view-models)'s muzzle, start it at `camera.view_model_point(..)`.
- It's sorted with see-through things, by its middle, and hidden by what's in front of it. It lights nothing.
- Failures: `SCENE_COMPONENT_ERROR` at load (a missing end, a range, an unknown key), and `RENDER_INVALID_BEAM` (`context.entity`) for one built in Rust. It conflicts with `Scatter` and `ViewModel`.

## Wind sway

Meshes with a `Sway` move in the scene's wind by the sim's time: the whole placement bends about its base, and each piece of the mesh (a branch, a needle card, a frond, a blade) moves on its own ([ADR-0082](docs/decisions/0082-wind-sway-bent-in-the-vertex-shader-by-the-sims-time.md), [ADR-0083](docs/decisions/0083-wind-sway-a-placement-bend-and-per-piece-detail.md)). Off by default:

```toml
[environment.wind]
strength = 0.3            # 0 (the default: still) to 1, the strongest wind a Sway is tuned for
direction = [0.8, 0.6]    # [x, z] it blows toward
gust = 0.5                # 0-1: how much weaker the calm between gusts is; 0.5 by default
gust_size = 40.0          # metres across a gust (1-10,000); 40 by default
gust_speed = 6.0          # metres a second the gusts travel downwind; 6 by default

[[entity]]
name = "fir"
prefab = "fir_tree_01_a_LOD0"
components.Transform = { position = [12.0, 0.0, -40.0] }
components.Sway = { base = 1.5, height = 17.3, bend = 1.05, frequency = 0.2,
                    detail = 0.3, detail_reach = 3.0, detail_frequency = 0.55, pivot = "stem" }
```

- Lengths are the placement's metres, scaled by its `Transform`, at strength 1. **The bend**: a point `y` up the placement leans downwind at most `bend · ((y − base) / height)²`, nothing at or below `base` moves, and every point of the placement shares one phase, so a trunk stays a smooth curve. It comes and goes on three waves at `frequency` (0.05–5 Hz, 0.4 by default) and unrelated multiples of it, rocks across the wind, and each placement takes 65–100% of the wind, so neighbours differ. `height` and `bend` are required.
- **The detail** (`detail` 0 by default: none): each piece (what the mesh's triangles join up into, vertices at one position welded) moves on a phase and amplitude constant over it, by at most `detail · (r / detail_reach)²` (`detail_reach` defaults to `height`) at `detail_frequency` (1.2 Hz by default). `pivot = "stem"` (default): `r` is the distance out from the mesh's vertical axis, and a piece's phase follows the direction and height it grows from, so needles go with their branch and a trunk doesn't move (branches, needle cards, fronds); `pivot = "base"`: `r` is the height above the piece's own lowest point, so each blade of a grass patch bends about its root. The pieces are found from the mesh the first time it's drawn swaying (every level of detail too) and kept by mesh and pivot; an impostor's card has only the bend.
- Heights are the placement's: a part placed elsewhere in it carries its transform within the placement as `Sway.frame`, written by the prefab expansion (identity by default, left out of the dump then), so every part of a placement bends as one.
- Each placement sways on its own phase and share, from where its origin stands, in gusts moving over the scene. A scatter's placement sways as an entity at it would.
- It bends in every pass: levels of detail and their crossfade, cutouts, every shadow view, impostor cards (coherently with the mesh) and scatter placements. Light probes see the world still. The sun's far cascades bend in steps of 2, 4 and 8 ticks, so their shadows lag by at most that.
- The time is `tick × dt`, never the wall clock: `render --ticks N` draws the same pixels every run, and another tick others. With no wind or no `Sway`, a frame is byte-identical to one rendered before wind existed. A swaying mesh's culling bounds grow by the most the strongest wind moves it, so `stats` may count it as tested where it would have been culled.
- A `Sway` is a placement, like `Scatter`: on a multi-part instance, or on a part placing a kit's module, it reaches every entity the placement spawns (so a fir's meshes sway as one), and a part override can't set it (`SCENE_PREFAB_INSTANCE_ERROR`). Colliders don't move.
- The world dump's `environment.wind` always has all five keys, and a system can write it.
- Failures: `SCENE_PARSE_ERROR` for an unknown `[environment.wind]` key; `RENDER_INVALID_ENVIRONMENT` at render (the message names `wind.<field>`) for a `strength` or `gust` outside 0–1, a zero or non-finite `direction`, a `gust_size` outside 1–10,000 or a negative `gust_speed`; `SCENE_COMPONENT_ERROR` at load for a `height` or `detail_reach` that isn't positive, a `bend` outside [0, `height`] or a `detail` outside [0, `detail_reach`], a non-finite `base`, a frequency out of range, a `pivot` other than `"stem"` or `"base"`, a `frame` that isn't finite with a positive scale, or an unknown key (`flutter` is gone); `SCENE_MISSING_COMPONENT` without a `Transform` and `MeshRef`; `SCENE_COMPONENT_CONFLICT` with an `Animator` or `PosedBy`; and `RENDER_INVALID_SWAY` (`context.entity`) for the same checks, or a skinned mesh, in a world built in Rust. In Rust, set the world's time with `RenderContext::set_sim_time`.

## Moving bodies (doors, curtains, platforms)

A `kinematic_position_based` body follows its `Transform` ([ADR-0059](docs/decisions/0059-moving-doors-kinematic-bodies-follow-their-transform.md)). To move a door, write its `Transform` from a system or a script (return `Transform` from the script's function). Physics moves the collider to that pose over the next step, so it pushes dynamic bodies and a first-person player in its way. The entity's origin is the pivot: put a gate leaf's origin at its hinge, and its `Collider.offset` beside it. A script's write is picked up the tick after (scripts run after every system). `crates/engine-cli/tests/fixtures/scenes/moving_doors.toml` is a working example.

Any body's components can change later ([ADR-0080](docs/decisions/0080-live-component-edits-rebuilt-in-place.md)). A changed `RigidBody` (type, damping), `Collider` (shape, offset, friction, restitution, sensor, groups) or `Terrain` (heightmap, size, height range) is applied to the same rapier body in place, keeping its velocity and contacts, and what touches it wakes: a floor made a sensor drops what rests on it, a fixed door retyped `kinematic_position_based` then follows its `Transform`. It's checked like a new body (`PHYSICS_INVALID_COLLIDER`, `PHYSICS_INVALID_BODY`). `crates/engine-cli/tests/fixtures/scenes/live_edits.toml` is an example.

**Leaving physics** ([ADR-0124](docs/decisions/0124-a-living-entity-can-leave-physics-and-come-back.md)): `world.remove::<(RigidBody, Collider)>(entity)` (or either one) takes a living entity out of physics, at the start of the next tick or before this one's step. What rested on it falls, and its `Transform` is free to write. Put them back and it's a new body, where its `Transform` is. To let a kinematic part go, set its `RigidBody.body_type` to `dynamic`: it starts where its `Transform` is, at the speed it was moving, or at the `InitialVelocity` you give it with it.

Bodies are registered at the start of every tick, before any system, so a system before `physics` reaches a body in its first tick, and a `Transform` written then is where it starts. A fixed body nothing writes costs a tick next to nothing, so a map can have thousands ([ADR-0132](docs/decisions/0132-a-tick-and-a-frame-that-dont-pay-for-what-stands-still.md)); a system that takes every `&mut Transform`, whether it changes them or not, has them all looked at again. In Rust, a `Sim` built without a scene adds `Scheduler::add_tick_start("physics", engine_physics::physics_sync)`. Every `PhysicsState` call that names an entity returns a `Result`. A body is in the queries (`cast_ray`, `cast_shape`, `overlapping`) from the tick it's registered, and a reshaped collider at its new shape at once, not after the next step.

**Mesh colliders** ([ADR-0121](docs/decisions/0121-triangle-mesh-colliders-from-the-store-for-fixed-geometry.md)): a map's ramps, arches and wrecks collide as they're drawn, by the hash `engine import` gives:

```toml
components.Transform = { position = [4.0, 0.0, 0.0], scale = [2.0, 2.0, 2.0] }
components.RigidBody = { body_type = "fixed" }
components.Collider = { shape = { kind = "mesh", mesh = "<hash>" } }   # no MeshRef needed; a coarser level's hash will do
```

- `Transform.scale` scales it, as it does no other collider. `offset` stays in metres.
- It's a surface, with no inside. Bodies are stopped by the side that's drawn and go through from behind; rays, sweeps and characters meet both. Give a wall thickness.
- A character needs a `step_height` for its steps, as for boxes, and treads of its `min_step_width` or more.
- Failures: `SCENE_COMPONENT_ERROR` at load for what isn't a hash; on the tick that registers it, `PHYSICS_INVALID_COLLIDER` (a body that isn't `fixed`, no triangle with any area at that scale, a scale that isn't finite), `ASSET_NOT_FOUND`, `ASSET_ENCODE_ERROR` (not a mesh), and `PHYSICS_NO_ASSET_STORE` in a `Sim` built in Rust without an `AssetsDir`. All name `context.entity`.

**Shape-casts** ([ADR-0090](docs/decisions/0090-a-third-person-controller-and-camera-beside-the-first-person-one.md)): `PhysicsState::cast_shape(&CastShape::Sphere { radius } | CastShape::Capsule { half_height, radius }, origin, rotation, direction, max_distance, exclude)` sweeps the shape (a capsule along +Y before `rotation`) and returns the first `ShapeHit { entity, distance, point, normal }`, the contact on what it hit, skipping sensors and `exclude`. (`cast_ray` with an `exclude` doesn't skip sensors.) Starting in contact hits at distance 0. A radius that isn't positive and finite, a negative `half_height`, a non-finite origin, a zero or non-finite rotation or direction, or a negative or NaN distance is `PHYSICS_INVALID_QUERY`, naming no entity.

**Choosing what a query sees** ([ADR-0119](docs/decisions/0119-queries-that-choose-what-they-see-and-bodies-that-start-moving.md)), in Rust:

```rust
let own = [player, gun];
let shot = QueryFilter::new()            // every solid collider, no sensors
    .mask(WORLD | HITBOXES)              // only colliders whose `membership` has one of these bits
    .exclude(&own);                      // any number of entities, and their children; one without a body is fine
physics.cast_ray_filtered(origin, direction, 200.0, &shot)?;                          // Option<RaycastHit>, metres
physics.cast_shape_filtered(shape, origin, rotation, direction, 200.0, &shot)?;       // Option<ShapeHit>
physics.overlap_shape(CastShape::Sphere { radius: 4.0 }, center, Quat::IDENTITY, &shot)?;  // Vec<Overlap { entity, distance, point }>
```

- `.with_sensors()` sees sensors too. `.membership(groups)` also respects each collider's own `filter`, as a body in those groups would meet it. Without it that `filter` isn't asked, so a weak point can be `{ membership = 8, filter = 0 }`: nothing touches it, no character is stopped by it, and a shot with 8 in its mask hits it, inside the robot's capsule or not.
- `overlap_shape` is for blasts: in id order, each entity's nearest `point` to the centre and its `distance` (0 inside it). Walls don't shelter: cast a ray to `point` for that.
- Bad questions are `PHYSICS_INVALID_QUERY`, as for `cast_shape`.

**Pushing** (dynamic bodies): `apply_force` for one tick, from a system before `physics`. `apply_impulse(entity, impulse)`, `apply_impulse_at_point(entity, impulse, point)` and `apply_torque_impulse(entity, impulse)` change the velocity at once, from anywhere in the tick, and wake the body. What's spawned moving has an **`InitialVelocity`**, in a scene, a script's return or Rust:

```toml
components.InitialVelocity = { linear = [12.0, 3.0, 0.0], angular = [0.0, 0.0, -20.0] }   # m/s and rad/s, world axes; zero by default
```

Physics gives it to the body before its first step and removes it, so the dump has it only before the first tick. Added to a body later, it replaces its velocity. It needs a `dynamic` `RigidBody`.

- Failures: `PHYSICS_UNKNOWN_BODY` (a `PhysicsState` call, `overlapping` or `cast_ray`'s `exclude` naming an entity without a body: not one, or spawned this tick), `PHYSICS_BODY_NOT_DYNAMIC` (a force, an impulse or an `InitialVelocity` on a body that isn't dynamic), `PHYSICS_INVALID_IMPULSE` (one that isn't finite, or at a point that isn't), `PHYSICS_BODY_INCOMPLETE` (an entity built in Rust with a `RigidBody` or `Collider` but not all of `RigidBody`, `Collider` and `Transform`, or a registered body that lost its `Transform`; a scene file fails at load instead, `SCENE_MISSING_COMPONENT`), `PHYSICS_BODY_NOT_KINEMATIC` (a `fixed` or `dynamic` body's `Transform` moved after its first tick, or given a kinematic target: `set_kinematic_translation`, `set_character_rotation`, `move_character`), `PHYSICS_POSE_CONFLICT` (written and also moved through `PhysicsState` in one tick, or given two translation or two rotation targets; to put it somewhere at once, [teleport](#respawning-and-teleporting) it), `PHYSICS_INVALID_POSE` (a non-finite position or a non-finite or zero rotation, written or on a new body), `PHYSICS_INVALID_BODY` (a NaN, infinite or negative `linear_damping`/`angular_damping`, or an `InitialVelocity` that isn't finite, on a body built in Rust; a scene file fails at load, `SCENE_COMPONENT_ERROR`).
- Give a moving mesh `MeshRef.in_light_probes = false`. A mesh the light probes see recaptures them on every frame it moves (~0.2 s on the alley, shown as `stats.probes` in `render`'s output).

## Spatial audio

A sound's entity with a `Transform` and an `AudioSpatial` is placed in the world and heard from the scene's one `Camera` ([ADR-0062](docs/decisions/0062-spatial-audio-one-placement-function-for-mix-and-play.md)):

```toml
[[entity]]
name = "hum"
components.Transform = { position = [4.0, 2.5, -6.0] }
components.AudioSource = { clip = "<hash>" }
components.AudioSpatial = { min_distance = 1.0, max_distance = 15.0, rolloff = "linear" }   # defaults 1, 50, "inverse"
```

- An `AudioSource` follows its component every tick, placed or not ([ADR-0080](docs/decisions/0080-live-component-edits-rebuilt-in-place.md)): `playing = false` or removing it stops the voice and its `AudioHeard`, and setting `playing` back starts it from the beginning; a new `clip`, or an `AudioSpatial` added or removed, starts the new sound; `volume` (and `[audio]` `master`/`music`) and `looping` change the playing voice. A non-looping source that finished stays finished until `playing` goes false and back.
- Its looping `AudioSource` follows the `Transform`; its one-shots (`engine.play_sound`) play where it is when they fire and stay there. A system can place a one-shot anywhere with `SoundEvent.position`.
- Full volume within `min_distance`, silent at `max_distance`; panned by the source's side relative to the camera (no front/back). Placed clips play in mono.
- `inspect` shows `AudioHeard { gain, pan, distance }` on each playing placed source, every command, no device needed. `mix` renders it deterministically, `play` live; both use the same per-tick gain and pan.
- **Muffled** ([ADR-0115](docs/decisions/0115-water-heard-and-everything-muffled-under-it.md)): `[audio]` `muffled` (0–1, 0 by default) is a low-pass over everything in `mix` and `play`. At 1 it takes what's over `muffled_cutoff` (480 Hz; 20–20,000) and multiplies the volume by `muffled_volume` (0.6; 0–1). The three are in the dump only when not at their defaults. In a scene with water the `fluids` system writes `muffled` from whether the camera is under. Elsewhere a system can (`AudioSettings.muffled`).
- Failures: `AUDIO_NO_LISTENER` / `AUDIO_MULTIPLE_LISTENERS` (a placed sound needs exactly one `Camera`), `SCENE_MISSING_COMPONENT` for an `AudioSpatial` without a `Transform` (`AUDIO_SPATIAL_WITHOUT_TRANSFORM` for one built in Rust), and `SCENE_COMPONENT_ERROR` for a bad distance range.

## Recordings: input by tick

A recording is a run written down: a scene or scenario, a seed, a tick count and the input of every tick, so a walk can be rendered, tested and replayed headless on either surface ([ADR-0091](docs/decisions/0091-input-in-recordings-spans-of-held-keys-and-motion-by-tick.md)). It's TOML, or JSON when the file name ends `.json` (same fields):

```toml
version = 1                        # the only version
scene = "../scenes/hiker.toml"     # or scenario = "basic"; exactly one. Against this file's directory
seed = 1
ticks = 360
dump_every = 60                    # optional: `replay` prints {snapshots} every N ticks (and at the end)
                                   # (each is a whole world dump: 30 MB for the hiker's 10,650 entities)

[[inputs]]                         # ticks 0-209: W held
at = 0                             # the first tick, numbered as systems see them (the first stepped is 0)
for = 210                          # how many ticks; 1 by default
hold = ["W"]                       # keys, by KeyCode name: "W", "LeftShift", "Space", "Up", "Digit1", ...

[[inputs]]                         # ticks 100-129: the mouse moves 22.5 counts left each tick (675 in all)
at = 100
for = 30
mouse = [-22.5, 0.0]               # [dx, dy] counts each tick, +x right, +y down

[[inputs]]
at = 200
buttons = ["Left"]                 # mouse buttons: Left, Right, Middle, Back, Forward
scroll = -1.0                      # lines each tick, positive away from the player
```

- A tick's `Input` is every entry covering it together: keys and buttons held if any entry holds them, motion and scroll added up. `mouse` and `scroll` are each tick's own, not a total over the span. A tick no entry covers holds nothing and has no motion, and so does every tick past `ticks`.
- Before every tick, every batch command puts that tick's `Input` in `Resources`, replacing the last one, and hands it to scripts, as `play` does: the controllers, `engine.key_held`, `engine.mouse_delta()` and the rest see it. Without a recording the `Input` is empty (nothing held, no motion).
- `--recording <file>` / `recording` is taken by `run`, `test`, `inspect`, `render` and `mix` (and is `replay`'s argument). It conflicts with `scene` and `scenario` (`INVALID_ARGS` on the CLI, `SIM_SOURCE_CONFLICT` from MCP). A `seed` or `ticks` you give replaces the recording's: `--ticks 90` renders the walk's 90th tick, and a longer run holds nothing past the recording's end. `run`/`render`/`mix` need a scene recording. Their responses, and `test`'s, then carry `recording` (the path as given) and `scene` (resolved against it).
- The hiker's walk: `cargo run --release -p hiker -- render --recording games/hiker/recordings/walk.toml --ticks 112 --to turn.png`. A game's camera turns at its `mouse_sensitivity` per count (the third-person camera's default is 0.066°, so 1,364 counts make 90°).
- `replay` on the CLI prints each snapshot as it's taken and holds one at a time, so a run that fails partway has printed those before it. `weft_replay` and `replay_op` answer with all of them at once, and refuse more than 100,000 entities over all snapshots, before the first tick, with `REPLAY_TOO_LARGE` (`context.entities`, `snapshots`, `max`): raise `dump_every`, or use the CLI. In Rust, `Game::replay_each` hands them over one by one.
- In Rust, `engine_cli::recording::Recording::load(path)` reads one, and `recording.track().input(tick)` is a tick's `Input`. Insert it into `sim.resources` before `sim.step()`.
- Failures: `RECORDING_READ_ERROR`, `RECORDING_PARSE_ERROR` (bad TOML or JSON, or any field that isn't a recording's; `context.line`), `RECORDING_INVALID_SOURCE` (not exactly one of `scenario`/`scene`, or a scenario given to `run`/`render`/`mix`: `context.scenario`), `RECORDING_INVALID` (`context.field`: a `version` other than 1, `dump_every = 0`, or an input entry lasting 0 ticks, reaching past the last tick, doing nothing or moving by a non-finite amount, `field` like `inputs[2].at` with `entry`), `RECORDING_UNKNOWN_INPUT` (a key or button name that isn't one, exact case: `context.field`, `entry`, `name`, `available`), and `INVALID_TICKS` for 0 ticks.

## Determinism

Every operation is a pure function of `(seed, scene-or-scenario, referenced .lua scripts, a recording's input)` — same seed, same output, byte-for-byte. `engine test`/`weft_test` exist specifically to assert this: they run the same source twice and diff the JSON.

Byte for byte means one binary on one platform (OS, CPU architecture and system `libm`), across any runs and processes ([ADR-0073](docs/decisions/0073-what-byte-for-byte-covers-sorted-lua-pairs-and-one-tick-number.md)). It covers the world dump of `run`/`test`/`inspect`/`replay` and `mix`'s WAV. Not covered: other platforms (rapier runs without `enhanced-determinism`, and `libm` and FMA contraction differ), `render`'s pixels (same machine and driver, [ADR-0004](docs/decisions/0004-headless-rendering-backend.md)), `play`, and a script that uses `tostring` of a table or function, which prints an address. If you're debugging "why did this scene produce X," reproduce it with `inspect`/`weft_inspect` at a fixed seed rather than assuming any hidden state.

## Watching a scene/script while iterating

`engine run <scene> --watch` (or `--recording <file> --watch`) reruns the full `--ticks` budget from scratch on every save to the scene file (or the recording, read again each run), any prefab library it reaches or any `.lua` file it references (one file-watch mechanism for all), printing one JSON event per run/reload plus a `{"event": "watching", "paths"}` line once the watcher is actually armed. It never exits or crashes on a bad edit or a scene broken at startup — the failure is the same structured `{event, status: "error", code, message, context}` shape and the process keeps watching. Each run, a failed one too, watches the files it reached: a library or script an edit newly references, the broken one, and one not written yet, so fixing or creating it reruns ([ADR-0081](docs/decisions/0081-one-operations-layer-for-cli-and-mcp.md)). A bad argument (`--ticks 0`) still exits. This is a CLI-only, long-running mode; there is no MCP equivalent (see above) — an agent that wants the same loop calls `weft_run` again after each edit.

## Live windowed play (CLI-only)

`engine play <scene> [--seed 1] [--assets-dir assets] [--width 1024] [--height 768] [--max-ticks N] [--frame-times] [--no-gpu-times] [--detail 1] [--format]` opens a real window and runs the scene live: a wall-clock-paced fixed-timestep loop, not a fixed batch of ticks, reading live keyboard state (the full `KeyCode` set — A–Z, digits, arrows, Space/Enter/Tab/Escape, left/right Shift/Control/Alt, see `engine_core::Input`/`KeyCode`, generalized in [ADR-0013](docs/decisions/0013-live-script-input-and-generalized-keycode.md)) and mouse buttons (`MouseButton` Left/Right/Middle/Back/Forward, `Input::is_button_held`, `engine.mouse_held("Left")` in Lua, [ADR-0063](docs/decisions/0063-mouse-buttons-in-input-and-presses-latched-to-a-tick.md)) into `Resources` every tick, a key or button tapped between two ticks held for the next one (see [ADR-0010](docs/decisions/0010-live-input-and-windowed-run-loop.md)). The same `Input` carries the mouse's raw motion and the scroll since the previous tick, each handed whole to one tick ([ADR-0089](docs/decisions/0089-one-input-a-tick-with-mouse-motion-and-scroll-in-lines.md)): `Input::mouse_delta()` (device counts, +x right, +y down) and `Input::scroll()` (vertical, in lines, a wheel notch being one, positive away from the player; a touchpad's pixels count 20 logical pixels a line), and in Lua `local dx, dy = engine.mouse_delta()` and `engine.scroll()`. Batch commands hold only what a [recording](#recordings-input-by-tick) holds: without one, no keys, motion or scroll, and scripts read zeros. Escape or closing the window exits cleanly (exit code 0); `--max-ticks` auto-exits after N sim ticks with no human input, which is what makes this testable at all (see the games' `tests/play.rs`). On exit it reports `dropped_sounds`, the sounds the audio device refused (also warned about on stderr at the first).

It also reports `frame_times` ([ADR-0075](docs/decisions/0075-frame-time-from-timestamp-queries-and-repeated-frames.md)), over the session's frames after the first (its last 18,000 at most), or `null` before a second: `{frames, fps, frame_ms: {median, p95, max}, sim_ms, cpu_ms, gpu_ms, gpu_timestamps}`. `frame_ms` is wall clock from one frame to the next, the display's wait included; `sim_ms` the frame's ticks; `cpu_ms` and `gpu_ms` medians in `render`'s shapes, with `acquire` instead of `readback`, and `submit` holding the present (where a vsync'd surface usually waits). GPU times arrive a frame or two late and never stall a frame. `--frame-times` also prints a line a second to stderr: `frame-times: 60.0 fps, frame 16.7 ms (p95 16.9, max 17.1) | cpu: sim 0.01, render 16.58 (...) | gpu 0.16: cull 0.02, shadow 0.00, main 0.11 (meshes ..., terrain ..., ...), tonemap 0.03`.

Like `--watch`, this is CLI-only — no MCP tool (`play` opens a window and blocks on a live event loop; it doesn't fit MCP's one-shot request/response shape). It needs a real windowing backend (X11/Wayland/etc., e.g. via `Xvfb`) to create a window at all — unlike `engine render`, `Backends::VULKAN` + Mesa's lavapipe alone isn't sufficient (see ADR-0004's headless note, which that command's offscreen-only path doesn't share).

`play` makes no determinism claim of its own beyond what `Sim::step()` already guarantees (each tick is still a pure function of its inputs) — the wall-clock accumulator pacing around it, and live human keyboard input, are both inherently non-reproducible. A `play` session isn't captured into a recording: recordings are written by hand or by a tool ([ADR-0091](docs/decisions/0091-input-in-recordings-spans-of-held-keys-and-motion-by-tick.md)'s "revisit when").
