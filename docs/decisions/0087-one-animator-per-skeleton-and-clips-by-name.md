# ADR-0087: One animator per skeleton, and clips by name

- **Status**: accepted
- **Date**: 2026-12-10

## Context

The hiker (ADR-0086) is Rocketbox's Male_Adult_05: one glTF mesh node with three primitives (body, head, hair cards) on one 80-joint skin. Import makes a part per primitive (ADR-0057), and every skinned part carried its own `Animator` (ADR-0015, ADR-0061), so the character was three animators on one skeleton:

- **hiker P2**: every clip switch was written three times, the pose was sampled three times a tick (3 × 80 joints), and the game's `Hiker` component was repeated on every part so its system could move and drive each one. Nothing kept the three from drifting apart if one was written differently.
- **hiker P3**: clips were referenced by hash. The import's fragment listed their names in a comment, once per part (14 lines × 3); the scene copied the hashes into its own comment and into `Hiker`'s `idle`/`walk`/`run`, and a re-export with new hashes meant editing them by hand. ADR-0061 had rejected a name lookup ("the store is content-addressed and a clip is a hash everywhere else").

A character's clothes are the same problem one step on: separate meshes skinned on the body's skeleton, often as separate nodes on the same glTF skin, which import refused ("more than one skinned mesh node").

The engine has no entity hierarchy. A prefab instance expands to flat `<instance>/<part>` entities, and a few components (`Transform`, `Grounded`, `Scatter`, `Sway`) already belong to the placement rather than to one entity: they're set on the instance or the prefab and reach every entity it spawns.

## Decision

### One `Animator` per skeleton, with the other meshes posed by it

- **`PosedBy { animator }`**, a new engine component, marks a skinned mesh as posed by another entity's `Animator`, named as the scene names it (its `SceneName`, or the id `inspect` prints, like `3v1`, for one spawned in Rust without a name). Every tick, after the animators are sampled, `animation_step` gives each `PosedBy` entity its animator's `Transform` and `JointPalette`, written only where they differ, so the renderer's change stamps (ADR-0077) see nothing for a follower already in step. The pose is sampled once per animator.
- **The follower takes the animator's `Transform` too.** A skinned part's vertices are in its skeleton's space, so a part only lines up with the others when it's drawn in the same frame. Taking the placement makes the character one thing to move: the game moves the entity with the `Animator`. A system that moves it runs before `"animation"` (as the hiker's and the rat's already do); a script's write, which runs after every system, reaches the followers the tick after, as every script write takes effect.
- **`Animator` is a placement component** in a prefab, like `Sway`. Written on a prefab's shared components or on an instance, it merges through the placement frames (an instance's fields over the prefab's), and the expansion gives it to the placement's **first skinned entity** (the first with a `MeshRef.skin`, else the first) and a `PosedBy` naming that entity to each other skinned one. A part override can't set it (`SCENE_PREFAB_INSTANCE_ERROR`), the rule every placement component has. On a single part it's that part's placement alone.
- **Checks**: `PosedBy` needs a `Transform` and a `MeshRef`, and can't be with an `Animator`, a `RigidBody` or a `Collider` (`SCENE_COMPONENT_CONFLICT`): it has no clock of its own, and a body would fight the placement it's given. `Scatter` and `Sway` exclude it, as they exclude `Animator`. A `PosedBy` naming no entity with an `Animator`, or a name two animators share, fails the tick with `ANIMATION_UNKNOWN_ANIMATOR` (`context.entity`, the follower).
- **Import** allows any number of mesh nodes on the file's one skin. The skeleton and clips are built at the first and shared by every node (a second skin is still `ASSET_GLTF_UNSUPPORTED`).

### Clips by name, the import writing the set

