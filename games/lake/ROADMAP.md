# Lake — vertical slice roadmap

A lake under a hillside, in first person: the fifth vertical slice, and the one the engine's [fluids](../../ROADMAP.md#fluids) are built for. Wave 3 made the lake. Wave 4 continues this same scene uphill with a stream and a waterfall.

```
cargo run --release -p lake                            # play: mouse looks, WASD walks, click throws a stone, Esc quits
cargo run --release -p lake -- render --to shot.png    # one headless frame, 1280x720
cargo run --release -p lake -- render --recording games/lake/recordings/wade.toml --ticks 900 --to under.png
cargo run -p lake -- inspect --format json             # any `engine` subcommand, over the game's registry
python3 games/lake/assets-src/lake.py                  # make the assets again (needs numpy, Pillow and target/release/engine)
```

Nothing is fetched. `assets-src/lake.py` generates the ground, trees, reeds, pier, crates, textures and sky, and imports them into `assets/`, which is committed (8 MB). It writes `scenes/kit.toml`, the prefabs; `scenes/lake.toml` is written by hand. It empties `assets/` first.

The loop is the other slices' ([`games/README.md`](../README.md)): this file holds the milestones and the pain points, and [`/ROADMAP.md`](../../ROADMAP.md) is the only plan for engine work.

## Milestones

**Now:** M1 built on 2027-01-01, to judge in play.

### M1 — The lake

- **The shore** slopes gently to waist deep and then drops away, to 5.5 m in the middle. The player wades, and goes under about 13 m out.
- **What floats**: seven crates, four logs and three barrels, adrift, on the shore and on the pier, of different densities. `CharacterSettings.push` shoves them.
- **What sinks**: the hoist's boulder (`Hoisted`: hangs, falls, is hung up again) and thrown stones (`StoneThrower`, at most 16 at once). Both in `src/stones.rs`, the game's only code.
- **A light probe** over the lake holds the hills for what the water mirrors off screen.
- **Left for the stream**: a gully comes down the north shore from a ledge at z = −66 (`stream_x` and `LEDGE_Z` in the generator).
- **Measured** (RTX 5000, 1280×720): 5.7 ms of GPU a frame at the shore, standing or with `--moving`; 4.7 under water, 6.3 with `--moving`. The water is 0.9–1.2 of it, and the terrain the most.
- **Screenshots** (`screenshots/`): [`overview`](screenshots/2027-01-01-m1-overview.jpg), [`wading`](screenshots/2027-01-01-m1-wading.jpg), [`splash`](screenshots/2027-01-01-m1-splash.jpg), [`waterline`](screenshots/2027-01-01-m1-waterline.jpg), [`underwater`](screenshots/2027-01-01-m1-underwater.jpg).

### M2 — The stream and the waterfall

Blocked by Fluids Wave 4.

## Pain points

| | What | Triage |
|---|---|---|
| P1 | A character stops at a floating crate as at a wall | **engine**, done: `CharacterSettings.push` ([ADR-0112](../../docs/decisions/0112-floating-wading-and-ripples.md)) |
| P2 | A `Buoyancy` on a body that's `fixed` until it's let go is an error | **accepted**: the game adds it when it lets go. A typo'd body type should be loud |
| P3 | No sounds: footsteps, splashes, lapping | **game**, open; nothing committed is a water sound |
| P4 | Pines and hillside are plain close up | **accepted** for now: everything is generated, so that it needs no download |
