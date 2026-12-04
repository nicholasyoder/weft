# ADR-0062: Spatial audio: one placement function for `mix` and `play`, heard from the camera

- **Status**: accepted
- **Date**: 2026-12-04

## Context

Every sound so far was unplaced: heard dead centre at its authored volume (ADR-0016). The campsite's birds can't come from the trees and its crackle is as loud from across the clearing as from the pit (*campsite P25*). Alley M3 wants sound placed in the space: the city through the gate, the aircon units' hum, the lamps' buzz.

ADR-0016's "revisit when" pointed at kira's spatial tracks (a listener plus one spatial sub-track per emitter, with kira attenuating and panning). The constraint that shaped ADR-0016 still holds: `engine mix` renders through its own `Mixdown`, because kira exposes no way to read its rendered samples back, and `mix` must be byte-for-byte deterministic. So whatever `play` does, `mix` has to reproduce without kira's runtime.

## Decision

### One function places a sound, and both backends apply its result

`engine_audio::hear(listener, position, spatial) -> AudioHeard { gain, pan, distance }` is the only spatial math. `audio_step` calls it every tick for every placed voice and hands the result to the backend:

- **`play`**: a placed sound is an ordinary kira sound on the existing tracks. Its volume (`volume * gain`, in decibels) and panning are set at start and then tweened linearly over each tick's `dt` (`StaticSoundHandle::set_volume`/`set_panning`).
- **`mix`**: `Mixdown::play_placed`/`place` keep the same two values per voice and ramp them across the tick's samples the same way kira tweens them: the gain in decibels, the pan linearly, landing on the target at the tick's last sample. The pan is applied with `kira::Frame::panned`, kira's own panning law (equal power, unity per channel at centre), so the two paths don't only share the inputs but the same stereo formula.

The ramp removes the zipper noise a per-tick step would cause on a moving source or a turning head. A new voice starts at its place, with no ramp in.

kira's spatial tracks were not used. Their attenuation and panning are kira internals the offline mixer would have to reimplement and keep in step, and each emitter needs its own track, which one-shots fired from anywhere would make awkward. Applying our own gain and pan through kira's ordinary per-sound volume and panning keeps one implementation of the math.

### The listener is the scene's camera

The listener is the one `Camera`: its `Transform.position`, facing `Camera.target`, with world +Y up. A camera is how the player is in the scene already (the first-person rig moves it), so a scene needs nothing extra to be heard. A placed sound in a scene with no camera fails with `AUDIO_NO_LISTENER`, and with several with `AUDIO_MULTIPLE_LISTENERS`, the same "exactly one" rule `render` applies, rather than guessing. A scene with no placed sounds never looks for a camera.

To let `engine-audio` read it without depending on the renderer, `Camera` (with `Tonemap` and its defaults) moved to `engine-types`, the crate that exists for exactly this producer/consumer sharing. `engine_render::Camera` re-exports it, so nothing else changed.

Stereo has no front and back: the pan is the source's offset along the listener's right, over its distance. A sound straight behind is centred, as one in front is. Height counts in the distance but not the pan.

### `AudioSpatial` places an entity's sounds

`AudioSpatial { min_distance = 1, max_distance = 50, rolloff = "inverse" | "linear" }` on an entity with a `Transform` places:

- its looping **`AudioSource`**, which follows the entity's `Transform` every tick;
- its **one-shots** (`engine.play_sound`, or a system pushing a `SoundEvent`), which play where the entity is when they fire and stay there while the listener moves. A system can place a one-shot elsewhere with `SoundEvent.position` (the campsite's birds do), attenuated by the entity's `AudioSpatial`, or the default.

The gain is `1` within `min_distance` and `0` at and beyond `max_distance`. `linear` is a straight line between them; `inverse` is `min/d`, lowered just enough to meet zero at `max_distance`: `(min/d − min/max) / (1 − min/max)`. That's within a few percent of the physical inverse-distance law while `max` is well beyond `min`, and, unlike a clamped inverse law, has no step to silence at `max_distance`. The pan divides by `max(distance, min_distance)`, so a source the listener walks through eases across the centre instead of jumping from ear to ear. A bad range (`min_distance <= 0`, `max_distance <= min_distance`, non-finite) fails the load with `SCENE_COMPONENT_ERROR`; an `AudioSpatial` source with no `Transform` fails with `AUDIO_SPATIAL_WITHOUT_TRANSFORM`.

A placed sound is mixed down to mono before it's panned (cached once per clip): panning a stereo recording would drop half of it, and a placed sound is one point.

### `inspect` shows how a placed source is heard

`audio_step` writes **`AudioHeard { gain, pan, distance }`** on every playing `AudioSource` that has an `AudioSpatial`, in every command, with or without a backend, like `SoundsPlayed`. So `inspect` shows it, `engine test` diffs it, and a scene's placement can be checked without listening. Placed one-shots aren't dumped; `SoundsPlayed` already records that they fired.

## Alternatives considered

- **kira's spatial tracks for `play`, our own math for `mix`.** Two implementations of attenuation and panning that would drift; `mix` would stop being a faithful offline render of `play`.
- **Our own per-channel gains (left, right) instead of gain plus pan.** Live, kira only takes a volume and a panning per sound, so the shared result has to be expressed in those terms anyway; using kira's panning law in the mixer as well keeps them the same.
- **A separate `AudioListener` component.** More to author for no current need; every scene that renders already has its one camera. If a game ever wants to hear from somewhere other than the camera (a third-person camera hearing at the character), a listener component that overrides the camera is the natural addition.
- **A one-shot following its entity.** A one-shot is short and usually fired at a place (a footstep, a pickup); following the entity would also have meant the birds' single entity dragging every earlier call along when it moved for the next.
- **Fields on `AudioSource` instead of a component.** One-shots have no `AudioSource`, and the same placement applies to both.

## Consequences

- `engine-types` holds `Camera`/`Tonemap`; `SoundEvent` gained `position`.
- New components `AudioSpatial` (authored) and `AudioHeard` (computed), and codes `AUDIO_NO_LISTENER`, `AUDIO_MULTIPLE_LISTENERS`, `AUDIO_SPATIAL_WITHOUT_TRANSFORM`.
- Unplaced sounds are rendered exactly as before: the golden WAV is unchanged.
- A one-shot from an entity that despawns the same tick (a pickup's sound before its `engine.despawn()`) is unplaced: `audio_step` reads the entity's place a tick later (ADR-0016's one-tick latency) and it's gone. Placing it needs `SoundEvent.position`, which Lua doesn't expose yet.
- The live ramp follows wall-clock tweens of each tick's `dt`, so `play` and `mix` agree on every tick's target, not sample for sample within a tick, which `play` never claimed (ADR-0010).
- No occlusion, reverb, doppler or front/back cue (HRTF). Those are further audio backlog work, if a slice asks.
- The campsite places its crackle in the fire pit and its birds' calls in the trees around the clearing. The wind stays unplaced, as an ambient bed.

## Revisit when

- A game wants to hear from somewhere other than the camera, or has several cameras.
- Walls should muffle sound (occlusion), or a space should sound like itself (reverb sends per area).
- Lua scripts need to place a one-shot themselves (`engine.play_sound` with a position).
- Many placed voices make the per-tick placement or the mixer's linear voice lookups show up in a profile.
