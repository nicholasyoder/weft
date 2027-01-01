# Lake — vertical slice roadmap

A lake under a hillside, in first person: the fifth vertical slice, and the one the engine's [fluids](../../ROADMAP.md#fluids) are built for. Wave 3 made the lake, Wave 4 the stream that falls into it, and phase 118 had its water move by itself.

```
cargo run --release -p lake                            # play: mouse looks, WASD walks, click throws a stone, Esc quits
cargo run --release -p lake -- render --to shot.png    # one headless frame, 1280x720
cargo run --release -p lake -- render --recording games/lake/recordings/wade.toml --ticks 900 --to under.png
cargo run --release -p lake -- render --recording games/lake/recordings/climb.toml --to stream.png
cargo run --release -p lake -- play games/lake/scenes/liquids.toml    # water, blood and mud poured side by side
cargo run -p lake -- inspect --format json             # any `engine` subcommand, over the game's registry
python3 games/lake/assets-src/lake.py                  # make the assets again (needs numpy, Pillow and target/release/engine)
```

Nothing is fetched. `assets-src/lake.py` generates the ground, cliff, trees, reeds, pier, crates, textures, sky and sounds, and imports them into `assets/`, which is committed (11 MB). It writes `scenes/kit.toml`, the prefabs; `scenes/lake.toml` is written by hand. It empties `assets/` first.

The loop is the other slices' ([`games/README.md`](../README.md)): this file holds the milestones and the pain points, and [`/ROADMAP.md`](../../ROADMAP.md) is the only plan for engine work.

## Milestones

**Now:** M1 to M3 built on 2027-01-01. M3's water was approved that day from renders and film; the whole is to judge in play. Later work on fluids is listed in [`/ROADMAP.md`](../../ROADMAP.md#fluids).

### M1 — The lake

- **The shore** slopes gently to waist deep and then drops away, to 5.5 m in the middle. The player wades, and goes under about 13 m out.
- **What floats**: seven crates, four logs and three barrels, adrift, on the shore and on the pier, of different densities. `CharacterSettings.push` shoves them.
- **What sinks**: the hoist's boulder (`Hoisted`: hangs, falls, is hung up again) and thrown stones (`StoneThrower`, at most 16 at once). Both in `src/stones.rs`.
- **A light probe** over the lake holds the hills for what the water mirrors off screen.
- **Measured** (RTX 5000, 1280×720): 5.7 ms of GPU a frame at the shore, standing or with `--moving`; 4.7 under water, 6.3 with `--moving`. The water is 0.9–1.2 of it, and the terrain the most.
- **Screenshots** (`screenshots/`): [`overview`](screenshots/2027-01-01-m1-overview.jpg), [`wading`](screenshots/2027-01-01-m1-wading.jpg), [`splash`](screenshots/2027-01-01-m1-splash.jpg), [`waterline`](screenshots/2027-01-01-m1-waterline.jpg), [`underwater`](screenshots/2027-01-01-m1-underwater.jpg).

### M2 — The stream and the waterfall

- **The stream** runs 42 m down a gully through three rapids to a ledge, and falls 8.5 m into a pool of the lake. Its path, bed, banks and the cliff are the generator's (`REACHES`, `stream_path`, `cliff_mesh`).
- **What it carries**: two logs, a crate and a barrel (`Adrift`, in `src/stones.rs`). They go over the ledge and drift out. After 80 s, and when the player is 14 m from both ends, each is put in at the spring again.
- **The way up**: a path from the east shore to the stream, 35 s at a jog from the start. `recordings/climb.toml` walks it.
- **Spray, mist and wet rock** at the fall, spray at the rapids, and wakes behind whatever moves through the water (`Ribbon`).
- **Sounds**: the fall, the stream, the shore, splashes, plops and strides, all synthesised by the generator, and a hum with one's head under (`HeardUnder`, `src/underwater.rs`), when the rest is muffled.
- **The sun** now comes from behind the south-west shore, so the fall is lit.
- **Measured** (RTX 5000, 1280×720): 7.2 ms of GPU a frame at the shore, 7.0 with `--moving`, 3.9 close to the fall, 6.3 wading, 6.6 under water, 3.8 by the stream.
- **Screenshots**: [`panorama`](screenshots/2027-01-01-m2-panorama.jpg), [`waterfall`](screenshots/2027-01-01-m2-waterfall.jpg), [`stream`](screenshots/2027-01-01-m2-stream.jpg), [`over the ledge`](screenshots/2027-01-01-m2-over-the-ledge.jpg).

### M3 — Live water

- **The stream and the lake** are simulated on the GPU (`LiveWater` in `lake.toml`, [ADR-0116](../../docs/decisions/0116-live-water-shallow-water-round-the-camera-and-its-fall-in-three-dimensions.md)): water parts round the boulders, whitens in the rapids, leaves the ledge in lumps, and churns in a plunge pool that rings the lake. The `Stream` stays, for what it carries, its sounds and waders.
- **`scenes/liquids.toml`**: water, blood and mud poured over the same step in three trays ([ADR-0117](../../docs/decisions/0117-liquids-in-three-dimensions-one-solver-for-any-fluid.md)).
- **Measured** (RTX 5000, 1280×720, `--frames 30 --moving`): 8.8 to 9.3 ms of GPU a frame with the fall in view, 9.4 from the shore, 2.1 for `liquids.toml` (without its steps, which `--moving` doesn't take again). The first frame waits about 1.5 s while the water settles.
- **Film**: `cargo run --release -p lake --example film` renders frames on one context, its water running on between them.
- **Screenshots**: [`waterfall`](screenshots/2027-01-01-m3-waterfall.jpg), [`plunge pool`](screenshots/2027-01-01-m3-plunge-pool.jpg), [`boulder`](screenshots/2027-01-01-m3-boulder.jpg), [`three fluids`](screenshots/2027-01-01-m3-three-fluids.jpg).

## Pain points

| | What | Triage |
|---|---|---|
| P1 | A character stops at a floating crate as at a wall | **engine**, done: `CharacterSettings.push` ([ADR-0112](../../docs/decisions/0112-floating-wading-and-ripples.md)) |
| P2 | A `Buoyancy` on a body that's `fixed` until it's let go is an error | **accepted**: the game adds it when it lets go. A typo'd body type should be loud |
| P3 | No sounds: footsteps, splashes, lapping | **done** but for footsteps: synthesised, since nothing committed was a water sound |
| P4 | Pines and hillside are plain close up | **accepted** for now: everything is generated, so that it needs no download |
| P5 | Mist behind the fall can't be seen through it | **accepted**: [ADR-0113](../../docs/decisions/0113-streams-run-down-a-path-and-patterns-are-carried-in-two-phases.md) |
| P6 | Logs and crates in the stream don't push the live water, and ride the `Stream`'s surface | **engine**, later: [`/ROADMAP.md`](../../ROADMAP.md#fluids) |
| P7 | No bubbles under the fall, seen from under water | **engine**, later: [`/ROADMAP.md`](../../ROADMAP.md#fluids) |
