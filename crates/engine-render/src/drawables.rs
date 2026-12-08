//! Drawables kept across frames (ADR-0058).
//!
//! Most of a scene's drawables don't change from one frame to the next,
//! so a [`DrawableCache`] keeps what the frame derives from them: the
//! drawables themselves, their GPU state ([`Prepared`]), the frame's
//! class and material tables ([`FrameTables`]) and each view's culled
//! batches ([`ViewMemo`]).
//!
//! The world's archetypes carry change stamps (ADR-0077): an archetype
//! whose entities and drawn columns nothing has touched since the last
//! frame is skipped whole, so a still world costs nothing to sync. In an
//! archetype something touched, every drawable's components are compared,
//! bit for bit, with the copy the cache took of them (ADR-0058), since a
//! column handed out mutably may not have been written at all. What's
//! derived is keyed on *generations*, numbers handed out once per process
//! ([`fresh_generation`]) and replaced whenever what they stand for
//! changes, so equal keys mean equal inputs.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use engine_core::{JointPalette, Transform};
use glam::Mat4;

use crate::batch::{
    Batch, DrawKey, FrameDraws, MaterialUniform, ViewCount, WorldBounds, MATERIAL_WORDS,
};
use crate::components::{
    AlphaMode, Material, MeshKind, MeshLod, MeshRef, LOD_FADE, MAX_LOD_LEVELS,
};
use crate::error::RenderError;
use crate::terrain::TerrainChunk;
use engine_core::Terrain;

/// A number no other call in this process returns: a generation.
pub(crate) fn fresh_generation() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone)]
pub(crate) struct Drawable {
    /// Identifies this drawable's ECS entity across frames — the key
    /// `draw()`'s joint-matrix pool (Phase 6) uses to reuse a skinned
    /// mesh's GPU buffer instead of creating a fresh one every frame.
    pub entity: hecs::Entity,
    pub transform: Transform,
    pub mesh: MeshKind,
    pub color: [f32; 3],
    pub roughness: f32,
    pub metallic: f32,
    pub texture: Option<String>,
    /// Content hash of a texture whose G channel modulates `roughness` and
    /// B channel modulates `metallic` per-pixel (glTF's own channel
    /// convention for `metallicRoughnessTexture`) — see Phase 2 /
    /// ADR-0019. `None` renders identically to Phase 1 (scalars only).
    pub metallic_roughness_texture: Option<String>,
    /// Content hash of a tangent-space normal map — see Phase 3 / ADR-0019.
    /// `None` renders identically to Phase 2 (the flat-normal default, a
    /// mathematically exact no-op).
    pub normal_texture: Option<String>,
    pub normal_scale: f32,
    /// Content hash of an sRGB emissive texture (ADR-0037) multiplying
    /// `emissive` per-pixel. `None` samples the shared white texture.
    pub emissive_texture: Option<String>,
    /// Linear emissive radiance, validated by `validate_emissive` in
    /// `extract_scene`.
    pub emissive: [f32; 3],
    /// Content hash of an occlusion map (ADR-0043), R channel, linear.
    /// Often the same hash as `metallic_roughness_texture` (an ORM map).
    pub occlusion_texture: Option<String>,
    /// The strength the shader sees, from `occlusion_strength_for`: 0 when
    /// there's no occlusion map.
    pub occlusion_strength: f32,
    /// `[scale_u, scale_v, offset_u, offset_v]`, validated by
    /// `validate_uv_transform` in `extract_scene`.
    pub uv_transform: [f32; 4],
    /// `[cos, sin]` of the material's `uv_rotation` (ADR-0049), validated
    /// by `validate_uv_rotation`.
    pub uv_rotation: [f32; 2],
    /// glTF's `doubleSided` (ADR-0049): drawn with no culling in both
    /// passes, back faces lit with the normal reversed.
    pub double_sided: bool,
    /// `MeshRef.visible` (ADR-0060): drawn in the camera's view. A hidden
    /// mesh also has `casts_shadow` and `in_light_probes` cleared, so it's
    /// drawn nowhere, but it stays in the list (and prepared), so hiding
    /// or showing it changes one drawable, not the list's structure.
    pub visible: bool,
    /// `MeshRef.casts_shadow` (ADR-0051), and visible: drawn into every
    /// shadow view, or into none.
    pub casts_shadow: bool,
    /// `MeshRef.two_sided_shadow` (ADR-0053): drawn into the shadow views
    /// with no culling, as a double-sided material is.
    pub two_sided_shadow: bool,
    /// `MeshRef.in_light_probes` (ADR-0054), and visible: seen by the
    /// light probes' captures, and casting shadows in them.
    pub in_light_probes: bool,
    /// How the base color's alpha is used (ADR-0048), and the material's
    /// `alpha` factor and `alpha_cutoff`, validated by `validate_alpha`.
    pub alpha_mode: AlphaMode,
    pub alpha: f32,
    pub alpha_cutoff: f32,
    /// A content hash into the `SkinData` asset store, plus the same
    /// entity's `JointPalette` matrices (if any) — both must be present to
    /// actually draw skinned; see `draw()`'s `use_skinned` check for why a
    /// `skin` with no palette yet falls back to an ordinary static draw
    /// rather than erroring or guessing a joint count.
    pub skin: Option<String>,
    pub joint_matrices: Option<Vec<[[f32; 4]; 4]>>,
    /// Content hash into the `TangentData` asset store — `None` for any
    /// mesh with no normal map assigned (see `MeshRef.tangent`'s doc
    /// comment).
    pub tangent: Option<String>,
    /// Which of its entity's levels of detail this is (ADR-0068): 0 for the
    /// `MeshRef`'s own mesh, `k` for `lod.levels[k - 1]`.
    pub level: u8,
    /// The screen sizes it's drawn at, for an entity with levels of detail.
    pub lod: Option<LodBand>,
    /// An impostor (ADR-0069): its grid's views along a side. Drawn on a
    /// camera-facing card, with `texture` and `normal_texture` its color
    /// and normal atlases, `transform` taking the unit sphere to the
    /// level's sphere.
    pub impostor: Option<u32>,
    /// A terrain's chunk at `level` (ADR-0070): drawn with its own mesh,
    /// textures and pipelines, which the chunk names.
    pub terrain: Option<TerrainChunk>,
}

impl Drawable {
    /// Which part of its entity this is, for counting what a view drew:
    /// a terrain's chunk, or `u32::MAX` for its mesh.
    pub fn part(&self) -> u32 {
        self.terrain.as_ref().map_or(u32::MAX, |t| t.chunk)
    }
}

/// The screen sizes one level of detail is drawn at (ADR-0068): from `lo`
/// up to `hi`, crossfading with its neighbours near each end. A screen
/// size is measured by the entity's sphere, `center` and `radius` in its
/// mesh's space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LodBand {
    pub center: glam::Vec3,
    pub radius: f32,
    /// 0 for the coarsest level with a mesh.
    pub lo: f32,
    /// Infinite for the mesh itself, level 0.
    pub hi: f32,
}

