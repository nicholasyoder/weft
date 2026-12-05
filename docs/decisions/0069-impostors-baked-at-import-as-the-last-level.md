# ADR-0069: Impostors, baked at import as an object's last level of detail

- **Status**: accepted
- **Date**: 2026-12-05

## Context

ADR-0068 gave meshes generated levels of detail, which took the trail's start view from 353 ms to 24 ms. But the coarsest level still draws at any distance. A fir at its coarsest is ~16,000 twig triangles plus its bark and trunk, so the far wood still cost most of a frame: the trail at the full density the M0 scaffold had to give up (1,399 firs, one every 6.5 m over the whole hill) took 42 ms at the start view with levels alone. Most of those firs are under a fifth of the view's height, where nobody can tell a mesh from a picture of one.

An impostor is that picture: the object rendered from many directions ahead of time, drawn on one card that faces the camera. The constraints are ADR-0068's: `render` is deterministic and a reused context draws what a fresh one does; scenes are written by hand and by `engine import`; the source assets ship no impostors; cutout foliage has to keep its look; and shadows and lighting have to stay plausible under the same sun.

## Decision

### Baked by the importer, as the last level

`engine import --lod` bakes an impostor for each group with at least 20,000 triangles (`IMPOSTOR_MIN_TRIANGLES`). A group is a kit node or, without `--kit`, the whole file, the same groups that share a level sphere (ADR-0068). Skinned groups get none. The bake is a CPU rasterizer in `engine_assets::impostor`. It's a pure function of the meshes and textures, so the same file stores the same bytes. It uses each part's finest level under 300,000 triangles (`IMPOSTOR_BAKE_TRIANGLES`), which for the firs' twigs is a pruned level. That bakes in ~1 s rather than 10, and pruning keeps the coverage.

- **Views: hemi-octahedral, 8×8.** The views cover the upper hemisphere, horizon to zenith, on a hemi-octahedral grid. Each view is an orthographic capture of the group's level sphere, 256 texels across, so each atlas is 2048². A camera below the horizon uses the horizon's views, since these objects stand on the ground. *Cards* (two or three crossed quads) were rejected: they only look right from the side and show their seams from above. A full octahedron would spend half its views on the underside.
- **Two atlases.** `color` is sRGB base color (texture times factor, unlit), with coverage in alpha. Each texel is supersampled 2×2, so a needle thinner than a texel leaves partial coverage instead of vanishing. `normal` is linear. Its red and green hold the normal, hemi-octahedrally encoded in that view's frame (so it filters and mips without seams), turned toward the view because foliage is thin and two-sided. Blue holds a visibility (below), and alpha the depth toward the viewer, in radii. Uncovered texels take their nearest covered neighbour's surface, so filtering at a silhouette doesn't pull in black.
- **Visibility.** Blue is baked from the views themselves: for each texel, the share of views in front of its normal (cosine-weighted) whose depth shows it. That's 1 on an open face, less in a corner, and little for a twig seen deep through a gap in a crown. A mesh drawn whole shows those inner needles dark, shaded by the needles around them at a scale no shadow map resolves. An impostor only has its outer surface, so the renderer scales both its sun and its ambient light by the visibility. Without it the far firs read 20–30% brighter and greener than a supersampled render of the meshes. Two other uses were tried and looked worse. The material's occlusion map times the visibility, on the ambient only, made backlit firs near black against the sky. The same on the sun as well was darker still.
- **The level.** The impostor takes over at a screen size of `IMPOSTOR_SIZE`, 0.237: where the sphere's diameter is 256 pixels at the 1080-pixel reference height, one texel a pixel. A mesh level that would switch in within the crossfade margin of it is dropped, so the level before stays until the impostor takes over. The atlases go on the group's first part, as its last level. The other parts get an empty last level at the same size, so the whole object turns into its impostor at once.

```toml
components.MeshRef = { mesh = { asset = "<hash>" }, lod = { center = [0.05, 9.38, -0.33], radius = 10.51, levels = [
  { below = 0.237, impostor = { color = "<hash>", normal = "<hash>", views = 8 } },
] } }
```

`LodLevel.impostor` is `{color, normal, views}`. It can only be the last level and can't have a `mesh`, and `views` is 2–16. Loading checks this (`SCENE_COMPONENT_ERROR`), and so does the renderer for a world built in Rust (`RENDER_INVALID_MESH_LOD`). The import JSON's `parts[].lod` gains `impostor: {below, color_hash, normal_hash, views}`, with null hashes on the parts other than the first, or `null`.

### Drawing

