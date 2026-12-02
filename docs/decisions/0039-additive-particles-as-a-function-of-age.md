# ADR-0039: Additive particles, evaluated on the CPU as a function of an emitter's age

- **Status**: accepted
- **Date**: 2026-12-02

## Context

Campsite M3's fire needs flames and sparks. Emissive embers (ADR-0037) and bloom (ADR-0038) are in place, but nothing in the 3D passes blends, and there was no way to put many small, short-lived glowing things in a scene. The [rendering design](../design/rendering.md#particles) had set the shape: a scene-authorable emitter whose particles are additive, camera-facing billboards, drawn after the opaque meshes with depth test and no depth write, and "a pure function of the emitter's parameters, its seed and its age", so a frame is reproducible from `(seed, ticks)` like everything else.

Constraints: `render` at a tick must be byte-for-byte reproducible, and `engine test` must hold. `inspect` should show the emitter, not thousands of particles. A game must be able to light the fire at runtime, and when it starts the particles should begin from nothing, not appear already mid-burn. One implementation for `engine render`/`weft_render`, a reused `RenderContext` and `engine play`, in the multisampled HDR target. All 15 existing goldens must stay byte-identical. Bad values fail loudly with a stable code, and the particle count has a sane cap. Sorted alpha blending, lit particles and GPU simulation are out of scope.

## Decision