/// An entity's drawables: its `MeshRef`'s mesh, then one per level of
/// detail that has a mesh (ADR-0068), each with its band of screen sizes.
/// A level without a mesh draws nothing, so has no drawable; the band
/// before it ends where it starts.
pub(crate) fn expand_levels(base: Drawable, lod: Option<&MeshLod>) -> Vec<Drawable> {
    let Some(lod) = lod else {
        return vec![base];
    };
    let center = glam::Vec3::from(lod.center);
    // Level k is drawn from the next level's `below` (0 past the last) up
    // to its own (infinite for the mesh itself).
    let below = |k: usize| match k {
        0 => f32::INFINITY,
        k => lod.levels[k - 1].below,
    };
    let band = |k: usize| LodBand {
        center,
        radius: lod.radius,
        lo: lod.levels.get(k).map_or(0.0, |l| l.below),
        hi: below(k),
    };
    let mut out = Vec::with_capacity(1 + lod.levels.len());
    out.push(Drawable {
        level: 0,
        lod: Some(band(0)),
        ..base.clone()
    });
    for (k, level) in lod.levels.iter().enumerate() {
        if let Some(impostor) = &level.impostor {
            out.push(impostor_drawable(
                &base,
                lod,
                impostor,
                (k + 1) as u8,
                band(k + 1),
            ));
            continue;
        }
        let Some(mesh) = &level.mesh else { continue };
        out.push(Drawable {
            mesh: MeshKind::Asset(mesh.clone()),
            tangent: level.tangent.clone(),
            level: (k + 1) as u8,
            lod: Some(band(k + 1)),
            ..base.clone()
        });
    }
    out
}

/// An impostor level's drawable (ADR-0069): the entity's transform moved
/// and scaled to the level's sphere, so the card's model matrix takes the
/// unit sphere to it (and its band is the unit sphere's); the atlases as
/// its textures; a two-sided cutout lit with the material's roughness.
/// Light probes don't capture it.
fn impostor_drawable(
    base: &Drawable,
    lod: &MeshLod,
    impostor: &crate::components::Impostor,
    level: u8,
    band: LodBand,
) -> Drawable {
    let t = base.transform;
    let center = glam::Vec3::from(lod.center);
    Drawable {
        transform: Transform {
            position: t.position + t.rotation * (t.scale * center),
            rotation: t.rotation,
            scale: t.scale * lod.radius,
        },
        mesh: MeshKind::Cube,
        color: [1.0; 3],
        metallic: 0.0,
        texture: Some(impostor.color.clone()),
        metallic_roughness_texture: None,
        normal_texture: Some(impostor.normal.clone()),
        // The grid's size, for the shaders (`u.material.z`).
        normal_scale: impostor.views as f32,
        emissive_texture: None,
        emissive: [0.0; 3],
        occlusion_texture: None,
        occlusion_strength: 0.0,
        uv_transform: [1.0, 1.0, 0.0, 0.0],
        uv_rotation: [1.0, 0.0],
        double_sided: true,
        two_sided_shadow: true,
        in_light_probes: false,
        alpha_mode: AlphaMode::Mask,
        alpha: 1.0,
        alpha_cutoff: 0.5,
        skin: None,
        joint_matrices: None,
        tangent: None,
        level,
        lod: Some(LodBand {
            center: glam::Vec3::ZERO,
            radius: 1.0,
            ..band
        }),
        impostor: Some(impostor.views),
        ..base.clone()
    }
}

impl Drawable {
    /// The material factors the shaders read (`draw_bindings.wgsl`'s
    /// `Material`), shared by every pass that draws this drawable. A
    /// cutout's shadow reads only its alpha, UV transform and cutoff.
    pub fn material_uniform(&self) -> MaterialUniform {
        MaterialUniform {
            color: [self.color[0], self.color[1], self.color[2], self.alpha],
            material: [
                self.roughness,
                self.metallic,
                self.normal_scale,
                self.occlusion_strength,
            ],
            uv_transform: self.uv_transform,
            emissive: [
                self.emissive[0],
                self.emissive[1],
                self.emissive[2],
                self.alpha_cutoff,
            ],
            uv_rotation: [
                self.uv_rotation[0],
                self.uv_rotation[1],
                if self.double_sided { 1.0 } else { 0.0 },
                0.0,
            ],
        }
    }
}

/// One drawable's GPU state (ADR-0055), shared by every view that draws
/// it: see `AssetCaches::prepare`. Kept across frames while the
/// drawable doesn't change (ADR-0058).
pub(crate) struct Prepared {
    pub model: Mat4,
    pub vertex: wgpu::Buffer,
    pub index: wgpu::Buffer,
    pub count: u32,
    /// Its material textures (the shared white set when untextured).
    pub textures: wgpu::BindGroup,
    /// A skinned mesh's joint matrices; it draws skinned exactly when set.
    pub joints: Option<wgpu::BindGroup>,
    /// Its bounds in the world; `None` (skinned, whose bind-pose bounds
    /// don't hold its animation) is never culled.
    pub bounds: Option<WorldBounds>,
}

/// The components an entity's drawables were built from, compared bit
/// for bit with the world's each frame. Floats compare by their bits, so
/// `-0.0` and `0.0` differ and a NaN equals itself: the comparison is
/// exactly "would building the drawables again give the same bits".
struct Source {
    transform: Transform,
    kind: SourceKind,
}

// Nearly every source is a mesh, so boxing it to shrink the rare terrain
// would cost an allocation where none saves anything.
#[allow(clippy::large_enum_variant)]
enum SourceKind {
    Mesh {
        mesh: MeshRef,
        material: Material,
        palette: Option<JointPalette>,
    },
    Terrain(Terrain),
}

/// The query whose items are drawn meshes, and the one whose items are
/// terrains (ADR-0070), in that order.
type MeshQuery<'a> = (
    &'a Transform,
    &'a MeshRef,
    &'a Material,
    Option<&'a JointPalette>,
);
type TerrainQuery<'a> = (&'a Transform, &'a Terrain);

/// One archetype a sync reads drawables from, with its change stamps
/// (ADR-0077): equal to the last sync's means none of its drawables can
/// have changed. A structure stamp is never shared by two archetypes, so
/// it identifies the archetype too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ArchetypeStamps {
    structure: u64,
    len: u32,
    /// Its `Transform`, then its `MeshRef`, `Material` and `JointPalette`
    /// (0 without one) or its `Terrain`.
    columns: [u64; 4],
}

