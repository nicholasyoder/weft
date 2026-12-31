# ADR-0099: Animation layers, and additive clips

- **Status**: accepted
- **Date**: 2026-12-31

## Context

An `Animator` plays one clip, with a crossfade when it changes ([ADR-0087](0087-one-animator-per-skeleton-and-clips-by-name.md)). So the hiker could look around only by standing still to do it, and its chest was as still over a walk as the walk's author left it (*hiker P4*). Each combination would have needed a clip of its own.

## Decision

### `Animator.layers`: clips laid over the animator's own

```toml
layers = [
  { clip = "breathe", mode = "additive", joint = "Bip01 Spine1" },
  { clip = "idle_look", mode = "additive", joint = "Bip01 Spine1", pause = 14.0, time = 8.0 },
]
```

- **`clip`** is a key of the animator's `clips`. Writing another crossfades to it over the layer's `fade`.
- **`mode`** is `"replace"` (the default: the clip's pose in place of what's under it) or `"additive"` (what the clip has done since its own first frame, on top of what's under it, turned in the parent joint's space).
- **`joint`**, optional, limits it to one joint and everything below it, by name ([ADR-0098](0098-joint-names-and-attachment-to-a-joint.md)).
- **`weight`** (0–1, 1 by default) is how much shows; a change takes `fade` seconds from none to all (0, the default, cuts). `shown` is where it has got to.
- **`speed`, `looping`, `time`** are the layer's own; `playing = false` on the animator stops the layers too. **`pause`** rests a looping clip on its last frame for that many seconds before it goes round again, so a look around comes now and then and not end to end.

Layers go on in order, each over the ones before, after the animator's clip and crossfade and before `FootIk`. What `AttachedTo` holds and what `PosedBy` follows come after both, so they have the layers in them the same tick.

### A layer never moves the figure

The skeleton's first root joint, which carries the ground motion ([ADR-0088](0088-root-motion-extracted-at-import-and-carried-by-the-body.md)), is left as it is whatever the layer's clip does to it or `joint` says, and `RootMotion` is the animator's clip's alone. A layer can therefore not slide planted feet through the body, or change where a walk goes.

### Without layers nothing changes

An empty list isn't dumped, and the pose goes through the same arithmetic as before. The recorded walk's dumps at four ticks had the same SHA-256 from the build before this and the build after. A layer with none of it showing leaves the pose alone bit for bit as well.

### Failures

- `SCENE_COMPONENT_ERROR` at load, `SCRIPT_COMPONENT_ERROR` from a script: a clip the set lacks (`layers[0]: ... no clip named 'run'`), a `weight` or `shown` outside 0–1, a negative or non-finite `fade` or `pause`, a non-finite `speed` or `time`, an empty `joint`, another `mode`, an unknown key.
- During a tick, with `context.entity` and the layer's place in the list: `ANIMATION_UNKNOWN_JOINT`, `ANIMATION_UNKNOWN_CLIP`, and `ANIMATION_INVALID_LAYER` for the load's checks on a layer written by a Rust system.

## The hiker's two

- **Breathing**: Rocketbox's `m_idle_breathe_01`, 2.7 s, 11 KB stored. Of the three it's the one that loops exactly and only breathes; `02` and `03` shift the weight and sway the head by 10–15°, which over a walk would be a second gait.
- **Looking around**: `idle_look`, already imported. It starts and ends in the idle's stance, so as an additive clip it's nothing at both ends and can pause there.

Both from `Bip01 Spine1` up. On this rig the thighs hang from `Bip01 Spine`, so a joint lower would have moved the legs.

## Alternatives considered

- **Baking the difference at import**, a clip stored as additive. Saves a subtraction per joint, but needs a flag at import, another stored form, and a second blob for a clip used both ways, as `idle_look` could be.
- **Differences from the skeleton's rest pose.** The rest is arms-out, so every idle clip would add its whole stance.
- **Differences from a named reference clip.** More general, but both clips here are right against their own first frame.
- **A weight per joint** instead of one joint's subtree. Smoother at the mask's edge, but 80 numbers to write. An additive layer has no seam, and nothing replaces half a body yet.
- **A layer as its own component or entity.** Order would have needed stating elsewhere, and a clip name is only meaningful beside the `clips` it's in.
- **A script that sets a layer's weight every few seconds**, rather than `pause`. It works, but a figure's idle habits would then need code in every game.

## Consequences

- A script that returns `layers` replaces the whole list, as with any field ([ADR-0080](0080-live-component-edits-rebuilt-in-place.md)), the layers' clocks with it unless it copies them.
- Each layer costs one more sampling of its clip a tick, two while it crossfades and two when additive.
- A replacing layer over a gait shows a seam at its `joint`. A `weight` below 1 softens it.
- The breathing is the same standing and running. A `Locomotion` that sets its speed or weight by the gait is left for when it's missed.

## Revisit when

- A held prop needs an arm posed over the walk (*hiker P6*'s pole): the first `"replace"` layer in use, and whether one joint's subtree is mask enough.
- Something has to happen when a layer's clip ends, or a foot comes down: events are still open in *hiker P4*.
