# ADR-0132: A tick and a frame that don't pay for what stands still

- **Status**: accepted
- **Date**: 2027-01-02
- **Extends**: [ADR-0077](0077-change-stamps-in-the-ecs-and-a-sync-that-skips-what-nothing-wrote.md), [ADR-0080](0080-live-component-edits-rebuilt-in-place.md)

## Context

A 140 m town has about 3,000 fixed colliders, 173 meshes and 190 textures.

- **The tick** went from 0.5 ms to over 2 ms. Rapier's own step hardly noticed. Weft compared every body's components with what it was built from twice a tick, and sorted and compared every body's pose twice more.
- **The renderer** kept 256 meshes and 256 materials' textures. One more, and each frame dropped some that were still drawn, prepared everything again, and read what it had dropped back from disk (4.2 in the [engine review](../reviews/2026-12-05-engine-review.md)).

## Decision

- **Physics reads change stamps.** A sync skips an archetype nothing wrote, and in the others the rows nothing wrote. Bodies that aren't fixed are kept in a list of their own, in id order, and only they are written back. A fixed body's pose is compared only when its `Transform` may have been written.
- **Nothing about a fixed body changes.** It still can't be moved once stepped (`PHYSICS_BODY_NOT_KINEMATIC`, noticed in the tick it's written), and a changed `Collider`, `RigidBody` or `Terrain` is still applied in place.
- **The mesh, skin, sway and material caches never drop what's drawn** (`live_cache.rs`). They grow with the scene. Past 256 entries, and then once for every 64 new ones, what the scene draws is listed, and the longest unused of the rest go until 64 are left.

## Alternatives considered

- **Marking bodies dirty by hand.** Every system that writes a `Transform` would have to remember to.
- **A bigger fixed cache.** The next map finds its edge, and the failure is the same.
- **No eviction.** A long `play` or `--watch` session that reloads assets never gives the memory back.

## Consequences

- 3,000 fixed bodies and 20 crates: a tick went from 1.04 ms to 0.03 ms, as much as with no fixed bodies (`fixed_bodies.rs`, `tick_cost`, release build).
- A system that borrows every `Transform` mutably each tick has physics look at them all again.
- GPU memory is bounded by what the scene uses, not by a count. A scene too big for the GPU fails instead of crawling.

## Revisit when

- A scene's assets don't fit the GPU: streaming by distance, or a budget in bytes.
