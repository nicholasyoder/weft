# ADR-0101: The ground underfoot read on the CPU, and footsteps by clip event

- **Status**: accepted
- **Date**: 2026-12-31

## Context

The hiker walks in silence. Since [ADR-0100](0100-a-state-machine-as-data-speed-blends-and-clip-events.md) a tick knows which foot came down; a footstep also needs to know what on. The trail's ground is a `Terrain` painted with four layers by masks ([ADR-0070](0070-heightmap-terrain-with-blended-ground-layers.md)), and only the renderer's shader ever read them: the collider is one surface, and a layer had no name to say what it is.

A step also has to vary. The same clip twice running is heard as a machine, and a run should be louder and quicker than a walk. One-shots could only change volume.

## Decision

### `engine_physics::ground_at(world, resources, x, z)`

Any system can ask what the ground is at a point: the highest terrain there, its height and normal, each layer's share (`weights`), the layer with the most, and its `surface`. `None` is off every terrain.

- **A layer is named by the scene**: `TerrainLayer.surface = "leaves"`, optional, free text. The engine gives no meaning to it. Layers may share a name, and their shares add up.
- **The shares are the shader's**: the same bilinear read of the mask and the same `height_blend` edge, with the layers' own relief taken as level. The shader's relief moves an edge stone by stone, by centimetres, under what a shoe covers; matching it would mean decoding every layer's textures on the CPU.
- **It lives in physics**, beside the terrain collider whose heights it reads by the same code, and fails with the same codes. Heightmap and masks are read from the store at the first call and kept in `Resources`, one byte a texel (the trail's three masks, 6 MB).

### `Footsteps`, beside the `Animator`

```toml
[entity.components.Footsteps]
feet = { foot_down_left = "Bip01 L Toe0", foot_down_right = "Bip01 R Toe0" }
surfaces = { leaves = ["<hash>", "<hash>"], stone = ["<hash>", "<hash>"] }
default = "stone"
pace = [0.5, 3.0]        # the ground speeds volume and pitch go between
volume = [0.18, 0.5]
pitch = [0.96, 1.04]
vary = [0.15, 0.06]      # how far each step strays from that, as shares
landing = 1.5
```

The system `footsteps`, after `animation` and before `audio`, queues one one-shot for each of `feet`'s events fired this tick, at that joint as posed after foot IK. It plays one of the surface's clips, never the one just heard. A foot more than 0.3 m from the terrain is on something else (a rock, a log), and that, like a surface with no clips, is the `default`. Coming down after at least 0.15 s in the air is one sound between the feet, `landing` times as loud, and steps within 0.15 s of it are part of it. The randomness is the sim's, so a recording sounds the same every time, and the last step is in the dump.

It's a component and a system of the engine, not the hiker's code: nothing in it is about a hiker, and the game stays without code of its own.

### `SoundEvent.speed`

How fast a one-shot plays, and so its pitch: 1 as recorded. `play` sets it on the device and `mix` resamples by the same factor.

### The hiker's sounds

Five steps for each of the four grounds, cut from three CC0 recordings on Freesound (`games/hiker/assets-src/audio.toml`), and the trail's wind and its `Breeze`. `direct.py` gained `from = "<id>"`, so many clips share one download.

## Alternatives considered

- **Reading the ground back from the GPU**: a frame late, none in a headless run, and not deterministic.
- **A collider per surface, or a material on the collider**: right for floors and rocks, and may come. It can't say where a painted path fades into leaves.
- **Baking a "surface map" at import**: one more asset to keep in step with the masks it's made from.
- **Blending the sounds of the two layers at an edge**: two steps at once sound like two people. The larger share wins.
- **Footsteps in a script**: a script sees events a tick late, has no joint positions and can't ask the ground.

## Consequences

- Any system has the ground's material: dust, footprints or slower walking on scree can use it.
- `footsteps` reads masks and the skeleton in every command, `test` and `inspect` included, so a store without them fails there; clips are read only by `mix` and `play`, as before. The hiker's tests import three committed gray masks (0.9 MB).
- Rocks, logs and stumps all sound of stone: they're colliders without a surface.

## Revisit when

- Something needs the surface of a collider that isn't terrain.
- A game asks about thousands of points a tick: each call looks through the scene's terrains again.
- A stone or root on the path is heard as wrong, which would want the layers' relief.