/// Every archetype a sync reads, in the order the sync's queries visit
/// them (the world's archetype order, meshes then terrains), skipping
/// empty ones, which add no items.
fn archetype_stamps(world: &hecs::World) -> Vec<ArchetypeStamps> {
    fn stamp<T: hecs::Component>(a: &hecs::Archetype) -> u64 {
        a.change_stamp::<T>().unwrap_or(0)
    }
    let meshes = world
        .archetypes()
        .filter(|a| !a.is_empty() && a.satisfies::<MeshQuery<'_>>())
        .map(|a| ArchetypeStamps {
            structure: a.structure_stamp(),
            len: a.len(),
            columns: [
                stamp::<Transform>(a),
                stamp::<MeshRef>(a),
                stamp::<Material>(a),
                stamp::<JointPalette>(a),
            ],
        });
    let terrains = world
        .archetypes()
        .filter(|a| !a.is_empty() && a.satisfies::<TerrainQuery<'_>>())
        .map(|a| ArchetypeStamps {
            structure: a.structure_stamp(),
            len: a.len(),
            columns: [stamp::<Transform>(a), stamp::<Terrain>(a), 0, 0],
        });
    meshes.chain(terrains).collect()
}

/// Whether each item of the sync's queries, in their order, is untouched
/// since the last sync (ADR-0077), given its archetypes' stamps then
/// (`old`, by structure stamp) and now (`now`, as `archetype_stamps` read
/// them), and a change stamp taken when that sync began. An item is
/// untouched when its archetype is the same one with the same rows, and
/// each of its drawn columns either wasn't handed out mutably since, or
/// was but not its row. Its components are then what the cache copied.
fn untouched_items(
    world: &hecs::World,
    old: &[ArchetypeStamps],
    now: &[ArchetypeStamps],
    since: u64,
) -> Vec<bool> {
    let old: HashMap<u64, ArchetypeStamps> = old.iter().map(|a| (a.structure, *a)).collect();
    fn rows<T: hecs::Component>(a: &hecs::Archetype, since: u64, clean: &mut [bool]) {
        if let Some(stamps) = a.row_change_stamps::<T>() {
            for (clean, stamp) in clean.iter_mut().zip(stamps) {
                *clean &= stamp <= since;
            }
        }
    }
    let meshes = world
        .archetypes()
        .filter(|a| !a.is_empty() && a.satisfies::<MeshQuery<'_>>())
        .map(|a| (a, 0));
    let terrains = world
        .archetypes()
        .filter(|a| !a.is_empty() && a.satisfies::<TerrainQuery<'_>>())
        .map(|a| (a, 1));
    let mut clean = Vec::new();
    for ((a, kind), stamps) in meshes.chain(terrains).zip(now) {
        let start = clean.len();
        let Some(before) = old.get(&stamps.structure) else {
            clean.resize(start + a.len() as usize, false);
            continue;
        };
        clean.resize(start + a.len() as usize, true);
        let rows_of = &mut clean[start..];
        for (c, (&then, &now)) in before.columns.iter().zip(&stamps.columns).enumerate() {
            if then == now {
                continue;
            }
            match (kind, c) {
                (_, 0) => rows::<Transform>(a, since, rows_of),
                (0, 1) => rows::<MeshRef>(a, since, rows_of),
                (0, 2) => rows::<Material>(a, since, rows_of),
                (0, 3) => rows::<JointPalette>(a, since, rows_of),
                (_, 1) => rows::<Terrain>(a, since, rows_of),
                _ => {}
            }
        }
    }
    clean
}

/// What the last sync changed (ADR-0077), so what's derived from the
/// drawables can follow only that: the list it started from, and the
/// drawables it rebuilt in place, each with the interned numbers it had.
/// `rebuilt` is `None` when anything else changed (an entity added,
/// removed or reordered, or every drawable's GPU state forgotten).
#[derive(Debug, Clone, Default)]
pub(crate) struct Changed {
    pub since: u64,
    pub rebuilt: Option<Vec<(u32, Option<DrawIds>)>>,
}

/// What one of the world's drawn entities is, as the sync reads it: its
/// mesh and material, or its terrain (ADR-0070). An entity with both has
/// a span for each.
#[derive(Clone, Copy)]
pub(crate) enum Item<'a> {
    Mesh(&'a MeshRef, &'a Material, Option<&'a JointPalette>),
    Terrain(&'a Terrain),
}

impl Item<'_> {
    /// Which of an entity's spans it is.
    fn kind(&self) -> u8 {
        match self {
            Item::Mesh(..) => 0,
            Item::Terrain(_) => 1,
        }
    }
}

fn bits<const N: usize>(values: [f32; N]) -> [u32; N] {
    values.map(f32::to_bits)
}

impl Source {
    fn of(t: &Transform, item: Item<'_>) -> Self {
        Self {
            transform: *t,
            kind: match item {
                Item::Mesh(m, mat, palette) => SourceKind::Mesh {
                    mesh: m.clone(),
                    material: mat.clone(),
                    palette: palette.cloned(),
                },
                Item::Terrain(terrain) => SourceKind::Terrain(terrain.clone()),
            },
        }
    }

    fn same(&self, t: &Transform, item: Item<'_>) -> bool {
        if !same_transform(&self.transform, t) {
            return false;
        }
        match (&self.kind, item) {
            (
                SourceKind::Mesh {
                    mesh,
                    material,
                    palette: kept,
                },
                Item::Mesh(m, mat, palette),
            ) => {
                same_mesh_ref(mesh, m)
                    && same_material(material, mat)
                    && match (kept, palette) {
                        (None, None) => true,
                        (Some(a), Some(b)) => {
                            a.matrices.len() == b.matrices.len()
                                && palette_words(a).eq(palette_words(b))
                        }
                        _ => false,
                    }
            }
            (SourceKind::Terrain(a), Item::Terrain(b)) => same_terrain(a, b),
            _ => false,
        }
    }
}

/// A palette's matrices as bits, so NaN equals itself and -0 doesn't equal
/// 0; compared in place, with no copies.
fn palette_words(p: &JointPalette) -> impl Iterator<Item = u32> + '_ {
    p.matrices.iter().flatten().flatten().map(|v| v.to_bits())
}

fn same_terrain(a: &Terrain, b: &Terrain) -> bool {
    // Destructured, so a new field can't be left out of the comparison.
    let Terrain {
        heightmap,
        size,
        height_range,
        layers,
        macro_variation,
        casts_shadow,
        in_light_probes,
        visible,
    } = a;
    *heightmap == b.heightmap
        && bits(*size) == bits(b.size)
        && bits(*height_range) == bits(b.height_range)
        && macro_variation.to_bits() == b.macro_variation.to_bits()
        && *casts_shadow == b.casts_shadow
        && *in_light_probes == b.in_light_probes
        && *visible == b.visible
        && layers.len() == b.layers.len()
        && layers.iter().zip(&b.layers).all(|(a, b)| {
            let engine_core::TerrainLayer {
                color,
                texture,
                normal_texture,
                arm_texture,
                height_texture,
                roughness,
                normal_scale,
                tile,
                mask,
                height_blend,
            } = a;
            bits(*color) == bits(b.color)
                && *texture == b.texture
                && *normal_texture == b.normal_texture
                && *arm_texture == b.arm_texture
                && *height_texture == b.height_texture
                && bits([*roughness, *normal_scale, *tile, *height_blend])
                    == bits([b.roughness, b.normal_scale, b.tile, b.height_blend])
                && *mask == b.mask
        })
}

fn same_transform(a: &Transform, b: &Transform) -> bool {
    // Destructured, so a new field can't be left out of the comparison.
    let Transform {
        position,
        rotation,
        scale,
    } = a;
    bits(position.to_array()) == bits(b.position.to_array())
        && bits(rotation.to_array()) == bits(b.rotation.to_array())
        && bits(scale.to_array()) == bits(b.scale.to_array())
}

fn same_mesh_ref(a: &MeshRef, b: &MeshRef) -> bool {
    // Destructured, so a new field can't be left out of the comparison.
    let MeshRef {
        mesh,
        skin,
        tangent,
        casts_shadow,
        two_sided_shadow,
        in_light_probes,
        visible,
        lod,
    } = a;
    *mesh == b.mesh
        && *skin == b.skin
        && *tangent == b.tangent
        && *casts_shadow == b.casts_shadow
        && *two_sided_shadow == b.two_sided_shadow
        && *in_light_probes == b.in_light_probes
        && *visible == b.visible
        && match (lod, &b.lod) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                let MeshLod {
                    center,
                    radius,
                    levels,
                } = a;
                bits(*center) == bits(b.center)
                    && radius.to_bits() == b.radius.to_bits()
                    && levels.len() == b.levels.len()
                    && levels.iter().zip(&b.levels).all(|(a, b)| {
                        let crate::components::LodLevel {
                            below,
                            mesh,
                            tangent,
                            impostor,
                        } = a;
                        below.to_bits() == b.below.to_bits()
                            && *mesh == b.mesh
                            && *tangent == b.tangent
                            && *impostor == b.impostor
                    })
            }
            _ => false,
        }
}

fn same_material(a: &Material, b: &Material) -> bool {
    // Destructured, so a new field can't be left out of the comparison.
    let Material {
        color,
        texture,
        roughness,
        metallic,
        metallic_roughness_texture,
        normal_texture,
        normal_scale,
        uv_scale,
        uv_offset,
        uv_rotation,
        emissive,
        emissive_texture,
        occlusion_texture,
        occlusion_strength,
        alpha_mode,
        alpha,
        alpha_cutoff,
        double_sided,
    } = a;
    bits(*color) == bits(b.color)
        && *texture == b.texture
        && bits([*roughness, *metallic, *normal_scale])
            == bits([b.roughness, b.metallic, b.normal_scale])
        && *metallic_roughness_texture == b.metallic_roughness_texture
        && *normal_texture == b.normal_texture
        && bits(*uv_scale) == bits(b.uv_scale)
        && bits(*uv_offset) == bits(b.uv_offset)
        && uv_rotation.to_bits() == b.uv_rotation.to_bits()
        && bits(*emissive) == bits(b.emissive)
        && *emissive_texture == b.emissive_texture
        && *occlusion_texture == b.occlusion_texture
        && bits([*occlusion_strength, *alpha, *alpha_cutoff])
            == bits([b.occlusion_strength, b.alpha, b.alpha_cutoff])
        && *alpha_mode == b.alpha_mode
        && *double_sided == b.double_sided
}

/// Builds an entity's drawables from its components, validating them:
/// one, or one per level of detail (`expand_levels`). `extract_scene`
/// passes its own.
pub(crate) type BuildDrawable<'a> =
    dyn FnMut(hecs::Entity, &Transform, Item<'_>) -> Result<Vec<Drawable>, RenderError> + 'a;

/// Every drawable the last frame saw, and what was derived from them.
///
/// An entity is one drawable, or one per level of detail (ADR-0068), side
/// by side: its *span*.
pub(crate) struct DrawableCache {
    /// The drawables, in entity order, an entity's levels finest first.
    pub drawables: Vec<Drawable>,
    /// Each entity's span of `drawables`, in entity order.
    pub spans: Vec<Span>,
    /// Each entity's components, by span.
    sources: Vec<Source>,
    /// Each drawable's GPU state, `None` until `AssetCaches::prepare_cached`
    /// fills it.
    pub prepared: Vec<Option<Prepared>>,
    /// Each drawable's material and classes as interned numbers, `None`
    /// until `frame_tables` (`gpu/frame.rs`) fills it.
    pub ids: Vec<Option<DrawIds>>,
    /// What `ids` number.
    pub interned: Interned,
    /// Each drawable's stamp: the generation it was built in. Kept while
    /// it's unchanged, so anything derived from a drawable can tell whether
    /// it still holds by comparing stamps.
    pub stamps: Vec<u64>,
    /// For each item of the world's query, in the query's order, its index
    /// in `spans`: what lets a frame compare in place.
    query_order: Vec<u32>,
    /// Replaced whenever the entities change (one added or removed), which
    /// moves the drawables' indices.
    pub structure: u64,
    /// Replaced whenever the list changes at all: `structure`, any
    /// drawable rebuilt (its stamp is then older than this), or the GPU
    /// state forgotten.
    pub list: u64,
    /// Replaced whenever a drawable the light probes see (`in_light_probes`)
    /// is added, removed or changed.
    pub probe_seen: u64,
    /// The frame's tables, while `list` and the sample count hold.
    pub tables: Option<FrameTables>,
    /// What each view saw, kept up to date by `ViewMemo::batches`.
    pub views: HashMap<ViewSlot, ViewMemo>,
    /// The archetypes the last sync read, with their change stamps
    /// (ADR-0077).
    archetypes: Vec<ArchetypeStamps>,
    /// A change stamp taken as the last sync that read the world began:
    /// a row written since has a newer one.
    synced_at: u64,
    /// What the last sync changed.
    pub changed: Changed,
    /// The drawables that may lack their GPU state (`prepared`), or
    /// `None` for any of them: what preparing has to look at.
    pub unprepared: Option<Vec<u32>>,
}

impl Default for DrawableCache {
    fn default() -> Self {
        Self {
            drawables: Vec::new(),
            spans: Vec::new(),
            sources: Vec::new(),
            prepared: Vec::new(),
            ids: Vec::new(),
            interned: Interned::default(),
            stamps: Vec::new(),
            query_order: Vec::new(),
            structure: fresh_generation(),
            list: fresh_generation(),
            probe_seen: fresh_generation(),
            tables: None,
            views: HashMap::new(),
            archetypes: Vec::new(),
            synced_at: 0,
            changed: Changed::default(),
            unprepared: Some(Vec::new()),
        }
    }
}

/// One entity's drawables in the cache: `count` of them from `first`.
/// `kind` is which of its spans: its mesh (0) or its terrain (1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Span {
    pub entity: hecs::Entity,
    pub kind: u8,
    pub first: u32,
    pub count: u32,
}

/// What a sync changed, to replace the generations that stand for it.
#[derive(Default)]
struct Changes {
    list: bool,
    probe_seen: bool,
}

impl Changes {
    fn touched(&mut self, drawable: &Drawable) {
        self.list = true;
        self.probe_seen |= drawable.in_light_probes;
    }
}

impl DrawableCache {
    /// Makes the cache match `world`'s drawables, building only those that
    /// are new or changed. On an error (a drawable that fails validation)
    /// the cache is emptied, so nothing half-synced survives.
    pub fn sync(
        &mut self,
        world: &hecs::World,
        build: &mut BuildDrawable<'_>,
    ) -> Result<(), RenderError> {
        let result = self.try_sync(world, build);
        if result.is_err() {
            *self = Self::default();
        }
        result
    }

    fn try_sync(
        &mut self,
        world: &hecs::World,
        build: &mut BuildDrawable<'_>,
    ) -> Result<(), RenderError> {
        // Nothing touched any archetype drawn from (ADR-0077): nothing to
        // compare, and nothing changed.
        let since = self.list;
        let synced_at = hecs::fresh_change_stamp();
        let stamps = archetype_stamps(world);
        if stamps == self.archetypes {
            self.changed = Changed {
                since,
                rebuilt: Some(Vec::new()),
            };
            return Ok(());
        }
        let mut meshes = world.query::<MeshQuery<'_>>();
        let mut terrains = world.query::<TerrainQuery<'_>>();
        let items: Vec<(hecs::Entity, &Transform, Item<'_>)> = meshes
            .iter()
            .map(|(e, (t, m, mat, palette))| (e, t, Item::Mesh(m, mat, palette)))
            .chain(
                terrains
                    .iter()
                    .map(|(e, (t, terrain))| (e, t, Item::Terrain(terrain))),
            )
            .collect();
        // Only what's been handed out mutably since the last sync is
        // compared.
        let mut clean = untouched_items(world, &self.archetypes, &stamps, self.synced_at);
        if clean.len() != items.len() {
            // The queries didn't visit the archetypes as read: compare all.
            clean = vec![false; items.len()];
        }
        let mut changes = Changes::default();
        let mut rebuilt = Vec::new();
        // The common case: the same entities in the same order. Compared
        // in place, and a changed entity rebuilt in place while it keeps
        // its number of drawables; nothing else moves.
        let mut count = 0;
        let mut same_entities = true;
        for (&(e, t, item), &clean) in items.iter().zip(&clean) {
            let Some(&n) = self.query_order.get(count) else {
                same_entities = false;
                break;
            };
            count += 1;
            let n = n as usize;
            let span = self.spans[n];
            if span.entity != e || span.kind != item.kind() {
                same_entities = false;
                break;
            }
            if !clean && !self.sources[n].same(t, item) {
                let built = build(e, t, item)?;
                if built.len() != span.count as usize {
                    same_entities = false;
                    break;
                }
                for (k, drawable) in built.into_iter().enumerate() {
                    let i = span.first as usize + k;
                    changes.touched(&self.drawables[i]);
                    changes.touched(&drawable);
                    rebuilt.push((i as u32, self.ids[i]));
                    self.drawables[i] = drawable;
                    self.prepared[i] = None;
                    self.ids[i] = None;
                    self.stamps[i] = fresh_generation();
                }
                self.sources[n] = Source::of(t, item);
            }
        }
        let mut rebuilt = Some(rebuilt);
        if !(same_entities && count == self.spans.len()) {
            self.rebuild(&items, &clean, build, &mut changes)?;
            rebuilt = None;
        }
        match (&rebuilt, &mut self.unprepared) {
            (Some(rebuilt), Some(unprepared)) => {
                unprepared.extend(rebuilt.iter().map(|&(i, _)| i));
            }
            _ => self.unprepared = None,
        }
        self.archetypes = stamps;
        self.synced_at = synced_at;
        self.changed = Changed { since, rebuilt };
        if changes.list {
            self.list = fresh_generation();
        }
        if changes.probe_seen {
            self.probe_seen = fresh_generation();
        }
        Ok(())
    }

    /// Rebuilds the list when the entities changed (or only their order in
    /// the query, or an entity's number of levels), keeping every entity
    /// whose components are unchanged.
    fn rebuild(
        &mut self,
        items: &[(hecs::Entity, &Transform, Item<'_>)],
        clean: &[bool],
        build: &mut BuildDrawable<'_>,
        changes: &mut Changes,
    ) -> Result<(), RenderError> {
        type Prep = (Drawable, Option<Prepared>, Option<DrawIds>, u64);
        type Entry = ((hecs::Entity, u8), Source, Vec<Prep>);
        let index: HashMap<(hecs::Entity, u8), usize> = self
            .spans
            .iter()
            .enumerate()
            .map(|(n, span)| ((span.entity, span.kind), n))
            .collect();
        let before: Vec<(hecs::Entity, u32)> = self
            .drawables
            .iter()
            .map(|d| (d.entity, d.part()))
            .collect();
        let mut kept_items = std::mem::take(&mut self.drawables)
            .into_iter()
            .zip(std::mem::take(&mut self.prepared))
            .zip(std::mem::take(&mut self.ids))
            .zip(std::mem::take(&mut self.stamps))
            .map(|(((d, p), ids), stamp)| (d, p, ids, stamp));
        let mut old: Vec<Option<Entry>> = std::mem::take(&mut self.spans)
            .into_iter()
            .zip(std::mem::take(&mut self.sources))
            .map(|(span, source)| {
                let entity_items: Vec<Prep> =
                    kept_items.by_ref().take(span.count as usize).collect();
                Some(((span.entity, span.kind), source, entity_items))
            })
            .collect();
        let mut entries: Vec<Entry> = Vec::with_capacity(old.len());
        for (&(e, t, item), &clean) in items.iter().zip(clean) {
            let key = (e, item.kind());
            let slot = index.get(&key).map(|&n| &mut old[n]);
            let kept = slot.and_then(|s| s.take_if(|entry| clean || entry.1.same(t, item)));
            match kept {
                Some(entry) => entries.push(entry),
                None => {
                    if let Some(gone) = index.get(&key).and_then(|&n| old[n].take()) {
                        gone.2.iter().for_each(|item| changes.touched(&item.0));
                    }
                    let built = build(e, t, item)?;
                    built.iter().for_each(|d| changes.touched(d));
                    let source = Source::of(t, item);
                    let built = built
                        .into_iter()
                        .map(|d| (d, None, None, fresh_generation()))
                        .collect();
                    entries.push((key, source, built));
                }
            }
        }
        // Whatever wasn't claimed is gone.
        for gone in old.iter().flatten() {
            gone.2.iter().for_each(|item| changes.touched(&item.0));
        }

        // Entity order, as `extract_scene` always sorted them, an entity's
        // mesh before its terrain; the query's own order is the
        // archetypes', which a component added elsewhere can change.
        let mut order: Vec<u32> = (0..entries.len() as u32).collect();
        order.sort_by_key(|&q| {
            let (entity, kind) = entries[q as usize].0;
            (entity.to_bits(), kind)
        });
        self.query_order = vec![0; entries.len()];
        for (sorted, &q) in order.iter().enumerate() {
            self.query_order[q as usize] = sorted as u32;
        }
        let mut entries: Vec<Option<Entry>> = entries.into_iter().map(Some).collect();
        for &q in &order {
            let ((entity, kind), source, entity_items) = entries[q as usize].take().unwrap();
            self.spans.push(Span {
                entity,
                kind,
                first: self.drawables.len() as u32,
                count: entity_items.len() as u32,
            });
            self.sources.push(source);
            for (d, p, ids, stamp) in entity_items {
                self.drawables.push(d);
                self.prepared.push(p);
                self.ids.push(ids);
                self.stamps.push(stamp);
            }
        }
        if self
            .drawables
            .iter()
            .map(|d| (d.entity, d.part()))
            .ne(before)
        {
            self.structure = fresh_generation();
            changes.list = true;
        }
        Ok(())
    }

    /// Each drawable's part of what a view counts (`count_view`): a number
    /// shared by an entity's levels of detail, and by a terrain chunk's
    /// levels, in drawable order.
    pub fn parts(&self) -> Vec<u32> {
        part_numbers(&self.drawables.iter().collect::<Vec<_>>())
    }

    /// How many things the frame could draw: an entity's mesh is one, and
    /// each of a terrain's chunks.
    pub fn things(&self) -> (u32, u32) {
        let mut chunks = 0;
        for span in &self.spans {
            if span.kind == 1 {
                let first = &self.drawables[span.first as usize];
                chunks += first
                    .terrain
                    .as_ref()
                    .map_or(0, |t| t.geometry.chunks.len() as u32);
            }
        }
        let meshes = self.spans.iter().filter(|s| s.kind == 0).count() as u32;
        (meshes + chunks, chunks)
    }

    /// Forgets every drawable's GPU state, for when a mesh or texture it
    /// may hold was evicted from the context's caches: rebuilt, two
    /// drawables of one mesh could hold different buffers and batch apart.
    pub fn forget_prepared(&mut self) {
        self.prepared.iter_mut().for_each(|p| *p = None);
        self.forget_ids((0, false));
        self.list = fresh_generation();
        self.changed.rebuilt = None;
        self.unprepared = None;
    }

    /// Forgets every drawable's interned numbers and what they number,
    /// which holds GPU handles; `pipelines` is the sample count and haze
    /// (ADR-0071) of the main pipelines the new ones are for.
    pub fn forget_ids(&mut self, pipelines: (u32, bool)) {
        self.ids.iter_mut().for_each(|i| *i = None);
        self.interned = Interned {
            pipelines,
            ..Interned::default()
        };
    }

    /// Every drawable's GPU state; all of it must have been prepared.
    pub fn prepared(&self) -> impl ExactSizeIterator<Item = &Prepared> + '_ {
        self.prepared
            .iter()
            .map(|p| p.as_ref().expect("prepared before use"))
    }
}

/// A drawable's material and its classes in the main pass and the shadow
/// views, as numbers into `Interned`, so the frame's tables can be
/// renumbered in first-use order without hashing anything (ADR-0058).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DrawIds {
    pub material: u32,
    /// `None` for a hidden drawable (ADR-0060).
    pub main: Option<u32>,
    /// Its crossfading main draw (ADR-0068): `None` without levels of
    /// detail, or hidden.
    pub fade: Option<u32>,
    /// `None` for a drawable that casts no shadow.
    pub shadow: Option<u32>,
}

/// Equal keys get one number, the next free one.
pub(crate) struct Interner<K> {
    ids: HashMap<K, u32>,
    pub keys: Vec<K>,
}

impl<K> Default for Interner<K> {
    fn default() -> Self {
        Self {
            ids: HashMap::new(),
            keys: Vec::new(),
        }
    }
}

impl<K: std::hash::Hash + Eq + Clone> Interner<K> {
    pub fn id(&mut self, key: K) -> u32 {
        if let Some(&id) = self.ids.get(&key) {
            return id;
        }
        let id = self.keys.len() as u32;
        self.ids.insert(key.clone(), id);
        self.keys.push(key);
        id
    }
}

/// The materials (by bits) and draw keys the drawables' `DrawIds` number.
/// A key's `material` is an interned material, not an offset; in a shadow
/// key, `NO_MATERIAL` for a depth-only draw. Never shrunk, only dropped
/// whole (`DrawableCache::forget_ids`), when the sample count or the
/// haze (which pick the main pipelines) changes, or
/// it grows well past what the drawables use (materials that animate add
/// one a frame).
#[derive(Default)]
pub(crate) struct Interned {
    /// The sample count, and whether there's haze (ADR-0071), that the
    /// main keys' pipelines are for.
    pub pipelines: (u32, bool),
    pub materials: Interner<[u32; MATERIAL_WORDS]>,
    pub main: Interner<DrawKey>,
    pub shadow: Interner<DrawKey>,
}

/// A shadow key's material when the draw reads none (depth only).
pub(crate) const NO_MATERIAL: u32 = u32::MAX;

/// The view height, in pixels, at which the importer's levels of detail
/// put at most a triangle on a pixel and their error within one
/// (ADR-0068).
const LOD_REFERENCE_HEIGHT: f32 = engine_assets::lod::REFERENCE_HEIGHT;

impl Interned {
    /// Whether it holds far more than `drawables` can use.
    pub fn is_bloated(&self, drawables: usize) -> bool {
        let limit = 2 * drawables + 1024;
        self.materials.keys.len() > limit
            || self.main.keys.len() > limit
            || self.shadow.keys.len() > limit
    }
}

/// What a frame's mesh passes share, derived from the drawables alone
/// (and the sample count and haze, which pick the main pipelines): the model
/// matrices and material table, each drawable's class in the main pass
/// and in the shadow views, and its bounds. Rebuilt only when the list
/// changes (ADR-0058).
pub(crate) struct FrameTables {
    /// `(DrawableCache::list, (msaa, haze))` it was built for.
    pub key: (u64, (u32, bool)),
    /// A generation of its own, which batches key on. Kept by a rebuild
    /// that leaves every class as it was (ADR-0065).
    pub id: u64,
    /// The frame's group 0 before any view: models and materials.
    pub template: FrameDraws,
    pub main_keys: Vec<DrawKey>,
    /// `None` for a hidden drawable (ADR-0060).
    pub main_class: Vec<Option<u32>>,
    /// A level of detail's class while it crossfades (ADR-0068): the same
    /// draw through its pipeline's dithered variant. `None` for a drawable
    /// without levels, or a hidden one.
    pub fade_class: Vec<Option<u32>>,
    pub shadow_keys: Vec<DrawKey>,
    /// `None` for a drawable that casts no shadow.
    pub shadow_class: Vec<Option<u32>>,
    pub bounds: Vec<Option<WorldBounds>>,
    /// Each drawable's band of screen sizes in the world (ADR-0068), for
    /// an entity with levels of detail.
    pub lod: Vec<Option<WorldLod>>,
    /// Whether any drawable has one: only then does a view's culling
    /// depend on where it's seen from.
    pub has_lod: bool,
    /// Each drawable's level (`Drawable::level`) and its entity's span,
    /// for the stats.
    pub level: Vec<u8>,
    pub span: Vec<u32>,
}

/// A level of detail's band (`LodBand`) with its sphere in the world.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct WorldLod {
    pub center: glam::Vec3,
    pub radius: f32,
    pub lo: f32,
    pub hi: f32,
}

impl WorldLod {
    /// The band moved into the world by `model`: the sphere's centre
    /// moved, its radius scaled by the largest axis scale.
    pub fn new(band: &LodBand, model: Mat4) -> Self {
        let (center, radius) = crate::batch::world_sphere(model, (band.center, band.radius));
        Self {
            center,
            radius,
            lo: band.lo,
            hi: band.hi,
        }
    }

    /// Whether `eye` draws this level, and how: `Some(0)` whole, a fade
    /// code (`fade_code`) while it crossfades with a neighbour, `None` not
    /// at all.
    pub fn select(&self, eye: &LodEye) -> Option<u8> {
        let s = eye.screen_size(self.center, self.radius);
        if !eye.fade {
            return (s >= self.lo && s < self.hi).then_some(0);
        }
        let f = LOD_FADE;
        if s >= self.hi * f || s < self.lo / f {
            return None;
        }
        // The finer level's weight across a switch at `t`: 0 at `t / f`,
        // 1 at `t * f`, in 127ths. Both levels round the same number, so
        // their samples are exact complements.
        let weight = |t: f32| -> u8 {
            let w = ((s / t).ln() / f.ln() + 1.0) * 0.5;
            (w.clamp(0.0, 1.0) * 127.0).round() as u8
        };
        if self.hi.is_finite() && s >= self.hi / f {
            // The coarser side of the switch above: what the finer level
            // leaves.
            let q = weight(self.hi);
            return (q < 127).then_some(FADE_INVERT | q);
        }
        if self.lo > 0.0 && s < self.lo * f {
            // The finer side of the switch below.
            let q = weight(self.lo);
            return (q > 0).then_some(q);
        }
        Some(0)
    }
}

/// A fade code's flag for "keep the samples the threshold doesn't"
/// (ADR-0068); its low seven bits are the threshold in 127ths. 0 is no
/// fade. The shader's `fade_mask` reads it.
pub(crate) const FADE_INVERT: u8 = 0x80;

/// The bits of a visible-list entry that are a drawable's index; the top
/// eight are its fade code (`draw_bindings.wgsl`'s `instance_model`).
pub(crate) const INDEX_MASK: u32 = 0x00ff_ffff;

/// A visible-list entry: a drawable's index and its fade code.
pub(crate) fn encode_visible(index: usize, fade: u8) -> u32 {
    debug_assert!(index as u32 <= INDEX_MASK);
    index as u32 | (u32::from(fade) << 24)
}

/// Where a view's levels of detail are chosen from (ADR-0068): the
/// points it's seen from (the screen size is the largest from any of
/// them), the projection's vertical scale (`1 / tan(fov_y / 2)`), and
/// whether levels crossfade or switch outright.
///
/// `limit` caps the screen size at `radius · limit` (ADR-0076): a view
/// whose texels are a fixed size in the world (a sun cascade's) resolves
/// no finer detail than a level drawn at the size the sphere covers in
/// it, however near the eye is. Infinite for no cap.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LodEye {
    pub points: Vec<glam::Vec3>,
    pub scale: f32,
    pub fade: bool,
    pub limit: f32,
}

