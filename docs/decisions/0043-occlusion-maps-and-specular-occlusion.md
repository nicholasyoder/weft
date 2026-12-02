# ADR-0043: Occlusion maps for indirect light, with Lagarde's specular occlusion

- **Status**: accepted
- **Date**: 2026-12-02

## Context

Since image-based lighting landed ([ADR-0031](0031-cpu-prefiltered-image-based-lighting.md)), every surface sees the whole, unoccluded environment. The campsite's scanned props are authored glossy (rock_07's roughness channel is a flat 0.30), so they reflect the sky everywhere, their crevices included. The M3 play-test called this out on all the props as a bluish sheen (campsite P15), and campsite M4 wants it gone before someone else plays the slice.

Every Poly Haven scan ships ambient occlusion: its "ARM" map is glTF's ORM packing (R occlusion, G roughness, B metallic), and it's already the material's `metallic_roughness_texture`. The R channel was simply never read. Poly Haven's glTFs don't name that map as `occlusionTexture`, though; they only reference it as `metallicRoughnessTexture`, whose R channel glTF says is unused.

Constraints: authorable in the scene text format and visible in `inspect`; runtime-mutable like the other `Material` fields; bad values fail loudly with a stable code; the default is an exact no-op, so every existing golden renders unchanged; no new bind group (the skinned pipeline is at wgpu's default 4); renders through `engine render` on lavapipe with a golden image.

## Decision

- **`Material.occlusion_texture: Option<String>`**, a linear texture hash whose R channel is how much ambient light reaches each texel, and **`Material.occlusion_strength: f32`**, default `1.0`. Both are glTF's (`occlusionTexture`, `occlusionTexture.strength`), so a glTF material maps onto them one to one. Without a texture nothing is occluded, whatever the strength says.
- **Indirect light only.** glTF defines occlusion as applying to ambient light, and shadows already handle direct light. With `ao = 1 + strength × (R − 1)` (glTF's lerp), the image-based diffuse and the multiple-scattering energy term are multiplied by `ao`: both gather the SH irradiance, which is what a cavity blocks.
- **Specular occlusion: Lagarde & de Rousiers' formula** (*Moving Frostbite to PBR*, 2014; also Filament's default), `saturate((n·v + ao)^exp2(−16α − 1) − 1 + ao)` with `α = roughness²`, multiplies the single-scattering IBL reflection. It's exactly 1 at `ao = 1`, equals `ao` for a fully rough surface, and for a glossy one rises toward 1 at grazing angles, where the narrow reflection lobe escapes a shallow cavity. It needs nothing but the AO, roughness and view angle the shader already has. The existing horizon fade for normal maps stays as it was.
- **One upload for an ORM map.** The texture is binding 5 of the material group (group 1). When it's the same hash as the material's metallic-roughness texture, the bind group binds the metallic-roughness view to both slots, so an ARM map is decoded and uploaded once. `MaterialTextures`, the texture-cache key, gains the slot.
- **An exact no-op without a map.** The effective strength rides in the per-draw uniforms' `material.w` (free until now): the material's strength when it has an occlusion texture, otherwise 0. The shader applies occlusion behind `if (strength > 0)`, a uniform branch, like the environment crossfade's ([ADR-0040](0040-environment-map-crossfade.md)). All 18 existing golden scenes were rendered with the previous and the new binary, on radv and on lavapipe, and are byte-identical.
- **Runtime-mutable.** The strength is re-read every frame into the pooled uniforms, and the texture is part of the bind-group cache key, so a system or script can change either between frames, as for `emissive`.
- **Validation.** `occlusion_strength` must be finite and in `[0, 1]`, or rendering fails with `RENDER_INVALID_MATERIAL` naming the field. It's checked with or without a texture, so a typo fails before a map is added. A misspelled key or TOML `nan` is `SCENE_COMPONENT_ERROR` at load, and a texture hash missing from the store is `RENDER_ASSET_ERROR`, like every other map.
- **glTF import** reads `occlusionTexture` and its `strength`. The fragment gains an `occlusion_texture` line only for a material that has one, and `occlusion_strength` only when it isn't 1, so other imports' fragments are unchanged. Import doesn't infer occlusion from a metallic-roughness texture's R channel: glTF says it's unused, and plenty of exporters leave it black or garbage. The campsite names its ARM maps as `occlusion_texture` by hand (`scenes/props.toml`, and the ground).

## Alternatives considered

- **Infer occlusion from every metallic-roughness texture's R channel.** It would make Poly Haven scans work with no scene edit, but contradicts glTF and would darken any asset whose exporter left R at 0. A one-line, explicit `occlusion_texture` is the honest version.
- **A boolean like `occlusion_from_metallic_roughness`.** Shorter to write for ORM maps, but a second way to say the same thing, and it doesn't cover a separate AO texture. Naming the same hash twice costs nothing at runtime, since the upload is shared.
- **Apply AO to direct light too** (cheap "AO everywhere", or Chan's micro-shadowing). It darkens sunlit faces whose cavities the sun actually reaches, and double-counts with the shadow map. glTF says indirect only.
- **Plain `specular × ao`.** Over-darkens glossy surfaces at grazing angles, where reflections really do escape a shallow cavity, and ignores roughness. Lagarde's formula costs one `pow` more.
- **GTSO or bent-normal cone intersection** (Jimenez et al. 2016). Better, but it wants bent normals or a cone angle the scans don't ship. Worth it once GTAO exists, which computes both.
- **Fading IBL specular by the sun's shadow**, to take the sky's sheen off shadowed faces. Tried, with the reflection scaled by `mix(0.3, 1, sun visibility)`: it does dim the sheen on faces turned from the sun, but it isn't physical. A face that the sun can't see still sees the sky, and its sky reflection is real, which is why outdoor shadows are blue. The 0.3 would be a magic number, it would change every golden with a shadow-casting light, and it couldn't tell a face in a crevice from one turned away in the open. Measured on the campsite's boulder, most of what's left on its shadowed side is diffuse sky light, not reflection: with the reflection removed entirely, or the rock's roughness doubled, the face is still pale blue. See Consequences.
- **SSAO/GTAO.** Occlusion between objects (under the bench, inside the fire pit's ring) needs scene depth, not a per-mesh map. It stays in the rendering backlog, and composes with this: the two are multiplied.

## Consequences

- The campsite's props and ground use their ARM maps' AO. The bench's inside corners, the fire pit's inner faces, the crate's seams and the rocks' cracks lose their sky light and reflection; about 65% of the default view's pixels change, by 4–5 levels on average and up to ~70 in the deepest cavities. Flat faces don't change, by design. See `games/campsite/screenshots/2026-12-02-m4-occlusion-*`.
- **What's left of P15 is mostly not reflection, and a map can't fix it.** On the boulder's shadowed side, the reflection is about half the face's brightness (its normal map tilts many texels to grazing, where Fresnel reaches ~25%), but the rest is diffuse light from a sky-blue lower hemisphere: Poly Haven's "puresky" maps have no ground, so from 0° to −10° they're still bright blue (radiance ~0.3–1.0) and supply about 40% of a vertical face's irradiance, where a real ground would bounce a dim brown (~0.15). That's logged as campsite P37, with a ground-occluded lower hemisphere as the likely engine fix. Whether the rocks should also be rougher than their scans say is a look call for the play-test (the `roughness` factor already multiplies the map).
- The material bind group has a sixth entry; the glyph atlas, which shares the layout, fills it with its own view, as it does the other unused slots.
- A material that names a different occlusion texture from its metallic-roughness one pays a second upload, like any other map.

## Revisit when

- GTAO/SSAO lands: combine it with the map (multiply), and consider GTSO with the bent normal it produces in place of Lagarde's approximation.
- Reflection probes or SSR arrive: specular occlusion should then attenuate only the environment-map fallback, not reflections that already know the scene's geometry.
- An asset uses a second UV set or `KHR_texture_transform` for its occlusion map (glTF allows `texCoord: 1`; it's ignored today, like every map's).
- An importer sees enough ORM assets with no `occlusionTexture` that a per-import opt-in (a flag on `engine import`) earns its place.