- **`Animator.clips`** maps a clip's name to its hash, and **`clip`** names the one playing. `sampled` and `fading` hold names too. The import writes the whole set with the names it already gave the clips (ADR-0061: the glTF animation's name, sanitized and made unique, `clip_<index>` when unnamed), each with its length in a comment, and plays the first. A re-export with new hashes is one paste of the table; the scene and game code name clips, and the hashes live in one place.
- **Checked at load** (`SCENE_COMPONENT_ERROR`, the message listing the names there are): `clips` non-empty, and `clip`, `sampled.clip` and `fading.clip` in it, with `fade` finite and non-negative and `speed` and `time` finite. A script writing an unknown name fails its write the same way (`SCRIPT_COMPONENT_ERROR`). A Rust system writing one fails the tick with `ANIMATION_UNKNOWN_CLIP` (`context.entity`).
- **The fragment**: the prefab layout writes one `[prefab.<name>.components.Animator]` with an `[...Animator.clips]` table; the entity-per-part layout puts it on the first skinned entity and a `PosedBy` on the others; a kit puts one on each skinned module. `tools/asset-fetch/polyhaven.py`'s one-prefab library keeps a multi-part prefab's shared `Animator` shared.
- Every clip in the set is in the world dump, so `package` carries the whole set, not only the clips a game happens to name.

### The games

- **The hiker**: the prefab's one `Animator` has the import's 14 clips; `Hiker` sits on the body part beside it and picks `idle`, `walk` and `run` by name (its defaults); `hiker_system` moves and drives one entity, and the head and hair follow. The tests' copy of the scene swaps the `idle` entry's hash for the walk's instead of rewriting three animators and the component.
- **The alley's rat**: `kit/rat.toml` gets the set (`scurry`, `sniff`), and `Rat`'s `scurry_clip`/`sniff_clip` are names, defaulting to those, so the scene no longer copies hashes.

## Alternatives considered

- **Leave an `Animator` on every part and have the system notice identical ones.** Implicit, still three components to write, and two parts written differently would silently split.
- **A rig entity**: the `Animator` on an entity of its own with no mesh, every skinned part posed by it. Cleaner in the abstract, but a prefab instance has no root entity to put it on, so every prefab would need a mesh-less part to hold it, and the import would have to invent one. The first skinned part is already there; a mesh-less animator can come with attachments (hiker P6) if it's wanted.
- **The renderer looks the palette up through the link** instead of a copy on the follower. It saves an 80-matrix copy a follower a tick, but puts animation knowledge into the renderer's drawable sync and its change detection, and the dump would no longer show what each mesh is drawn with.
- **An explicit `PosedBy` written by the author on each part, with names relative to the instance.** More to write in every prefab, and a relative-name resolution the expander would need anyway; the placement rule writes it.
- **`clip` taking either a name or a hash.** Two meanings for one field, and an ambiguity whenever a name happens to look like a hash. One shape is simpler to check and to read.
- **A clip-set asset** (the names and hashes stored as one blob, the `Animator` naming its hash). One hash to paste instead of a table, but the names disappear from the scene and the dump, which is where an author and an agent read them.
- **A tick-end hook so followers catch writes made after `"animation"`.** Scripts run outside the scheduler, after every system, so it wouldn't catch them either; ordering the mover before `"animation"` is what the scenes already do.

## Consequences

- One character is one `Animator`, one place to write a clip, one sample a tick, and one `Transform` to move. Clothes skinned on the body's skin import as more parts and are posed with it.
- The dump shows the clip set by name and each follower's `PosedBy`; a follower's `JointPalette` is still in the dump, a copy of its animator's.
- Clips are named in scene text, scripts and game components. A clip renamed in the source file renames it in the set, and scenes naming the old name fail at load, listing the new ones.
- Every `Animator` in a scene file needs `clips` now: the fixtures, the sandbox's rig and the rat were moved. There's no compatibility path for `clip = "<hash>"` alone; it fails at load saying what's missing.
- A follower's own `MeshRef.visible` is its own: hiding a character means hiding each of its meshes (the rat is one mesh). A follower's skin must be bound to its animator's skeleton; nothing checks the joint count yet.
- Root motion (the next M1 item) has one place to land: the animator's entity, whose `Transform` the followers already take.

## Revisit when

- A character needs a mesh on a different skeleton posed from this one (retargeting by joint name) or a skin bound in another bind pose: the follower would need its own skeleton and the joint world matrices instead of the palette.
- Attachments (hiker P6) arrive: a rigid mesh on a joint is a follower that takes one joint's matrix, and an animator without a mesh may want to exist.
- Following a script's write the same tick matters (a cutscene driven from Lua), or many followers make the copy show in a profile.
- Hiding or tinting a whole character becomes common enough to want it on the animator.
