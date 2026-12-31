# ADR-0097: Skeletons and clips stored quantized, and kept across re-imports

- **Status**: accepted
- **Date**: 2026-12-31

## Context

A clip was stored as `bincode` of every key of every joint: 128 KB a second, 4.44 MB for the hiker's 14 clips, 1.49 MB for the idle alone (*hiker P13*). That was too big for a test fixture, so CI stepped a copy of the scene whose idle was the walk, and never played the turn clips.

It also made the hashes brittle. Rebuilding the hiker with Blender 5.3.1 gave the skeleton and all 14 clips new hashes, though every mesh and texture kept its own. The two builds' floats differ in most values (8,533 of the walk's 10,692 rotation components, 746 of the skeleton's 1,296 matrix entries), by 10⁻⁷ on average and 1.3·10⁻⁶ at most. So the committed scene couldn't be run against a freshly built store.

## Decision

Two parts. **Quantizing** makes clips small and says what precision is stored. **Keeping** makes the hashes stable. The first can't do the second's job (below).

**Skeletons and clips are stored on grids, then zstd** (`crates/engine-assets/src/pose_codec.rs`, `skeleton.rs`, `animation.rs`), on [ADR-0084](0084-meshes-stored-quantized-and-compressed.md)'s terms: power-of-two steps, decoding gives exactly the rounded values, and encoding those gives the same bytes.

- **Rotations**: each quaternion component to 2⁻¹⁷, at most 0.0009° off.
- **Translations and the ground motion's x and z**: per track, to between 1/65,536 and 1/131,072 of the track's largest value, so at most half that off, but no more than four times finer than the clip's own grid, so a track of nothing but noise isn't kept as if it weren't. **Scales** the same way, per clip. **The ground motion's turn**: 2⁻¹⁶ radians.
- **Inverse binds**: the 3×3 part on a grid per joint, the translations on one per skeleton. The bottom row is a flag when it's `0, 0, 0, 1`, else as it was.
- **Key times and durations are exact** `f32`s, each distinct list stored once: they come from frame numbers and didn't drift.
- **A track that rounds to one value throughout is one key.** Rocketbox's rig keys every channel of every joint; 79 of the walk's 81 translation tracks and all its scales don't move.
- Values are written as differences from the key before, in as few bytes as they need.
- A stored clip starts `weftclp3`, a skeleton `weftskl1`. **Blobs stored before still decode**, as they were: `weftclp2`, clips from before root motion, and plain skeletons. The alley's rat isn't re-imported.
- The importer extracts root motion from the file's own precision, then rounds. A corrupt blob, or a clip that can't be stored (not finite, no keys), is `ASSET_ENCODE_ERROR`; counts are checked against the bytes left before anything is allocated.

**An import can keep an earlier one's skeleton and clips**: `engine import --like <store>`, `like` on `weft_import`, and `like = "<dir>"` in a `direct.py` manifest entry. Each new skeleton or clip that has the same joints, tracks and keys as one in that store, and is within one grid step of it at every value, is stored as that one's bytes, under its hash. For lengths that's the clip's step, not the track's: a finger's offset drifts as much as the hip's height. Half a step is the rounding; the other half, 3.8·10⁻⁶ of a quaternion, is three times the drift seen. Anything further off is stored as its own. The kept blob is always the reference, so drift can't add up over re-imports.

The hiker's reference is its test fixture store (`games/hiker/tests/fixtures/store`, 204 KB): the skeleton and all 14 clips, committed.

## Why rounding alone isn't enough

Rounding moves the boundary where a float's last bit matters; it doesn't remove it. A value within the drift of the middle of a step lands on either side of it, and one such value changes the hash. With hundreds of thousands of values there are always some. Storing the older Blender's three committed clips in the new form, against 5.3.1's:

| | stored values | that round apart | with `--like` |
|---|---|---|---|
| walk | 8,906 | 132 | same hash |
| walk_start | 6,552 | 215 | same hash |
| walk_stop | 11,250 | 151 | same hash |

The skeleton differs the same way, and is kept. At a step four times coarser for rotations (2⁻¹⁵), and coarser lengths, 47–87 still did, and joints were up to four times further off. No step that keeps the feet where they were gets a clip's count to zero.

## Measured

- **Size**: 4.44 MB → 201 KB for the 14 clips (22×), 6 KB a second. The idle 1.49 MB → 45 KB. The skeleton 8.7 → 2.8 KB.
- **Accuracy**: over all 14 clips, at and between keys, no joint is more than 0.05 mm from where the unrounded clip and skeleton put it. The hiker's own checks hold unchanged: a planted toe slides at most 0.21 m/s in the recorded walk's turn and 0.22 walking straight, the turn clips end within 0.1° of the camera, and foot IK's bounds are as they were.
- **Stability**: the whole hiker GLB with all 839,646 animation and skeleton floats nudged at random by up to 1, 2 and 8 units in the last place imports to 15 of 15 pinned hashes with `--like`, and 0 of 15 without. So does a fresh conversion in Blender 5.3.1.

## Alternatives considered

- **Rounding only**, however coarse: above.
- **Smallest-three quaternions**: a quarter fewer components, but which one is dropped is another boundary to land either side of, and the dropped one comes back less precise. At 45 KB for the longest clip it isn't worth it.
- **Hashing a coarser rounding than is stored**: the same boundary problem, and the store's names would no longer be the sha256 of their bytes.
- **Pinning Blender's version, or building in a container**: the drift comes back with every upgrade, and with a different `libm` or CPU. Everyone building the assets would need that one build.
- **Committing the clips and not importing them**: the meshes and textures come from the same file, and the manifest should remain the way to build all of it.
- **Matching by a clip's name rather than its content**: needs the names stored or listed somewhere. Comparing against every clip in the reference takes no measurable time.
- **Dropping keys an interpolation would give back**: smaller again, but it needs an error bound per joint along the chain. zstd gets most of it from the differences already.

## Consequences

- The hiker's skeleton and clips have new hashes, once: `scenes/hiker.toml` and the fixture store are updated together. Its meshes, skins and textures keep theirs.
- CI steps the shipped scene itself, idle, runs and turns included; the turn test no longer needs built assets.
- Changing a clip on purpose is a visible step: the import gives it a new hash, and the new blob goes into the fixture store with the scene's edit. An edit smaller than a grid step at every key is taken for drift, and is below what's stored.
- `--like` covers skeletons and clips. Meshes and textures are matched by their bytes alone; they didn't drift here. Skin data stays `bincode`.
- A stored clip's bytes also depend on the zstd encoder, as meshes' do. With `--like`, an upgrade that changes its output changes no pinned hash.

## Revisit when

- A mesh or skin drifts between Blender builds: compare it the same way. (One did, 2026-12-31: with another Blender build the hiker's first generated level of detail, [ADR-0102](0102-skinned-levels-of-detail.md), came out under another hash. One last bit in a position changes which triangles the simplifier keeps, so comparing within a step can't help. Instead the meshes, levels, skins and tangents the scene names are committed beside the clips, 0.28 MB, and `direct.py` copies an entry's `like` store into the assets dir after importing.)
- A rig is long or large enough to show 0.0009° (a crane, a kilometre-long chain): refine the grids.
- Clips are most of a package's size: drop keys, or sample compressed clips without decoding them whole.