impl LodEye {
    /// The share of the view's height a sphere covers: its diameter over
    /// the view's height at its distance, at most `radius · limit`.
    pub fn screen_size(&self, center: glam::Vec3, radius: f32) -> f32 {
        self.points
            .iter()
            .map(|p| radius * self.scale / p.distance(center).max(1e-6))
            .fold(0.0, f32::max)
            .min(radius * self.limit)
    }

    /// This eye with its screen sizes capped for an orthographic view
    /// whose texels are `texel` metres (ADR-0076): a sphere covers
    /// `2 · radius / texel` texels, which is the screen size it would have
    /// at that many pixels of the levels' 1,080-pixel reference height.
    pub fn limited_to_texel(&self, texel: f32) -> Self {
        Self {
            limit: self.limit.min(2.0 / (texel * LOD_REFERENCE_HEIGHT)),
            ..self.clone()
        }
    }

    /// The eye in bits, for a view's key.
    fn words(&self) -> Vec<u32> {
        let mut words: Vec<u32> = self
            .points
            .iter()
            .flat_map(|p| bits(p.to_array()))
            .collect();
        words.push(self.scale.to_bits());
        words.push(u32::from(self.fade));
        words.push(self.limit.to_bits());
        words
    }
}

/// Which of a frame's views a memo is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ViewSlot {
    Main,
    /// The frame's `i`th shadow view: the sun's cascades, then the local
    /// lights' views.
    Shadow(usize),
}

