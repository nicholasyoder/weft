# ADR-0049: KHR_texture_transform as the material's one UV transform, with rotation; double-sided materials

- **Status**: accepted
- **Date**: 2026-12-03

## Context

The alley's chain-link fence (`modular_chainlink_fence`) didn't import: its glTF lists `KHR_texture_transform` in `extensionsRequired`, and the glTF loader rejected the file (*alley P4*). The roadmap item asked to map the extension onto `Material.uv_scale`/`uv_offset` ([ADR-0028](0028-material-uv-transform.md)) when a material's textures share one transform, and to fail with a structured error otherwise.

Before designing, the fence's glTF was checked:

- Only the wire's material uses the extension, on all three of its textures (base color, metallic-roughness, normal), with **one shared transform**: scale `[4, 4]`, offset `[-4, 1]`, and **rotation π/2**. No texture overrides `texCoord`.
- So scale and offset alone can't express it. A quarter turn swaps u and v, which no positive scale with an offset can do.
- Both of the fence's materials (wire and posts) are `doubleSided`. ADR-0048 left cutouts single-sided, so the wire would vanish, and cast no shadow, from behind. A fence across a street is seen from both sides.
- Every other Poly Haven glTF in both games is `doubleSided` too (all but the iron gate), closed props included: Blender exports it unless backface culling was switched on in the material.

The extension's own README and its reference renderer disagree about the sign of the rotation. The README's GLSL builds `mat3(cos, sin, 0, -sin, cos, 0, 0, 0, 1)`, which (column-major) gives u' = c·u − s·v. The Khronos glTF Sample Renderer, which the extension's test asset is checked against, builds the column-major `[c, -s, 0, s, c, 0, 0, 0, 1]`, which gives u' = c·u + s·v, v' = −s·u + c·v. three.js agrees with the renderer.

