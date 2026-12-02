# ADR-0041: Scene settings in the world dump, always present and in full

- **Status**: accepted
- **Date**: 2026-12-02

## Context

The world dump (`engine_core::inspect`) is what `engine inspect`, `run`'s `world`, `test`'s determinism diff, `replay` and their MCP tools all print. Until now it held `tick`, `seed` and the entities. `[environment]` and `[audio]` are loaded into `Resources` entries (`EnvironmentSettings`, `AudioSettings`), not entities, so they were invisible. Since ADR-0040 a game system writes `EnvironmentSettings` every tick (a day cycle ramping `map_blend`), so this was no longer just a static-config gap:

- An agent inspecting a scene couldn't see the time of day it was debugging. The fade showed only in renders.
- `engine test` couldn't catch a system writing the environment nondeterministically. The two runs' dumps were equal, while their renders differed.

On 2026-12-02 the user asked for whatever is best long-term, and the decision was to put the environment in the dump.

What exists: `Sim::new` seeds both `AudioSettings` and `EnvironmentSettings` for every sim, scenario or scene, and `engine_scene::load` overwrites them from the tables. The renderer re-reads `EnvironmentSettings` each frame (ADR-0040), and `audio_step` re-reads `AudioSettings` each tick. Both are runtime-mutable from Rust systems. Other resources (`Input`, `MouseDelta`, `AssetsDir`, physics and audio state, the joint palette) are engine plumbing: live input, paths, or caches derived from components. They aren't authored by a scene table. `[meta] dt` is a `Sim` field, not a resource, and systems can't change it.

Recordings (`Recording`, version 1) store only the source, seed, ticks and `dump_every`, never a dump. Replay re-runs the source and dumps afresh.

## Decision

`engine_core::inspect::sim_to_json(&Sim, seed, dumpers)` replaces `world_to_json(&World, tick, seed, dumpers)`. The rename is deliberate: a caller that used to dump only the world gets a compile error instead of silently missing the settings. The dump gains two top-level keys:

```json
{
  "tick": 21, "seed": 1, "entities": [ ... ],
  "environment": {
    "sky_color": [0.3499999940395355, 0.44999998807907104, 0.6000000238418579],
    "ground_color": [0.25, 0.2199999988079071, 0.18000000715255737],
    "intensity": 0.3499999940395355,
    "map": "fb26…63a4", "map_intensity": 1.0, "map_rotation": 0.0, "map_lighting_clamp": 16.0,
    "map_b": "f317…0ea6", "map_b_intensity": 1.5, "map_b_rotation": 45.0, "map_b_lighting_clamp": 16.0,
    "map_blend": 0.5
  },
  "audio": { "master": 1.0, "music": 1.0, "sfx": 1.0 }
}
```

- **`environment` is `EnvironmentSettings`, with field names exactly as in `[environment]`.** `audio` is `AudioSettings`, as in `[audio]`. Both derive `Serialize` in `engine-types`.
- **Always present, every field, defaults included.** That includes scenarios and scenes with no table. An absent map is `null`. The shape never depends on what the scene happened to author, so an agent can read `world.environment.map_blend` without checking for it first. Fields that the active mode ignores (the hemisphere colors beside a `map`) are still dumped: they are real state that a system could write and that would matter if the map were cleared, so the determinism diff should cover them.
- **Values are serialized like components.** `f32` widens to `f64` (so `0.35` reads `0.3499999940395355`, as `Camera.near` already does), and a non-finite value becomes `null`. A system writing NaN still fails at render with `RENDER_INVALID_ENVIRONMENT`.
- **`audio` is in because it's the same mechanism.** It's a scene table loaded into an always-present resource that a system can change and an output (`engine mix`) reads every tick. Leaving it out would recreate the same blind spot for mixer volumes.
- **Nothing else is.** Not the other resources (not scene-authored, and mostly derived or live), and not `dt` (not a resource and not mutable; `tick` and `seed` already pin the run).
- **Round trip, matching components.** A dumped component goes back into a scene after its `null` fields are dropped (TOML has no null). The environment works the same way, with one extra rule. With a `map`, the hemisphere keys must be dropped too, because ADR-0031 rejects them beside a map as silently unused. The loader's exclusivity checks stay as they are, since they catch real authoring mistakes. `the_dumped_environment_round_trips_into_a_scene` proves a mid-fade dump reloads to the identical settings.
- **No recording version bump.** Recordings embed no dumps, so every existing recording loads unchanged. Replaying one prints the new keys, the same as `inspect`.

## Alternatives considered

- **Emit `environment` only when the scene has an `[environment]` table.** That's the scene file's view, not the sim's. A scenario's defaults, or a system's writes in a scene without the table, would vanish. Agents would also need a presence check before every read. Rejected.
- **Dump only the keys valid for the active mode**, so the dump is directly pasteable as `[environment]`. The shape would change whenever a system sets or clears a map, and inert fields that a nondeterministic system writes would escape `engine test`. A stable shape is worth more than a recipe-free paste.
- **Relax the loader to accept the dumped form** (hemisphere keys beside a map). That would undo ADR-0031's "a key that does nothing fails" rule, just for a convenience.
- **A generic `resources` object that dumps every resource with a dumper registry**, like components. Most resources aren't serializable state (caches, handles, live input), and a registry would be machinery for two entries. If a third scene-authored resource appears, it gets a key the same way.
- **Nest the settings under a `resources` or `scene` key.** It's one more level for no gain. `environment`/`audio` mirror the scene file's own top-level tables.

## Consequences

- `inspect` output changes for every scene and scenario. It gains two keys, and the entities are unchanged. No golden JSON fixtures existed, and every existing test that reads `entities` still passes.
- A day cycle's `map_blend` (and anything else it writes to the environment or mixer) is visible at the exact tick, through the CLI and MCP alike, and `engine test`/`weft_test` fail if it's nondeterministic. ADR-0040's "`inspect` doesn't show the environment" consequence no longer holds.
- Every dump is about 600 bytes bigger, and so is each `replay` snapshot.
- Game code that serializes a world itself must use `sim_to_json`.

## Revisit when

- Another scene-level table becomes a resource (fog, a wind field, a time-of-day resource of the engine's own). Give it a key the same way, and consider the generic dumper registry once there are more than a handful.
- Dumps get large enough that the settings' fixed cost matters (it won't next to entities).
- Lua scripts get resource access (ADR-0040's follow-up). The script host's own entity view may then want the same settings.
- `dt` becomes mutable or per-system. Then it belongs in the dump too.