/// A view as culling sees it, in bits: its view-projection, for a spot's
/// view its cone, and where its levels of detail are chosen from, when
/// any drawable has them (ADR-0068).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ViewKey {
    pub view_proj: [u32; 16],
    pub cone: Option<[u32; 7]>,
    pub lod: Option<Vec<u32>>,
    /// What a sun cascade's casters must reach (ADR-0076), in bits.
    pub region: Option<Vec<u32>>,
}

impl ViewKey {
    pub fn new(view_proj: Mat4, cone: Option<[f32; 7]>) -> Self {
        Self {
            view_proj: bits(view_proj.to_cols_array()),
            cone: cone.map(bits),
            lod: None,
            region: None,
        }
    }

    /// The key with the view's casters also culled to `region`'s words.
    pub fn with_region(mut self, region: Option<Vec<u32>>) -> Self {
        self.region = region;
        self
    }

    /// The key with the view's levels of detail chosen from `eye`.
    pub fn with_lod(mut self, eye: Option<&LodEye>) -> Self {
        self.lod = eye.map(LodEye::words);
        self
    }
}

/// What one view saw (ADR-0058), kept across frames: the drawables that
/// pass its culling, and the batches made from them.
///
/// While the view and the entities hold, only drawables rebuilt since the
/// memo was last brought up to date (a stamp newer than `current`) are
/// tested again; any other drawable's bounds, and so its visibility, are
/// what they were. The batches are kept while the drawables that pass and
/// the tables' classes are (ADR-0065).
pub(crate) struct ViewMemo {
    view: ViewKey,
    /// `DrawableCache::structure` when `seen` was culled whole.
    structure: u64,
    /// `DrawableCache::list` when `seen` was last brought up to date.
    current: u64,
    /// The drawables that pass, in drawable order, as visible-list
    /// entries (`encode_visible`): each with its fade code.
    pub seen: Vec<u32>,
    /// Their stamps, in the same order: what a shadow map drawn from this
    /// view holds (`seen` names the casters; their stamps, their content).
    pub stamps: Vec<u64>,
    batched: Option<Batched>,
}