Constraints, as for every `Material` field: authorable in the scene format, visible in `inspect`, mutable at runtime, structured errors for bad values, existing goldens unchanged, no new bind group (the skinned pipeline is at wgpu's default limit of 4).

## Decision

**KHR_texture_transform**

- **`Material.uv_rotation`** (radians, default 0) joins `uv_scale` and `uv_offset`. The shader samples at `rotate(uv * uv_scale, uv_rotation) + uv_offset`, with u' = c·u + s·v, v' = −s·u + c·v. That is the extension's order (translation · rotation · scale) and the reference renderer's sign, so a glTF transform maps onto the three fields one to one. The rotation must be finite, or rendering fails with `RENDER_INVALID_MATERIAL`.
- **Still one transform per material**, as ADR-0028 decided. Import collects every texture a material uses (base color, metallic-roughness, normal, occlusion, emissive), each with its transform (the identity without the extension). If they all match exactly, that's the material's transform, and the fragment gains `uv_scale`, `uv_rotation` and `uv_offset`, each only when it isn't the identity's. If they differ, including one texture without the extension beside others with it, import fails with the new **`ASSET_GLTF_TEXTURE_TRANSFORM`**. Its `context` names the material and lists every texture slot's `{scale, rotation, offset}`. A transform `Material` can't hold (a scale that isn't positive, or a non-finite value) is the same code.
- **Only TEXCOORD_0 is imported**, so a texture that reads another UV set, through its own `texCoord` or the extension's override, is now `ASSET_GLTF_UNSUPPORTED`. Before, it was silently sampled with the wrong UVs. No asset in either game uses a second set.
- **The tangent frame turns with the UVs.** For uv' = R·S·uv + o, the surface directions of increasing u' and v' are `[T B] · S⁻¹ · Rᵀ`. The fragment stage applies that to the orthonormalized T and B, then renormalizes. It runs only when the material is rotated. Without a rotation, a positive scale leaves the directions as they were, as ADR-0028 noted, and the rotation is skipped.
- **Unrotated materials take exactly the old path.** The CPU writes the rotation's cosine and sine, exactly `[1, 0]` for no rotation, into a new `uv_rotation` vec4 in the per-draw uniforms (192 → 208 bytes). `material_uv()` (vertex stages, and the cutout shadow shader) and `shade()` branch on that exact pair, and the unrotated branch is the previous arithmetic. The cosine and sine are computed in `f64` and rounded once.
- The gltf crate's `KHR_texture_transform` feature reads `textureInfo`'s transform. Normal and occlusion textures have their own info types, whose extensions the crate leaves as raw JSON (its `extensions` feature), so import parses those itself.

**Double-sided materials**

- **`Material.double_sided`** (default false) is glTF's `doubleSided`. Import passes it on faithfully: the fragment gains `double_sided = true` whenever the glTF says so.
- **No culling in either pass.** A double-sided drawable uses main-pass pipelines with `cull_mode: None`, one per alpha mode and skinning, built the first time a frame needs one (most scenes need none). It also uses shadow pipelines with no culling: the depth-only and cutout ones, static and skinned, all built up front, since they're cheap.

  > **Note (2026-12-03):** single-sided meshes still cull back faces in the shadow pass by default, but [ADR-0053](0053-two-sided-shadows-from-one-sided-meshes.md) adds `MeshRef.two_sided_shadow`, which draws a one-sided mesh through these no-culling shadow pipelines, so a shell with no back (the alley's facades, *alley P31*) blocks a light behind it while staying one-sided where it's seen.
- **Back faces are lit as the other side of a thin surface.** The fragment entry points take `@builtin(front_facing)`. For a double-sided material's back face, `shade()` reverses both the final shading normal (normal map included) and the geometric normal that the shadow lookup's normal offset and the horizon fade use. That's glTF's rule ("the back-face MUST have its normals reversed"), and it's what a bent thin sheet does: a bump toward the front is a dent from behind. The flip is gated on the material's flag (`uv_rotation.z`), so a single-sided mesh under a mirroring Transform keeps its normals.

## Alternatives considered

- **Bake the transform into the mesh's UVs at import.** The tangent frame would come out right for free, since tangents are generated from UVs after the bake. But the transform would no longer be a material property: it couldn't be retuned in a scene or animated by a script, and the same mesh could never be shared by materials with different tiling. It would also be a second way to tile, beside ADR-0028's. The shader change is small.
- **Per-texture transforms** (ADR-0028's first "revisit when"). Nothing needs them: the fence's textures share one transform, as Blender exports it. A mismatch is a loud error with every texture's transform in `context`, so the first asset that needs per-texture transforms will say so.
- **A full 2×2 UV matrix** (allowing shear and mirroring). A shear can't come from glTF, and mirroring needs the tangent's sign flipped. Scale, rotation and offset are exactly the extension's parameters.
- **The README's rotation sign.** Assets are authored and checked against the reference renderer and the common viewers (three.js, Blender's exporter round trip). The README's snippet is the outlier. The CLI test `uv_rotation_turns_the_texture_as_khr_texture_transform_does` pins the chosen sign with an asymmetric texture.
- **Import `doubleSided` only for non-opaque materials**, so that Blender's default doesn't turn culling off for closed props. That would be a heuristic, not glTF's meaning, and an open opaque mesh (a single-sheet wall, a leaf card authored as opaque) would come out wrong. Import stays faithful. A generator or prefab drops the flag where culling is wanted, as `facades.py` now does for the walls, which are only seen from the alley.
- **Always flip back-facing normals** (no flag). Single-sided back faces are culled anyway, so it looked free. But it would change the shading of single-sided meshes under a negative-scale Transform, whose visible faces are back-facing.
- **Mirror the normal map on back faces** (flip only the geometric normal, keeping the tangent's in-plane tilt). That gives the front's mirror image, which isn't what a thin sheet looks like from behind, and it isn't glTF's rule.

## Consequences

- The fence imports and stands at the alley's mouth, a cutout from both sides, its shadow included. See [history](../history/README.md), Phase 44, and `games/alley/screenshots/2026-12-03-m1-fence-*`.
- All 21 existing golden scenes render byte-identically to the previous binary at 64² and 256², and so do the campsite's and the alley's start view. New golden: `render_two_sided` (a rotated UV transform, and double-sided cutouts from both sides with their shadows).
- Re-importing most Poly Haven assets now adds `double_sided = true`, which turns off culling for closed meshes. They look the same, but cost more rasterization. Pasted fragments and the existing scenes don't change. `facades.py` drops the flag for the wall kits.
- Each draw's uniform buffer grows by 16 bytes. A frame with double-sided materials builds up to six more main-pass pipelines per MSAA count, once, and the shadow pass has eight pipelines instead of four.
- A rotated material with a non-uniform scale gets a non-orthogonal tangent frame, which is the correct one for that skewed mapping.

## Revisit when

- An asset's textures need different transforms (a detail normal map). Add per-texture overrides on top of the material's transform.
- Something needs mirrored tiling (a negative scale). Flip the tangent's sign, as ADR-0028 says.
- Profiling shows culling-off closed props cost real time (alley P12's measurement). Either strip `double_sided` from closed props at import (with a mesh-closedness check, not a guess), or have the fetch tool do it.
- Sorted blending lands: a double-sided `"blend"` surface wants its back faces drawn first.
- An asset uses a second UV set (a lightmap, a detail map). Import more than TEXCOORD_0.