- **A drawable like any level.** The impostor is one more drawable in `DrawableCache` (ADR-0058). Its transform is the entity's composed with the level sphere, and its mesh is a shared card of four vertices. The atlases sit in the material's base-color and normal slots, with the entity's roughness. Every far fir is one instanced draw.
- **The main pass** (`fs_impostor`). The card turns to face the camera about the sphere's centre. Each fragment blends the four grid views around its direction, bilinearly. Each view projects the fragment's point on the card into itself, and each is weighted by its coverage. That's the usual octahedral-impostor blend, without per-view depth reprojection. Coverage becomes an MSAA sample mask, dithered against a 4×4 Bayer threshold and ANDed with the crossfade's mask (ADR-0068). A thin crown then thins as it should, and stays opaque and depth-tested. The mip is chosen from the card's own derivative, and samples stay inside their tile at every mip. The surface is lit by the same `direct_light` and `image_based_lighting` as meshes. Its position is the card pushed out by the baked depth, so it gets the right cascade and shadow. Its normal is the blended atlas normal moved into the world, and the baked visibility scales its direct and ambient light.
- **Its shadow** (`fs_impostor_shadow`). The card turns to face the light, using the nearest view's coverage dithered against a fixed threshold, and writes `frag_depth` from the baked depth. The far side of a crown then falls in its own shadow, and its shadow on the ground has its outline. As in ADR-0068, the shadow is the camera's level, switched hard.
- **Not in light probes.** Impostors are drawn with `in_light_probes = false`. A probe sees the mesh levels from its own position, and a probe near enough for a fir to matter sees that fir's mesh anyway.
- **Stats.** An impostor counts at its level's index in `levels`, like a mesh level, and in `faded` while crossfading.

## Alternatives considered

- **Cards or billboards.** They're cheaper to bake, but one billboard turns with the camera and two or three crossed quads show their seams from above. The trail's camera looks down on the wood from the switchbacks.
- **A full octahedron, or more views.** A full octahedron spends half the atlas on the underside. 16×16 views is four times the store per object, and 8×8 with a four-view blend doesn't pop at the switch sizes used.
- **Baking on the GPU.** It would be faster, but it needs a device at import (`engine import` runs headless with no GPU today), and its rasterization rules would differ between drivers, breaking the same file → same bytes rule.
- **Depth-reprojected (parallax-corrected) blending.** Each view would be reprojected through its depth before blending. That's sharper at mid size, but it costs a dependent texture fetch per view. At the switch size the plain blend is already a pixel per texel. Revisit if the impostors look smeared closer in.
- **No visibility term.** Tried first. The far wood read as a brighter, greener band than the meshes in front of it.
- **The material's occlusion map in a third atlas.** At impostor sizes it's averaged to near a constant, and the visibility already darkens what it would.
- **Lighting baked into the atlas.** It's cheaper, but it would be wrong under any other sun, and the trail's sun is a scene setting.

## Consequences

- At the trail's full density (1,399 firs, start view, 1280×720, radv RX 9060 XT), levels alone take 41.7 ms and levels with impostors 20.2 ms. The other views are 24.6 ms (switchback), 25.1 ms (down), 23.9 ms (top) and 15.2 ms (tread), against 29.4, 28.8, 38.1 and 15.2 ms with levels alone. Walking takes 47.4 ms (70.3 ms without impostors). The frame-to-frame difference while walking stays even (mean 12.87, max 14.57), so nothing pops. The M0 scaffold drew 732 firs in 353 ms.
- The trail's store grows by the atlases: 8 impostors, 16 PNGs, 36 MB. Its referenced store is 811 MB (786 MB with levels alone, 600 MB at M0), smaller than with levels alone because levels inside the impostor's reach are dropped. The fir kit's import takes 6.0 s (4.9 s with levels alone).
- Impostors look a little softer than the mesh near the switch, and a crown's coverage reads slightly fuller than a native-resolution mesh render. That's closer to a supersampled render of the mesh, where thin cards don't drop out (ADR-0068's consequence for pruning, carried one step further).
- The campsite and the alley import nothing with `--lod`, so they render byte-identically, with the same stats.
- An impostor ignores the material's other textures and factors, its occlusion map included. Overriding a kit part's `Material.color` changes its mesh levels, not its impostor. Re-import to bake a new look.

## Revisit when

- Objects with a bottom worth seeing (props looked down at from a cliff, things on shelves): a full-octahedron variant.
- Impostors close enough to smear: depth-reprojected blending, or more views.
- Wind or animation: an impostor is static. Moving foliage needs a vertex-shader sway applied to both the mesh and the card.
- Scenes with many distinct objects over the threshold (a forest of twenty species): atlas memory becomes a budget. Pack several objects per atlas, or use smaller tiles for smaller objects.