/// A view's batches as `FrameDraws::batch` made them: for the tables
/// with this id, the visible list in batch order and each batch's class
/// and length (`FrameDraws::replay`).
struct Batched {
    tables: u64,
    visible: Vec<u32>,
    batches: Vec<(u32, u32)>,
}

/// What a view's culling and batching read from the frame.
#[derive(Clone, Copy)]
pub(crate) struct CullInput<'a> {
    pub cache_structure: u64,
    pub cache_list: u64,
    pub stamps: &'a [u64],
    pub tables: &'a FrameTables,
    /// Whether this view draws a drawable, before culling: its fade code
    /// (0 whole, `WorldLod::select`), `None` for one it never draws (a
    /// drawable that casts no shadow, in a shadow view) or a level of
    /// detail it doesn't draw from where it's seen.
    pub select: &'a dyn Fn(usize) -> Option<u8>,
    /// A drawn drawable's class, faded or not.
    pub class: &'a dyn Fn(usize, bool) -> u32,
    pub class_count: usize,
}

impl ViewMemo {
    /// `slot`'s batches for the view `key` (ADR-0058): its memo brought up
    /// to date (only changed drawables tested again with `test`) or culled
    /// whole, then batched, or replayed when what passes and the tables'
    /// classes haven't changed.
    /// Appends to `frame`'s visible list. Returns the memo, for its stamps.
    pub fn batches<'m>(
        memos: &'m mut HashMap<ViewSlot, ViewMemo>,
        slot: ViewSlot,
        key: ViewKey,
        input: &CullInput<'_>,
        test: impl Fn(&WorldBounds) -> bool,
        frame: &mut FrameDraws,
    ) -> (Vec<Batch>, &'m ViewMemo) {
        let pick = |i: usize| -> Option<u32> {
            let fade = (input.select)(i)?;
            let shown = input.tables.bounds[i].is_none_or(|b| test(&b));
            shown.then(|| encode_visible(i, fade))
        };
        let memo = memos.entry(slot).or_insert_with(|| ViewMemo {
            view: key.clone(),
            structure: 0,
            current: 0,
            seen: Vec::new(),
            stamps: Vec::new(),
            batched: None,
        });
        if memo.view != key || memo.structure != input.cache_structure {
            // A new view, or the indices moved: cull it whole.
            memo.view = key;
            memo.structure = input.cache_structure;
            memo.seen = (0..input.stamps.len()).filter_map(pick).collect();
            memo.current = 0;
            memo.batched = None;
        } else if memo.current != input.cache_list {
            // The same view and indices: test again only what was rebuilt.
            let rebuilt: Vec<u32> = (0..input.stamps.len())
                .filter(|&i| input.stamps[i] > memo.current)
                .map(|i| i as u32)
                .collect();
            if !rebuilt.is_empty() {
                let kept = memo
                    .seen
                    .iter()
                    .copied()
                    .filter(|v| rebuilt.binary_search(&(v & INDEX_MASK)).is_err());
                let now = rebuilt.iter().filter_map(|&i| pick(i as usize));
                let mut seen: Vec<u32> = kept.chain(now).collect();
                seen.sort_unstable_by_key(|v| v & INDEX_MASK);
                if seen != memo.seen {
                    memo.seen = seen;
                    memo.batched = None;
                }
            }
        }
        if memo.current != input.cache_list {
            memo.current = input.cache_list;
            memo.stamps = memo
                .seen
                .iter()
                .map(|&v| input.stamps[(v & INDEX_MASK) as usize])
                .collect();
        }
        let batches = match &memo.batched {
            Some(kept) if kept.tables == input.tables.id => {
                frame.replay(&kept.visible, &kept.batches)
            }
            _ => {
                let start = frame.visible.len();
                let items = memo
                    .seen
                    .iter()
                    .map(|&v| (v, (input.class)((v & INDEX_MASK) as usize, v > INDEX_MASK)));
                let batches = frame.batch(input.class_count, items);
                memo.batched = Some(Batched {
                    tables: input.tables.id,
                    visible: frame.visible[start..].to_vec(),
                    batches: batches.iter().map(|b| (b.class, b.instances)).collect(),
                });
                batches
            }
        };
        (batches, memo)
    }
}

