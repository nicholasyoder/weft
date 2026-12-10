# ADR-0061: An animated rat: a Blender conversion step, a rig rebuilt from skin weights, every clip imported, and crossfades

- **Status**: accepted
- **Date**: 2026-12-04

## Context

Alley M3 wants a rat scurrying along the wall (*alley P16*). Poly Haven's `street_rat` (CC0, Sean Buckley) is listed as "rigged", but checking every format it's published in found:

- **glTF** (what `tools/asset-fetch/polyhaven.py` fetched until now): the mesh and its textures. No skin, no armature, no animation.
- **FBX**: no armature, no vertex groups, no animation. The mesh is the subdivided one (28.6k vertices).
- **.blend**: no armature object and no action either. But its base mesh (7.2k vertices, 14k triangles) still carries **186 `DEF-*` vertex groups**, the deform weights of the Rigify rig it was skinned to, plus a fur particle system and a subdivision modifier. Every vertex has deform weight.

So there's no rig to convert and no clip anywhere, but the hard, artistic half of a rig (the weights) survives. No other CC0 rat with a rig and clips turned up that matches the alley's scans as this one does (it's in the same "hidden_alley" collection).

The engine's animation pipeline (ADR-0015) was built against a hand-made two-joint fixture: one skin, **one animation a file** (a second was `ASSET_GLTF_UNSUPPORTED`), one clip playing per `Animator`, no blending. Running a real Blender export through it found more:

- Blender writes a float map (the .blend's EXR normal and roughness maps) as a **16-bit PNG**, which import refused (`unsupported embedded image pixel format R16G16B16A16`).
- A root joint's **non-joint ancestors** (Blender's armature object, or an FBX rig's armature with its usual 0.01 scale and axis turn) were silently dropped: `Skeleton` has no place for them, so a rig under a transformed armature would have skinned wrong.
- A **`STEP` or `CUBICSPLINE` channel** was read as if it were linear. A cubic spline's three outputs a key would have been taken as keys.
- A rat that scurries, stops and sniffs needs **two clips and a way between them**. Writing `Animator.clip` already switched clips, but as a cut, which pops the legs from mid-stride to standing.

## Decision

### Conversion is a dev-side Blender step with per-asset hooks

**`tools/asset-fetch/blender_convert.py`** opens a `.blend`, `.fbx`, `.obj` or glTF in headless Blender, runs an optional **hook** (a Python file defining `apply(context)`), and exports a glTF: separate files, +Y up, modifiers applied, skins, every NLA track (else every action) as one named animation, sampled. The manifest fetch gained **`[asset.convert] from = "blend" | "fbx"`, `hook = ...`**: it downloads that format with the textures it references and imports the converted glTF. It also gained **`[asset.prefab]`**, which writes a one-prefab library from `engine import --prefab` with manifest component settings merged in, as `[asset.kit]` does for kits, listing the clips' hashes in a comment.

Blender stays a developer's tool (ADR-0009): the engine never runs it, and the store is rebuilt from the manifest. A conversion is deterministic for a given Blender version: two runs gave byte-identical files and hashes. A different Blender version may change them, as re-exporting any asset would.

### The rat's rig is rebuilt from its own weights

**`tools/asset-fetch/rigs/street_rat.py`** is the rat's hook:

- **17 joints**: pelvis, spine, chest, neck, head (the whole face), four tail joints, and per side a thigh, a hind paw, a shoulder and a fore paw. Each `DEF-*` group is mapped by its Rigify name onto one, and an unknown deform group is an error, so a changed upstream file fails instead of leaving vertices unbound. Rigify's 186 deform bones are mostly face and finger detail nobody sees on a 15 cm rat at alley distance. Weights are summed per joint, cut to the four heaviest, and normalized.
- **Each joint sits where its vertices meet its parent's**: the centroid of the vertices both weigh, weighted by the smaller weight. That lands the hips, shoulders, wrists and tail joints where the weights bend, with no hand-placed bones. A root sits at its own centroid.
- **Two looping clips, authored procedurally, in place** (no root motion: the game moves the rat): `scurry`, a 0.3 s half-bound stride (hind legs nearly together, fore legs half a stride later, the back flexing, the head steadied, the tail swinging in a wave from the base, the body bobbing twice a stride), and `sniff`, a 2 s idle (the head turning and dipping, a fast nose twitch, breathing, a slow tail sweep). Every frequency is a whole number of cycles a loop, and the last key repeats the first.
- The fur particles and the subdivision are dropped: the base mesh is 14k triangles, plenty at this size. The material is rebuilt as a plain one-sided Principled BSDF from the .blend's own diffuse, roughness and OpenGL normal maps, since the original's node graph (mix nodes, a subsurface map) isn't something the glTF exporter can trace.

### What import gained

- **Every animation is a clip.** `ImportedAsset.clips` lists them, `{name, hash, duration}`, in the file's order. Names are sanitized and made unique as parts' are (ADR-0057), and an unnamed animation is `clip_<index>`. `clip_hash` stays the first one's, so a one-animation file imports exactly as before. The JSON from `engine import --format json` and `weft_import` gained `clips`. With more than one, the fragment lists them in a comment above the `Animator`, which plays the first.
- **A root joint's non-joint ancestors are folded into it.** Their accumulated transform is premultiplied into the root's rest pose and into every key of its tracks. This is exact only for a similarity transform (translation, rotation, uniform scale), whose product with a TRS is still a TRS channel by channel. Anything else (non-uniform scale, shear, a mirror) is `ASSET_GLTF_UNSUPPORTED`. With identity ancestors nothing changes, bit for bit, so every existing skeleton keeps its hash.
- **A channel that isn't `LINEAR` fails loudly** with `ASSET_GLTF_UNSUPPORTED` and asks for a sampled, linear export. Mismatched input and output counts fail too.
- **16-bit images import**, rounded to 8 bits a channel. Every material texture is stored at 8 bits.

### Switching clips crossfades

`Animator` gained **`fade`** (seconds, default 0) and two fields `animation_step` writes: **`sampled`** (the clip it sampled last tick and the time in it) and **`fading`** (the outgoing clip, its time, and how long the fade has run). When `clip` differs from `sampled.clip` and `fade > 0`, the old clip becomes the outgoing side, from where it was. It keeps advancing at the Animator's speed while the new one plays, and the pose is the two blended joint by joint in local space (translation and scale lerped, rotation nlerped along the shorter arc) by a smoothstep of `elapsed / fade`. When `elapsed` reaches `fade`, `fading` is cleared. With `fade = 0` it's a cut, as before. A script writes `clip` (and `time = 0` to start the new clip from its beginning).

All of it lives on the component, so the dump shows it, `test` diffs it, and a world rebuilt from a dump plays on the same. `sampled` and `fading` are skipped from the dump while unset, so a scene that never animates dumps as before.

### Skinned movers stay out of the probes

A rat's joints change every tick. With `in_light_probes = false` (ADR-0059), a skinned mesh's new pose never recaptures the probes; with it in them, every frame would. A test poses a skinned mesh three times each way through one context and checks it. The rat's generated prefab sets it.

## Alternatives considered

- **Another CC0 rigged and animated rat.** None found matching the alley's scans. Poly Haven's rat is in the alley's own collection, and its weights are the part that's hard to redo.
- **Keep Rigify's 186 deform bones and place them from the weights.** The face's 120 bones would need their own placement and would never be animated. Merging them changes nothing visible, and 17 joints are 17 matrices a tick.
- **Rebuild a Rigify meta-rig and generate the rig.** Rigify's generation needs the add-on and a hand-fitted meta-rig, and gives hundreds of control and mechanism bones to strip again.
- **Author the clips in Blender by hand.** Not reproducible from the manifest, and not something to ask of the user. The procedural clips are code, reviewable and tunable by a number.
- **Support `STEP` by expanding it to linear keys** (a duplicate key at each step). Possible, and the format would carry it, but nothing needs it yet. Failing loudly costs nothing until something does.
- **Detect a clip change from a hidden resource** instead of `sampled` on the component. That's state a dump wouldn't show, so a world loaded from a dump would cut where the original faded.
- **Blend the skinning matrices** instead of the local poses. Cheaper, but a blend of matrices shrinks a limb mid-swing. Local TRS blending keeps bone lengths.
- **A clip-name lookup in `Animator`** (`clip = "scurry"`). The store is content-addressed and a clip is a hash everywhere else. The generated library lists the names beside the hashes for a script to copy. *(Revisited by [ADR-0087](0087-one-animator-per-skeleton-and-clips-by-name.md) as of 2026-12-10: `Animator.clips` maps names to hashes, written by the import, and `clip` names one.)*

## Consequences

- An asset that only one of Poly Haven's formats serves usefully is a manifest entry plus, at most, a hook. The same converter handles FBX and OBJ (the rest of the assets backlog line), untested on a real FBX rig until one is needed.
- The rat is in the alley's asset pipeline (`games/alley/assets-src/polyhaven.toml`, `scenes/kit/rat.toml`) and ready to place. Its path along the wall, and when it scurries or sniffs, are game work.
- `Animator` dumps two engine-written fields once it has played, the way `JointPalette` is engine-written.
- An interrupted fade (the clip changed again mid-fade) starts a new fade from the clip that was fading in, so the oldest pose pops out. A three-way blend wasn't needed.
- A skinned mesh is still never frustum-culled (ADR-0055: its bind-pose bounds don't hold its animation), which is fine for one rat. *(Superseded by [ADR-0065](0065-skinned-meshes-cull-by-their-posed-joint-boxes.md) as of 2026-12-05.)*

## Revisit when

- A real FBX rig is converted: its armature's transform and scale come through the ancestor folding, which only the hand-built test has exercised.
- A clip needs `STEP` or `CUBICSPLINE` channels, or more than one clip at a time (layers, additive).
- Many skinned meshes are on screen: they'd want bounds that hold their animation, so they can be culled.
- The rat's look (gait, speed, size) changes at the play-test: the hook's numbers are where.
