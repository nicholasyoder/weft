# ADR-0098: Joint names, and entities attached to a joint

- **Status**: accepted
- **Date**: 2026-12-31

## Context

Nothing could be held by a skeleton (*hiker P6*): no pack on a back, no pole in a hand. Two things were missing. A stored skeleton had no joint names, so a scene could only have said `8` for the upper spine, as `FootIk` does ([ADR-0095](0095-analytical-2-bone-foot-ik-on-terrain.md)). And a joint's place in the world exists only inside the `animation` system, after foot IK has moved it.

## Decision

### 1. A joint keeps its glTF node's name

`Joint.name`, as authored (`Bip01 Spine2`), `None` for a node without one. `engine import` and `weft_import` list them as `joints`, in the skeleton's order, so a joint's place in the list is also its index in `FootIk`.

- **Stored** after everything else in the skeleton, under a new magic, `weftskl2`. A skeleton with no names is still written as `weftskl1`, byte for byte as before. `weftskl1` and plain `bincode` skeletons load as they were, nameless.
- **`--like`** ([ADR-0097](0097-skeletons-and-clips-quantized-and-kept-across-reimports.md)) compares names too. A nameless skeleton in the reference store isn't kept in place of the same one named, which would have thrown the names away without a word.

### 2. `AttachedTo { animator, joint, offset }`

On any entity with a `Transform`. After an animator's pose is final, foot IK included, `animation` writes the entity's `Transform`: the animator's, times the joint's, times `offset` (a `Transform` in the joint's own space, the identity by default). So it's on the figure the same tick, in the same dump.

- **`animator`** is named as `PosedBy`'s is ([ADR-0087](0087-one-animator-per-skeleton-and-clips-by-name.md)). A part of an animated prefab can leave it out, and the expansion fills in the entity it gave the placement's `Animator`: a prefab can't know its instance's name.
- **It's the only thing that places the entity.** With an `Animator`, `PosedBy`, `RigidBody`, `Collider`, `CharacterSettings`, `Terrain`, `Grounded`, `Scatter` or a controller's camera it's `SCENE_COMPONENT_CONFLICT`. A mesh, light, emitter, placed sound or plain camera can be attached.
- **Failures**: `ANIMATION_UNKNOWN_JOINT` (`context.entity`, the attached one; the message lists the joints, or says the skeleton was stored without names and to import it again), `ANIMATION_UNKNOWN_ANIMATOR`, `SCENE_COMPONENT_ERROR` (`SCRIPT_COMPONENT_ERROR`) for an empty name, a non-finite offset or a zero rotation, `SCENE_MISSING_COMPONENT` without a `Transform`. A joint two share is unknown, since either could be meant.
- With no asset store nothing is posed, so what's attached stays where it is. A joint scaled to nothing scales what it holds to nothing.

## Alternatives considered

- **A joint by index.** Needs no new form, but the indices are the import's root-first order, which no other tool shows, and a re-export with one more bone moves them without an error.
- **Names in the scene, beside `clips`.** Keeps the skeleton's hash, but copies 80 lines into every scene that go stale on a re-import.
- **A general parent/child hierarchy.** Still in the backlog. An attachment needs a joint, which isn't an entity, and the hierarchy would need an order between physics, animation and propagation that nothing else asks for yet.
- **A rigidly weighted skinned mesh.** Works today with `PosedBy`, but the prop has to be authored on that rig, and can't be a light or be taken off.
- **Letting an attached entity have a kinematic body.** Physics runs before animation, so the body would trail the joint by a tick, and would push the character that carries it. Left until a hitbox or a dropped prop needs it.

## Consequences

- The hiker's skeleton has a new hash, once: 80 names add 0.4 KB. Its meshes, skins, textures and 14 clips keep theirs. The scene and the fixture store are updated together.
- Offsets are along the rig's axes, not the figure's. Rocketbox's spine joints point x up the back, y out of the chest and z to the left.
- The shipped hiker carries nothing yet: what it should carry is still to be chosen. `games/hiker/tests/walk.rs` adds a box to its spine to test with.
- An attached mesh moves every tick, so it wants `in_light_probes = false` in a scene with light probes, as any moving mesh does.

## Revisit when

- Something attached needs to collide, or to be let go into physics.
- `FootIk` should take its joints by name instead of by index.
- A rig arrives whose joints' names repeat.