- **`ParticleEmitter`**, a component on an entity with a `Transform` (only `position` is used). Required: `rate` (births per second) and `lifetime` (seconds). Optional: `lifetime_jitter` (`[0, 1)`, the fraction of `lifetime` each particle may lose), `seed`, `shape` (`point`, `disc` in the XZ plane, or `sphere`) with `radius`, `velocity` plus a per-axis uniform `velocity_spread`, constant `acceleration`, `color_start`/`color_end` (linear HDR radiance, default white to black so particles fade out), `size_start`/`size_end` (billboard width in meters, default 0.1), and an optional sRGB sprite `texture` (RGB times alpha multiplies the color; without one, a procedural soft disc `(1 − r²)²`). `deny_unknown_fields`.
- **Particles are a function of the component, not state.** Particle `i` of a run is born at `i / rate`, draws its spawn point, velocity jitter and lifetime from a SplitMix64 hash of `(seed, i, stream)` (integer-only, so it's the same everywhere), and is at `p0 + v t + a t² / 2` with color and size lerped over `t / life`. The renderer evaluates every live particle on the CPU in `extract_scene`, from births in `(age − lifetime, end)`, and uploads them as instances. Nothing is integrated step by step, so a frame depends only on the component values at that tick.
- **The run clock is component state, advanced by a system.** `age` (seconds since the run began), `emitting` (the switch a game flips), and `stopped_at` (the age at which emission stopped). The new `particles` system calls `ParticleEmitter::advance(dt)` each tick:
  - emitting: if `stopped_at` is set, the run restarts at `age = 0` and `stopped_at` is cleared; then `age += dt`;
  - not emitting: `stopped_at` is pinned to the current age the first time, and `age` keeps advancing only until the last particle has died (`stopped_at + lifetime`). A run stopped at age 0 never had a birth, so an emitter that starts idle stays perfectly still.
  
  So a fire authored with `emitting = false` and lit at tick N starts a fresh run then, and turning one off lets its live particles finish their lives. The renderer reads the same three fields: births happen in `[0, end)` with `end = age` while emitting and `stopped_at` after, and a switched-on emitter whose `stopped_at` is still set (a restart the system hasn't applied yet, e.g. a script lit it after the systems ran this tick) shows nothing rather than one pre-warmed frame. Authoring a non-zero `age` deliberately pre-warms, like `Animator.time`. Everything is in the dump, so `inspect` shows exactly where the run is and a dumped emitter loads back to the same frame.
- **Drawn last in the main pass.** After the opaque meshes and the sky (the sky would otherwise overwrite particles at the far plane), into the same multisampled `Rgba16Float` target, so the depth test is per sample and the particles reach the MSAA resolve, bloom and tone mapping like any other radiance. One instanced draw per emitter (six vertices from `vertex_index`, instance data `[center, width]`, `[rgb, textured]`), quads spanned by the camera's right and up vectors, no culling, depth compare `Less` without depth write, blend color `One + One`, alpha untouched. One bind group per sprite texture (an LRU like the other caches), one per-frame uniform, and a grow-only instance buffer rewritten each frame. With no live particles nothing is bound or drawn, so scenes without emitters render byte-identically.
- **Cap.** The scene's summed capacity, `floor(rate × lifetime) + 1` per emitter (a bound on how many can be alive at once, whatever the age), may be at most `MAX_PARTICLES` = 65 536; more is `RENDER_TOO_MANY_PARTICLES` with `context.particles`/`context.max`. Checked on capacity rather than the live count so a scene that's over fails on its first frame, not when its fire gets going.
- **Validation.** Every number finite; `rate`, `radius`, `velocity_spread`, colors, sizes, `age` and `stopped_at` non-negative; `lifetime` positive; `lifetime_jitter` in `[0, 1)`. Otherwise `RENDER_INVALID_PARTICLE_EMITTER` at render time, naming the field, with `context.entity`. A missing `rate`/`lifetime`, an unknown key or shape, a wrong type, or TOML `nan`/`inf` fail at load as `SCENE_COMPONENT_ERROR`, like every component.

## Alternatives considered

- **Stateful CPU simulation** (spawn particles into a buffer and integrate each tick). The usual approach, and needed for collisions or forces that depend on the particle's state. But the particle set becomes hidden state outside the ECS, `render` at a tick would have to replay every tick before it, and a reused render context would need to carry it between frames. Analytic particles under constant acceleration cover fire and sparks with none of that.
- **Particles as entities.** Determinism and `inspect` for free, but thousands of entities per fire, scene dumps that size, and per-particle systems. The design doc already ruled it out.
- **Evaluating particles in the vertex shader from the instance index.** No upload, and much larger counts. But the evaluation would then be GPU floating point (driver-dependent rounding in transcendental functions), harder to unit-test, and it's the "GPU simulation" the roadmap left for later. The CPU path is a few microseconds for a campfire.
- **Tracking the run by tick (an integer start tick) instead of an `age` in seconds.** Exact, but the renderer doesn't know the sim's tick or `dt`, and an `age` is what authors want to set for a pre-warmed emitter. An `f32` accumulated by the same operations every run is still deterministic.
- **Continuing the same run when re-lit** (skip births during the off gap). Keeps particles from the previous run that are still draining, but needs a list of on/off intervals in the component. Re-lighting a fire that's still dying out is rare; a restart drops the old run's last particles instead.
- **Applying the entity's rotation and scale to the shape and velocity.** Useful for a jet pointing sideways, but `velocity` is already authored in world space and nothing needs it yet.

## Consequences

- The new `render_particles` golden (256², night, bloom 0.06) shows a campfire-like fountain of flames over a disc with a few sparks, glowing into the dark, with a post in front hiding the fire's right edge. radv and lavapipe differ by at most 1 per channel.
- All 15 existing golden scenes render byte-identically at 256² and 64², on radv and on lavapipe, against the previous commit's binary.
- A scene needs `[[system]] name = "particles"` for its emitters to move; without it they're a frozen snapshot at the authored age (still rendered). Games built on `engine_cli::registry::systems()` get the system by name.
- No soft-particle depth fade, so a billboard crossing the ground or a wall shows a hard edge; keep flames' origins a little above the surface.
- Additive only: smoke (which darkens) can't be done yet.
- Two emitters with the same parameters and `seed` draw the same pattern; give each its own seed.
- `RenderContext` gains one pipeline per MSAA count, a bind-group cache and an instance buffer that grows to the largest frame seen (2 MiB at the cap).

## Revisit when

- Smoke or other non-additive particles are needed: sorted alpha blending, shared with the transparency item.
- Particles need to interact with the world (collide with the ground, be pushed by wind fields), which can't be written as a closed-form function of age: move to a stateful simulation then, kept out of the dump.
- Counts approach the cap or the CPU evaluation shows in a profile: evaluate in a compute or vertex shader.
- Soft particles: when the depth pre-pass lands (SSAO wants it too), fade billboards near opaque depth.
- A game needs re-lighting to keep the previous run's draining particles, or emitters oriented by `Transform.rotation`.
