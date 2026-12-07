# ADR-0074: Grounded placements, settled on the terrain at load

- **Status**: accepted
- **Date**: 2026-12-07

## Context

The trail's M1 play-test found a number of trees floating, not reaching into the ground (*trail P8*). The scene had no way to put anything on the ground: `assets-src/hillside.py` placed each fir, rock, log and plant by its origin at the ground's height under it (on the same triangles the engine draws and collides with, [ADR-0070](0070-heightmap-terrain-with-blended-ground-layers.md)), sunk by `0.5 · tan(slope)`, and wrote the height into `scenes/hillside.toml`.

The suspects were the generator's sink, the firs' root flares, levels of detail or impostors placing the base differently from the full mesh, and terrain levels chosen by the distance to a chunk's centre, so that near ground draws coarser than the collider ([review](../reviews/2026-12-05-engine-review.md#4-performance-on-the-per-frame-and-per-tick-paths) 4.4). Measured:

- **The firs' root plates are tilted.** `fir_tree_01`'s three trees are scans standing on a disc of roots and litter ~1.5 m across that rises ~0.25 m toward the model's −Z, about 15° off level. The origin is at the low side. Placed upright with a random turn, the high side floats wherever the slope doesn't happen to match. At its rim (per 10° around the trunk, the lowest point of the plate's outer third), the median fir floated 9.6 cm, 676 of 1,399 over 10 cm and 48 over 20 cm, on level ground as much as on the slopes. Rendered from the side, a fir on level ground shows a slab of roots with its shadow under it ([before](../../games/trail/screenshots/2026-12-07-floating-fir.jpg)); on a 20° slope the plate juts out over the downhill ground ([before](../../games/trail/screenshots/2026-12-07-floating-fir-slope.jpg)). This is the cause.
- **The sink** is a guess that knows nothing of each asset's footprint. It hid some of the tilt on slopes turned the right way and added burial on the others.
- **Terrain levels** are not the cause. Replaying the renderer's choice in Python (the chunks' errors, bands and spheres), with a camera 4 m from each fir the drawn ground under its base is within 1.8 cm of the collider, within 3 cm at 20 m and 5 cm at 40 m, sub-pixel at that distance. Review 4.4 stays a level-selection item for the frame-rate work, not a placement one.
- **Levels and impostors** are not the cause. A fir's trunk has no mesh levels (it switches straight to the impostor), and the twigs' pruned levels don't touch the base. A fir rendered on a flat plane as a mesh at 50 m and as an impostor at 100 m, at the same pixels per metre, puts its base within a pixel (~5 cm) in both.

So the scene format was missing what the roadmap item guessed: a way to say "this sits on the ground", resolved by the engine from the scene's terrain. And it has to know the thing's underside, not just its origin, because the assets' bases aren't flat or level.

## Decision

**A `Grounded` component, settled at load.** On an entity, a prefab instance or a part placing a prefab:

```toml
components.Grounded = { feet = [[0.4, 0.15, -0.3], ...], sink = 0.03, align = 0.0 }
```

- `feet` are points in the placement's own space (scaled and turned by its `Transform`), the parts that must reach the ground. The origin by default; 1 to 64 of them.
- The placement's height becomes the one at which every foot is at or below the ground and the one that would float most is exactly `sink` below it. Its x, z, turn and scale are kept, and the height it was written with is ignored.
- `align` (0 to 1, 0 by default) first tilts the placement's up toward the ground's normal, the mean of the triangle normals under its feet: 1 lays a log along the slope.

**It's a placement, like `Transform`.** A multi-part instance can set it, which other components can't ([ADR-0035](0035-load-time-prefabs.md)), and a part override can't. Prefab expansion layers it through the placement frames: field by field, outer frames winning, so a prefab's own `Grounded` is the default its placements override; and anchored at the innermost frame that sets it. Each entity the placement spawns carries that frame's composed `Transform` as a `GroundAnchor`, and settling moves every one of them with it, so a fir's meshes and its trunk collider stay together.

**Settled after loading, before the first tick.** `engine_scene::settle_on_ground(&mut Sim, path)` reads each `Terrain`'s heightmap from the store in `AssetsDir`, grounds every foot on the highest terrain under it (in the terrain's own frame, so a moved and turned terrain works), and writes the `Transform`s. The CLI's scene build (every batch command, the MCP tools, `package`'s tick-0 dump) and `play` call it after inserting `AssetsDir`. Rust code that loads a scene with `engine_scene::load` calls it itself; the trail's walk tests do. Settling consumes `Grounded` and `GroundAnchor`, as expansion consumes a prefab: the world, and so `inspect`, has the settled `Transform`s only, and settling twice changes nothing.

