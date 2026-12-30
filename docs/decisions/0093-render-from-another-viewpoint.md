# ADR-0093: Render from another viewpoint (`--camera`)

- **Status**: accepted
- **Date**: 2026-12-30

## Context

Hiker P22: in a third-person scene (`games/hiker`), the single `Camera` entity carries `ThirdPersonCamera` and always sits behind the character. Rendering a recorded walk or turn (`hiker render --recording recordings/walk.toml --ticks N`) therefore shows the hiker from behind in every frame: a turn reads only as the world turning, and foot placement on a 28% slope (hiker P5) cannot be judged from the side. Until now, rendering from another angle required making a scratch copy of the scene with `ThirdPersonCamera` removed and a hand-placed camera written in.

The same need shows up across slices (alley P56: auditioning a spot without a scratch scene) and in multi-camera scenes (choosing one named camera without triggering `RENDER_MULTIPLE_CAMERAS`).

## Decision

### `RenderCamera` in `engine-render`, without mutating the world

`engine_render::RenderCamera` is an optional viewpoint override passed through `RenderContext::set_camera(Option<RenderCamera>)` and `FrameRepeat.camera`:

- **`None`** (the default): unchanged. A scene with zero `Camera` entities fails with `RENDER_NO_CAMERA`; more than one fails with `RENDER_MULTIPLE_CAMERAS`. Every existing render is byte-identical.
- **`RenderCamera::Named(name)`**: selects the `Camera` entity whose `SceneName` equals `name`, even when the scene contains multiple `Camera` entities. Missing or duplicate names fail with `RENDER_UNKNOWN_CAMERA` (`context`: `camera`, `available`).
- **`RenderCamera::View { position, target, relative_to, fov_y_degrees }`**: renders from `position` looking at `target`, without touching any entity in `world`:
  - **Optical and post-processing inheritance**: copies `exposure`, `tonemap`, `msaa`, `bloom`, `near`, `far`, `shadow_distance`, and `fov_y_degrees` (unless overridden) from the scene's camera (sorted deterministically by entity id if multiple; standard `Camera` defaults — 45° FOV, 0.1..100 m, AgX, 4× MSAA — if the scene has no camera). This keeps exposure and draw distance faithful on scenes like `hiker` (`exposure = -0.9`, `far = 500.0`) while also permitting rendering a camera-less scene with an explicit viewpoint.
  - **`relative_to`**: when set, looks up the unique entity with that `SceneName` and a `Transform`, and adds its final `Transform.position` to both `position` and `target` in **world space** (ignoring the anchor's rotation). A side view therefore tracks a walking character up the hillside at any tick without requiring an `inspect` lookup first, while staying at a fixed world compass heading so turns read clearly as the character turning. Missing or duplicate anchors fail with `RENDER_UNKNOWN_CAMERA` (`context`: `relative_to`).

### One CLI/MCP surface (`render --camera` / `weft_render`'s `camera`)

- **`RenderRequest.camera: Option<CameraParam>`** accepts either a string or a structured object:
  - Named camera entity: `--camera side_cam` / `"camera": "side_cam"`.
  - Shorthand string (both CLI and MCP): `[entity:]px,py,pz@tx,ty,tz[@fov]`, e.g. `--camera hiker/body:2.8,1.2,0@0,0.9,0` or `--camera -2.5,2,4@0,0,0@45` (`allow_hyphen_values = true` on clap so leading negative coordinates parse cleanly).
  - Structured object (MCP and CLI JSON string): `{"position": [x, y, z], "target": [x, y, z], "relative_to": "...", "fov_y_degrees": 45}`.
- Validation runs in `ops.rs` and `engine-render`, so CLI and MCP share one error contract (ADR-0081): malformed specs, non-finite values, `position == target`, or `fov_y_degrees` outside `(0, 180)` fail with `RENDER_INVALID_CAMERA` (`context.entity = "<camera>"`).
- `render`'s JSON response adds `"camera"` only when an override was given, serialized in canonical form (`"name"` or `{"position": ..., "target": ..., ...}`), keeping default responses unchanged and CLI/MCP responses identical.
- Like `--detail` (ADR-0092), `--camera` is a render-only setting, not a scene key or part of the world dump.

## Alternatives considered

- **Named cameras in the scene only.** Clean for fixed viewpoints, but doesn't solve judging a walking character at arbitrary ticks along a 550 m trail without editing the scene file to add cameras along the path.
- **Mutating `sim.world` in `engine-cli` before calling `engine-render`.** Would require despawning other cameras or stripping controller components, and wouldn't let a Rust caller render multiple viewpoints of one world on a single `RenderContext` without mutating the world.
- **Rotating `relative_to` offsets by the entity's `Transform.rotation`.** Would spin the camera along with the character during a turn-in-place or walking turn — reproducing the exact problem P22 was filed to fix. World-space translation keeps turns immediately readable.
- **Separate CLI flags (`--camera-pos`, `--camera-target`, `--camera-fov`, `--camera-relative-to`).** Fragments one concept across four flags and complicates mutual exclusion with a named camera; one `camera` parameter mirrors `detail` (ADR-0092) and keeps `parity.rs` uniform.

## Consequences

- Any scene or recording can be rendered from a side, front, overhead, or named camera without creating a scratch scene: e.g. `hiker render --recording recordings/walk.toml --ticks 112 --camera hiker/body:2.8,1.2,0@0,0.9,0 --to side.png`.
- New error code: `RENDER_UNKNOWN_CAMERA` (`context.camera` + `context.available`, or `context.relative_to`).
- `FrameRepeat` drops `Copy` (remains `Clone`) because `RenderCamera` holds `String`.
- Existing renders without `--camera` are byte-identical.

## Revisit when

- `mix` wants the matching listener override (alley P56): mirror this shape on `mix --listener` / `weft_mix`.
- A caller wants to override optical/post settings (`exposure`, `near`, `far`, `tonemap`) per render without editing the scene: extend `CameraViewSpec` / `RenderCamera::View` with optional fields.
- A caller wants entity-local camera offsets (e.g. an over-the-shoulder angle that turns with the character): add an opt-in frame mode alongside world-space `relative_to`.