/// Numbers `drawables` (in order) by what a view counts as one thing: an
/// entity's mesh with its levels of detail, or one chunk of a terrain with
/// its levels.
pub(crate) fn part_numbers(drawables: &[&Drawable]) -> Vec<u32> {
    let mut n = 0u32;
    let mut last = None;
    drawables
        .iter()
        .map(|d| {
            let key = (d.entity, d.part());
            if last.is_some_and(|l| l != key) {
                n += 1;
            }
            last = Some(key);
            n
        })
        .collect()
}

/// What one view drew, as `PassStats::add_view` counts it (ADR-0068):
/// the entities it drew at least one level of, the instances at each
/// level, and those that crossfade. `seen` is the view's visible-list
/// entries in drawable order.
/// `level` and `span` are each drawable's level and entity.
pub(crate) fn count_view(seen: &[u32], level: &[u8], span: &[u32]) -> ViewCount {
    let mut count = ViewCount::default();
    let mut last_span = u32::MAX;
    for &v in seen {
        let i = (v & INDEX_MASK) as usize;
        if span[i] != last_span {
            count.entities += 1;
            last_span = span[i];
        }
        let level = (level[i] as usize).min(MAX_LOD_LEVELS);
        count.levels[level] += 1;
        count.faded += u32::from(v > INDEX_MASK);
    }
    count
}