**Failures** are structured, naming the entity: `SCENE_GROUND_NO_TERRAIN`, `SCENE_GROUND_OFF_TERRAIN` (`context.point`, the foot's x and z), `SCENE_GROUND_HEIGHTMAP_ERROR` (`context.terrain`, `hash`, `cause`), and from Rust `SCENE_GROUND_NO_ASSET_STORE`. A bad field is `SCENE_COMPONENT_ERROR` at load, a part override `SCENE_PREFAB_INSTANCE_ERROR`, and a `Grounded` without a `Transform` `SCENE_MISSING_COMPONENT`.

**The trail** writes its feet from the meshes. The generator reads the kits' glTFs (the same files the fetch imported; a kit prefab's space is its node mesh's own) and takes as feet the lowest point in each cell of the footprint, near the bottom: 25 cm cells within 0.75 m for a fir's root plate (up to ~30 feet), 30 cm cells within 0.9 m for a stump's rim, the length of a log, a boulder's base. Saplings and ferns get a ring of four. Each variant is a small prefab carrying its `Grounded` and collider (`fir_a`, `rock07`, `log`, `stump`), placed at a height of 0. On a slope of 6° or more, a fir is turned so its plate falls downhill, give or take 40°, which fits it to the ground instead of burying its low side. After: no fir's rim floats more than 2.4 cm (between feet), buried no deeper than before (the deepest point of the rim at a median 23 cm, 21 cm before); see [after](../../games/trail/screenshots/2026-12-07-grounded-fir.jpg) and [after, on the slope](../../games/trail/screenshots/2026-12-07-grounded-fir-slope.jpg).

## Alternatives considered

- **Fixing only the generator**, by sinking each fir by its plate's rise. It knows the terrain already, so it could; but every scene placing things on a terrain by hand (or a scene edited after a heightmap changes) would have to do the same arithmetic outside the engine, and the scene couldn't say what it meant. The generator still computes the feet: the engine can't know which part of a mesh is its underside without reading the mesh, and a scene loads without reading meshes.
- **A footprint radius** instead of feet: sink by the ground's drop across a circle. It handles slopes but not a base that isn't level, which is this bug.
- **Feet computed by the engine from the mesh** (the lowest vertices, at load or at import). It would make every scene read every mesh at load, and the lowest vertices aren't always the contact: a stump's open underside, a fern's fronds. `engine import --kit` could suggest feet in a kit's comments one day.
- **Settling in a system on the first tick.** The tick-0 dump, `package`'s asset scan and physics' first registration of fixed bodies would see unsettled placements, and a fixed body's `Transform` can't move after its first tick ([ADR-0059](0059-moving-doors-kinematic-bodies-follow-their-transform.md)).
- **Settling inside `engine_scene::load`.** It has no asset store; its signature would change for every caller, most of which never ground anything.
- **Keeping `Grounded` in the world** after settling, so `inspect` shows the feet. The trail's dump went from 36 MB to 72 MB with every leaf's copy, for data that's in the scene file.
- **Leaning the firs to fit their plates to the ground.** The trunks would lean.
- **Fixing review 4.4 here** (choosing terrain levels by the distance to a chunk's box). It would change nothing measurable under the trees; it stays with the frame-rate work.

## Consequences

- Anything can stand on a terrain from a scene file, and moving a placement or changing the heightmap keeps it on the ground without re-running a generator.
- A thing that floats is now a wrong `feet` list, which can be checked against the mesh in a test, not a wrong number baked into a scene.
- Loading a scene with `Grounded` reads the terrain's heightmap once more (physics reads it for the collider too). Settling the trail's 6,620 placements (14,037 entities) on its 641 × 801 samples takes ~40 ms in release, most of it decoding the heightmap.
- Settling is per entity and order-free, f32 throughout: deterministic like the rest of loading ([ADR-0073](0073-what-byte-for-byte-covers-sorted-lua-pairs-and-one-tick-number.md)).
- The settled height is measured along the terrain's own up, so on a terrain tilted off level it is approximate; no scene tilts one.
- A fir on level ground still buries the low side of its plate (up to ~0.25 m): the plate can't fit level ground without leaning the tree.
- The trail's prefab library grew a prefab per variant, and its entities a path segment (`firs/fir0123/tree/bark`, `firs/fir0123/trunk`).

## Revisit when

- A scene needs things on a mesh (a rock on a cliff, a lamp on a bridge), not only on a terrain: ground against colliders by ray-casting instead.
- Scattering moves to placements without an entity each (*trail P9*): the feet would be per instanced kind.
- Kits are imported often enough that hand-tuned underside rules in each generator repeat: compute suggested feet at import.
- A terrain is tilted, or the ground changes while the game runs (settled things would need to follow).
