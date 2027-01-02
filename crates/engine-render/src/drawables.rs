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

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use engine_core::{JointPalette, Optic, Scatter, Sway, Transform};
use glam::{Mat4, Vec3};

use crate::batch::{
    Batch, DrawKey, FrameDraws, MaterialUniform, ViewCount, WorldBounds, MATERIAL_WORDS,
};
use crate::components::{
    AlphaMode, Material, MeshKind, MeshLod, MeshRef, ViewModel, LOD_FADE, MAX_LOD_LEVELS,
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
    /// `MeshRef.receives_decals` (ADR-0109), of a mesh that isn't skinned.
    pub receives_decals: bool,
    /// How the base color's alpha is used (ADR-0048), and the material's
    /// `alpha` factor and `alpha_cutoff`, validated by `validate_alpha`.
    pub alpha_mode: AlphaMode,
    pub alpha: f32,
    pub alpha_cutoff: f32,
    /// What a see-through material lets through (ADR-0107), all zero for
    /// any other, validated by `see_through_words`.
    pub see_through: [[f32; 4]; 2],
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
    /// A scatter's cell at `level` (ADR-0078): drawn once per placement in
    /// it, each with its own model matrix, instead of once at `transform`.
    pub cluster: Option<Cluster>,
    /// Its entity's `Sway` (ADR-0082), in this drawable's mesh's space:
    /// bent by the scene's wind.
    pub sway: Option<SwayParams>,
    /// A `ViewModel` (ADR-0122): `transform` is in the camera's space, and
    /// only the view models' pass draws it.
    pub view_model: bool,
    /// Whether the entity also carries an `Optic`: its mesh buffers are drawn
    /// by the optic lens pass inside the view-model render pass.
    pub optic: bool,
}

/// A drawable's `Sway` (ADR-0083): a mesh's as it is, or an impostor's
/// card's, whose unit space is the level's sphere (`impostor_drawable`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SwayParams {
    pub sway: Sway,
    /// An impostor's card: the sphere (centre and radius, in the mesh's
    /// space) its unit sphere is. `None` for a mesh.
    pub card: Option<(glam::Vec3, f32)>,
}

/// The sim's time is handed to the shaders modulo this many seconds
/// (ADR-0082), so an `f32` keeps it to half a millisecond however long a
/// game runs. Every frequency the shaders read is rounded to a multiple of
/// `1 / WIND_TIME_PERIOD` hertz, so each wave completes whole cycles in the
/// period and the wrap is seamless.
pub(crate) const WIND_TIME_PERIOD: f64 = 4096.0;

/// `frequency` rounded to the nearest multiple of `1 / WIND_TIME_PERIOD`
/// hertz (`WIND_TIME_PERIOD`), at least one.
pub(crate) fn sway_frequency(frequency: f32) -> f32 {
    let step = 1.0 / WIND_TIME_PERIOD;
    ((f64::from(frequency) / step).round().max(1.0) * step) as f32
}

/// The bend's two other frequencies, as multiples of its own (ADR-0083):
/// far from any small ratio, so the sum doesn't repeat for minutes.
const BEND_HARMONICS: [f32; 2] = [2.13, 0.41];
/// The detail's second frequency, as a multiple of its first.
const DETAIL_HARMONIC: f32 = 2.37;

impl SwayParams {
    /// A mesh's: its `Sway` as it is.
    pub fn of(sway: &Sway) -> Self {
        Self {
            sway: *sway,
            card: None,
        }
    }

    /// What the shaders read (`Material.sway*`, `draw_bindings.wgsl`).
    fn words(&self) -> [[f32; 4]; 5] {
        let s = &self.sway;
        let (up, offset) = s.placement_height();
        let origin = s.placement_origin();
        let per_metre = 1.0 / s.frame_scale();
        // An impostor's card is the mesh's sphere: its unit space's
        // heights, origin and metres are the sphere's. A card has no
        // pieces.
        let (up, offset, origin, per_metre, detail) = match self.card {
            None => (up, offset, origin, per_metre, s.detail),
            Some((center, radius)) => (
                up * radius,
                offset + up.dot(center),
                (origin - center) / radius,
                per_metre / radius,
                0.0,
            ),
        };
        let f = s.frequency;
        let g = s.detail_frequency;
        [
            [s.base, s.height, s.bend, detail],
            [per_metre, -origin.x, -origin.y, -origin.z],
            [up.x, up.y, up.z, offset],
            [
                sway_frequency(f),
                sway_frequency(f * BEND_HARMONICS[0]),
                sway_frequency(f * BEND_HARMONICS[1]),
                0.0,
            ],
            [
                sway_frequency(g),
                sway_frequency(g * DETAIL_HARMONIC),
                1.0 / s.detail_reach,
                match s.pivot {
                    engine_core::SwayPivot::Stem => 0.0,
                    engine_core::SwayPivot::Base => 1.0,
                },
            ],
        ]
    }

    /// How far the strongest wind moves a point of a mesh whose box in
    /// its own space is `min`–`max`, in the mesh's metres, along any one
    /// axis: what its culling box grows by (`Sway::pad`).
    pub fn pad(&self, min: glam::Vec3, max: glam::Vec3) -> f32 {
        let s = &self.sway;
        let (up, offset) = s.placement_height();
        // The box's highest corner in the placement, and its pieces'
        // farthest reach from what they hang on.
        let top = (0..8)
            .map(|i| {
                let corner = glam::Vec3::new(
                    if i & 1 == 0 { min.x } else { max.x },
                    if i & 2 == 0 { min.y } else { max.y },
                    if i & 4 == 0 { min.z } else { max.z },
                );
                up.dot(corner) + offset
            })
            .fold(f32::NEG_INFINITY, f32::max);
        let reach = match s.pivot {
            engine_core::SwayPivot::Stem => {
                let x = min.x.abs().max(max.x.abs());
                let z = min.z.abs().max(max.z.abs());
                (x * x + z * z).sqrt()
            }
            engine_core::SwayPivot::Base => max.y - min.y,
        };
        let scale = s.frame_scale();
        s.pad(top, reach * scale) / scale
    }
}

/// A scatter cell's part number's flag, so a cell is never taken for a
/// terrain chunk of the same entity.
const CELL_PART: u32 = 0x8000_0000;

impl Drawable {
    /// Which part of its entity this is, for counting what a view drew:
    /// a terrain's chunk, a scatter's cell, or `u32::MAX` for its mesh.
    pub fn part(&self) -> u32 {
        match (&self.terrain, &self.cluster) {
            (Some(t), _) => t.chunk,
            (None, Some(c)) => c.cell | CELL_PART,
            (None, None) => u32::MAX,
        }
    }
}

/// One cell of a scatter at one level of detail (ADR-0078).
#[derive(Clone)]
pub(crate) struct Cluster {
    /// Its number among its scatter's cells, which are in z, then x order.
    pub cell: u32,
    pub data: Arc<ClusterData>,
}

/// What a scatter cell draws at one level (ADR-0078), found when it's
/// built.
pub(crate) struct ClusterData {
    /// Each placement's model matrix at this level, in placement order:
    /// the placement's, then the level's transform.
    pub models: Vec<[[f32; 4]; 4]>,
    /// With levels of detail, each placement's sphere in the world, as an
    /// entity at its model matrix would have it (`WorldLod::new`).
    pub spheres: Vec<(Vec3, f32)>,
    /// The box around the spheres' centres, and their smallest and largest
    /// radius: what bounds the cell's screen sizes from any eye.
    pub centers: (Vec3, Vec3),
    pub radii: (f32, f32),
}

/// A scatter's cells (ADR-0078): its placements' indices grouped by the
/// square `cell` metres on a side, aligned to the world's x and z, that
/// their positions fall in. Cells in z, then x order; a cell's placements
/// in their order.
pub(crate) fn scatter_cells(scatter: &Scatter) -> Vec<Vec<u32>> {
    let mut cells: BTreeMap<(i64, i64), Vec<u32>> = BTreeMap::new();
    for (j, p) in scatter.placements.iter().enumerate() {
        let at = |v: f32| (v / scatter.cell).floor() as i64;
        cells
            .entry((at(p.position.z), at(p.position.x)))
            .or_default()
            .push(j as u32);
    }
    cells.into_values().collect()
}

/// An entity's drawables (`levels`, one per level of detail) drawn at
/// each of `scatter`'s placements (ADR-0078): for each cell, in order,
/// one drawable per level. A cell's levels are side by side, so a view
/// counts the cell as one thing. Light probes don't see a scatter.
pub(crate) fn scatter_drawables(levels: &[Drawable], scatter: &Scatter) -> Vec<Drawable> {
    let placements: Vec<Mat4> = scatter
        .placements
        .iter()
        .map(|p| p.transform().to_matrix())
        .collect();
    let cells = scatter_cells(scatter);
    let mut out = Vec::with_capacity(cells.len() * levels.len());
    for (cell, members) in cells.iter().enumerate() {
        for level in levels {
            let model = level.transform.to_matrix();
            let models: Vec<Mat4> = members
                .iter()
                .map(|&j| placements[j as usize] * model)
                .collect();
            let spheres: Vec<(Vec3, f32)> = match &level.lod {
                Some(band) => models
                    .iter()
                    .map(|m| crate::batch::world_sphere(*m, (band.center, band.radius)))
                    .collect(),
                None => Vec::new(),
            };
            let centers = spheres.iter().fold(
                (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)),
                |(min, max), (c, _)| (min.min(*c), max.max(*c)),
            );
            let radii = spheres
                .iter()
                .fold((f32::INFINITY, 0.0f32), |(lo, hi), (_, r)| {
                    (lo.min(*r), hi.max(*r))
                });
            out.push(Drawable {
                in_light_probes: false,
                cluster: Some(Cluster {
                    cell: cell as u32,
                    data: Arc::new(ClusterData {
                        models: models.iter().map(|m| m.to_cols_array_2d()).collect(),
                        spheres,
                        centers,
                        radii,
                    }),
                }),
                ..level.clone()
            });
        }
    }
    out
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
            // A skinned mesh's level (ADR-0102), posed by the same joints.
            skin: level.skin.clone(),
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
        see_through: [[0.0; 4]; 2],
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
        // The sway in the card's space, the unit sphere's (ADR-0083).
        sway: base.sway.map(|s| SwayParams {
            sway: s.sway,
            card: Some((center, lod.radius)),
        }),
        ..base.clone()
    }
}

impl Drawable {
    /// The material factors the shaders read (`draw_bindings.wgsl`'s
    /// `Material`), shared by every pass that draws this drawable. A
    /// cutout's shadow reads only its alpha, UV transform and cutoff.
    pub fn material_uniform(&self, wind: bool) -> MaterialUniform {
        // A sway's numbers only while the scene has wind (ADR-0082), so
        // without it the drawable is the material it was before.
        let sway = match (&self.sway, wind) {
            (Some(sway), true) => sway.words(),
            _ => [[0.0; 4]; 5],
        };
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
                if self.receives_decals { 0.0 } else { 1.0 },
            ],
            sway: sway[0],
            sway_origin: sway[1],
            sway_up: sway[2],
            sway_bend: sway[3],
            sway_detail: sway[4],
            see_through: self.see_through[0],
            absorption: self.see_through[1],
        }
    }

    /// Whether it's drawn in the see-through pass (ADR-0107) and not in the
    /// main one: a visible `"blend"` mesh. Terrain has no alpha, and an
    /// impostor is drawn as it was baked, opaque.
    pub fn is_see_through(&self) -> bool {
        self.visible
            && !self.view_model
            && self.alpha_mode == AlphaMode::Blend
            && self.impostor.is_none()
            && self.terrain.is_none()
    }

    /// Whether it's drawn in the view models' pass (ADR-0122) as a PBR
    /// opaque, cutout, or blended surface (optical lenses are drawn by the
    /// optic pass inside the same render pass).
    pub fn is_shown_view_model(&self) -> bool {
        self.visible && self.view_model && !self.optic
    }

    /// The share of its body that shows what's behind it.
    pub fn transmission(&self) -> f32 {
        self.see_through[0][0]
    }

    /// Metres of it light crosses; 0 for a body that ends at the opaque
    /// surface behind it.
    pub fn thickness(&self) -> f32 {
        self.see_through[0][3]
    }

    /// Whether the scene's wind bends it this frame (ADR-0082).
    pub fn sways(&self, wind: bool) -> bool {
        wind && self.sway.is_some()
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
    /// A scatter cell's placements' bounds in the world (ADR-0078), each
    /// what an entity at the placement would have: a view culls them one
    /// by one inside a cell it sees.
    pub placements: Option<Arc<[WorldBounds]>>,
    /// A swaying mesh's pieces (ADR-0083): its second vertex buffer in
    /// the swaying pipelines (`AssetCaches::sway_buffer`).
    pub sway: Option<wgpu::Buffer>,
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
        scatter: Option<Scatter>,
        sway: Option<Sway>,
        view_model: bool,
        optic: bool,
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
    Option<&'a Scatter>,
    Option<&'a Sway>,
    // No column to stamp: it has no fields, and gaining or losing it
    // moves the entity to another archetype.
    Option<&'a ViewModel>,
    // Gaining or losing `Optic` moves the entity to another archetype; field
    // animations (magnification, active) are read directly by extract_scene
    // without invalidating DrawableCache.
    Option<&'a Optic>,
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
    /// Its `Transform`, then its `MeshRef`, `Material`, `JointPalette`,
    /// `Scatter` and `Sway` (0 without one) or its `Terrain`.
    columns: [u64; 6],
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
                stamp::<Scatter>(a),
                stamp::<Sway>(a),
            ],
        });
    let terrains = world
        .archetypes()
        .filter(|a| !a.is_empty() && a.satisfies::<TerrainQuery<'_>>())
        .map(|a| ArchetypeStamps {
            structure: a.structure_stamp(),
            len: a.len(),
            columns: [stamp::<Transform>(a), stamp::<Terrain>(a), 0, 0, 0, 0],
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
                (0, 4) => rows::<Scatter>(a, since, rows_of),
                (0, 5) => rows::<Sway>(a, since, rows_of),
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
    Mesh(
        &'a MeshRef,
        &'a Material,
        Option<&'a JointPalette>,
        Option<&'a Scatter>,
        Option<&'a Sway>,
        /// Whether it's a `ViewModel`.
        bool,
        /// Whether it carries an `Optic`.
        bool,
    ),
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
                Item::Mesh(m, mat, palette, scatter, sway, view_model, optic) => SourceKind::Mesh {
                    mesh: m.clone(),
                    material: mat.clone(),
                    palette: palette.cloned(),
                    scatter: scatter.cloned(),
                    sway: sway.copied(),
                    view_model,
                    optic,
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
                    scatter: kept_scatter,
                    sway: kept_sway,
                    view_model: kept_view_model,
                    optic: kept_optic,
                },
                Item::Mesh(m, mat, palette, scatter, sway, view_model, optic),
            ) => {
                *kept_view_model == view_model
                    && *kept_optic == optic
                    && same_mesh_ref(mesh, m)
                    && same_material(material, mat)
                    && same_scatter(kept_scatter.as_ref(), scatter)
                    && same_sway(kept_sway.as_ref(), sway)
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

/// Placements are shared and never written in place (`Scatter`), so the
/// same allocation means the same placements; a scatter written whole is
/// a new one, and rebuilt.
fn same_scatter(a: Option<&Scatter>, b: Option<&Scatter>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            // Destructured, so a new field can't be left out of the
            // comparison.
            let Scatter { placements, cell } = a;
            Arc::ptr_eq(placements, &b.placements) && cell.to_bits() == b.cell.to_bits()
        }
        _ => false,
    }
}

fn same_sway(a: Option<&Sway>, b: Option<&Sway>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            // Destructured, so a new field can't be left out of the
            // comparison.
            let Sway {
                base,
                height,
                bend,
                frequency,
                detail,
                detail_reach,
                detail_frequency,
                pivot,
                frame,
            } = a;
            let words = |f: &Transform| {
                bits([
                    f.position.x,
                    f.position.y,
                    f.position.z,
                    f.rotation.x,
                    f.rotation.y,
                    f.rotation.z,
                    f.rotation.w,
                    f.scale.x,
                    f.scale.y,
                    f.scale.z,
                ])
            };
            bits([
                *base,
                *height,
                *bend,
                *frequency,
                *detail,
                *detail_reach,
                *detail_frequency,
            ]) == bits([
                b.base,
                b.height,
                b.bend,
                b.frequency,
                b.detail,
                b.detail_reach,
                b.detail_frequency,
            ]) && *pivot == b.pivot
                && words(frame) == words(&b.frame)
        }
        _ => false,
    }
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
                // What it sounds like, not what it looks like.
                surface: _,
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
        receives_decals,
        visible,
        lod,
    } = a;
    *mesh == b.mesh
        && *skin == b.skin
        && *tangent == b.tangent
        && *casts_shadow == b.casts_shadow
        && *two_sided_shadow == b.two_sided_shadow
        && *in_light_probes == b.in_light_probes
        && *receives_decals == b.receives_decals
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
                            skin,
                            impostor,
                        } = a;
                        below.to_bits() == b.below.to_bits()
                            && *mesh == b.mesh
                            && *tangent == b.tangent
                            && *skin == b.skin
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
        transmission,
        ior,
        refraction,
        thickness,
        absorption_color,
        absorption_distance,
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
        && bits([
            *transmission,
            *ior,
            *refraction,
            *thickness,
            *absorption_distance,
        ]) == bits([
            b.transmission,
            b.ior,
            b.refraction,
            b.thickness,
            b.absorption_distance,
        ])
        && bits(*absorption_color) == bits(b.absorption_color)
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
    /// `things()`, with the `structure` it was counted for.
    things: Option<(u64, (u32, u32, u32))>,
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
            things: None,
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
            .map(
                |(e, (t, m, mat, palette, scatter, sway, view_model, optic))| {
                    let view_model = view_model.is_some();
                    let optic = optic.is_some();
                    (
                        e,
                        t,
                        Item::Mesh(m, mat, palette, scatter, sway, view_model, optic),
                    )
                },
            )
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
    /// each of a terrain's chunks and of a scatter's cells (ADR-0078).
    /// Returns them all, the chunks, and the cells. Counted again only
    /// when the entities change (`structure`).
    pub fn things(&mut self) -> (u32, u32, u32) {
        if let Some((structure, things)) = self.things {
            if structure == self.structure {
                return things;
            }
        }
        let (mut meshes, mut chunks, mut cells) = (0, 0, 0);
        for span in &self.spans {
            let first = &self.drawables[span.first as usize];
            if span.kind == 1 {
                chunks += first
                    .terrain
                    .as_ref()
                    .map_or(0, |t| t.geometry.chunks.len() as u32);
            } else if first.cluster.is_some() {
                let drawables = &self.drawables[span.first as usize..][..span.count as usize];
                cells += drawables.iter().filter(|d| d.level == 0).count() as u32;
            } else {
                meshes += 1;
            }
        }
        let things = (meshes + chunks + cells, chunks, cells);
        self.things = Some((self.structure, things));
        things
    }

    /// Forgets every drawable's GPU state, for when a mesh or texture it
    /// may hold was evicted from the context's caches: rebuilt, two
    /// drawables of one mesh could hold different buffers and batch apart.
    pub fn forget_prepared(&mut self) {
        self.prepared.iter_mut().for_each(|p| *p = None);
        self.forget_ids(Default::default());
        self.list = fresh_generation();
        self.changed.rebuilt = None;
        self.unprepared = None;
    }

    /// Forgets every drawable's interned numbers and what they number,
    /// which holds GPU handles; `pipelines` is the main pass whose
    /// pipelines the new ones are for, and whether there's wind (ADR-0082).
    pub fn forget_ids(&mut self, pipelines: (MainPass, bool)) {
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

/// What the main pass's pipelines are built for: a pipeline's sample
/// count and targets must match its pass's, and its shaders leave out
/// what's off.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(crate) struct MainPass {
    /// Samples per pixel (ADR-0032).
    pub samples: u32,
    /// Whether there's haze (ADR-0071).
    pub haze: bool,
    /// Whether there's ambient occlusion (ADR-0105): the pass then has a
    /// second color target, for the environment's light alone.
    pub ambient_occlusion: bool,
    /// Whether its lights and decals are found by cluster (ADR-0109).
    pub clustered: bool,
    /// Whether there are decals (ADR-0109).
    pub decals: bool,
}

/// The materials (by bits) and draw keys the drawables' `DrawIds` number.
/// A key's `material` is an interned material, not an offset; in a shadow
/// key, `NO_MATERIAL` for a depth-only draw. Never shrunk, only dropped
/// whole (`DrawableCache::forget_ids`), when the main pass (which picks
/// the main pipelines) changes, or
/// it grows well past what the drawables use (materials that animate add
/// one a frame).
#[derive(Default)]
pub(crate) struct Interned {
    /// The main pass that the main keys' pipelines are for, and whether
    /// there's wind (ADR-0082).
    pub pipelines: (MainPass, bool),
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
/// (and the main pass, which picks the main pipelines): the model
/// matrices and material table, each drawable's class in the main pass
/// and in the shadow views, and its bounds. Rebuilt only when the list
/// changes (ADR-0058).
pub(crate) struct FrameTables {
    /// `(DrawableCache::list, (main pass, wind))` it was built for.
    pub key: (u64, (MainPass, bool)),
    /// A generation of its own, which batches key on. Kept by a rebuild
    /// that leaves every class as it was (ADR-0065).
    pub id: u64,
    /// The frame's group 0 before any view: models and materials.
    pub template: FrameDraws,
    pub main_keys: Vec<DrawKey>,
    /// `None` for a hidden drawable (ADR-0060), or a see-through one.
    pub main_class: Vec<Option<u32>>,
    /// The see-through pass's drawables (ADR-0107), in order.
    pub see_through: Vec<u32>,
    /// The view models shown (ADR-0122), in drawable order.
    pub view_models: Vec<u32>,
    /// A level of detail's class while it crossfades (ADR-0068): the same
    /// draw through its pipeline's dithered variant. `None` for a drawable
    /// without levels, or a hidden one.
    pub fade_class: Vec<Option<u32>>,
    pub shadow_keys: Vec<DrawKey>,
    /// `None` for a drawable that casts no shadow.
    pub shadow_class: Vec<Option<u32>>,
    /// Whether each shadow class bends in the wind (ADR-0082): a layer
    /// that draws one is drawn again whenever the wind moves.
    pub shadow_sway: Vec<bool>,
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
    /// Each scatter cell's instances (ADR-0078), by drawable; `None` for
    /// every other drawable.
    pub cluster: Vec<Option<ClusterView>>,
    /// Which drawable each model past the drawables' own is an instance
    /// of: `template.models` holds a matrix per drawable, then every
    /// scatter cell's placements.
    pub owners: Vec<u32>,
    /// A generation for `owners`, kept by a rebuild that leaves it as it
    /// was: a view's kept entries name the same instances only while it
    /// holds.
    pub layout: u64,
}

impl FrameTables {
    /// The drawable a visible-list entry's model is (or is an instance
    /// of, for a scatter's).
    pub fn owner(&self, entry: u32) -> usize {
        owner_of(entry, self.level.len(), &self.owners)
    }
}

/// The drawable a visible-list entry's model belongs to, with `drawables`
/// models of their own first and then the instances `owners` lists.
pub(crate) fn owner_of(entry: u32, drawables: usize, owners: &[u32]) -> usize {
    let model = (entry & INDEX_MASK) as usize;
    match model.checked_sub(drawables) {
        None => model,
        Some(k) => owners[k] as usize,
    }
}

/// A scatter cell at one level in the frame's tables (ADR-0078): its
/// instances' models from `first` in `template.models`, and the band of
/// screen sizes its level is drawn at.
#[derive(Clone)]
pub(crate) struct ClusterView {
    pub first: u32,
    pub data: Arc<ClusterData>,
    /// `lo` and `hi` of the level's `LodBand`; `None` without levels.
    pub band: Option<(f32, f32)>,
    /// Each placement's bounds (`Prepared::placements`); `None` culls none.
    pub bounds: Option<Arc<[WorldBounds]>>,
}

/// How much of a scatter cell an eye draws at a level, judged from the
/// cell's bounds alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CellLevel {
    /// Every placement, whole: none is near a switch.
    All,
    /// No placement.
    None,
    /// Some may be, or crossfade: each placement is chosen alone.
    Each,
}

impl ClusterView {
    /// Appends the visible-list entries `eye` draws of this cell: every
    /// placement whose bounds pass `test` and whose sphere's screen size
    /// falls in the band, each with its fade code, exactly as culling and
    /// `WorldLod::select` decide an entity's. A cell far from every switch
    /// is decided from its bounds, without choosing each placement's level.
    pub fn expand(&self, eye: &LodEye, test: &dyn Fn(&WorldBounds) -> bool, out: &mut Vec<u32>) {
        let seen = |k: usize| self.bounds.as_ref().is_none_or(|b| test(&b[k]));
        let n = self.data.models.len();
        let entry = |k: usize, fade: u8| encode_visible(self.first as usize + k, fade);
        let all = |out: &mut Vec<u32>| out.extend((0..n).filter(|&k| seen(k)).map(|k| entry(k, 0)));
        let Some((lo, hi)) = self.band else {
            return all(out);
        };
        match self.judge(eye, lo, hi) {
            CellLevel::All => all(out),
            CellLevel::None => {}
            CellLevel::Each => {
                for (k, &(center, radius)) in self.data.spheres.iter().enumerate() {
                    let lod = WorldLod {
                        center,
                        radius,
                        lo,
                        hi,
                    };
                    if let Some(fade) = lod.select(eye).filter(|_| seen(k)) {
                        out.push(entry(k, fade));
                    }
                }
            }
        }
    }

    /// Whether `eye` draws all, none or some of the cell at the band
    /// `lo`..`hi`, from bounds on its placements' screen sizes: a sphere
    /// whose centre is in the box `centers` and whose radius is within
    /// `radii` covers, seen from each eye point, between its radius over
    /// the box's farthest point and over its nearest. The bounds are
    /// widened by a little, so rounding can't decide a placement the
    /// placement itself wouldn't.
    fn judge(&self, eye: &LodEye, lo: f32, hi: f32) -> CellLevel {
        let (min, max) = self.data.centers;
        let (r_lo, r_hi) = self.data.radii;
        let mut s_lo: f32 = 0.0;
        let mut s_hi: f32 = 0.0;
        for p in &eye.points {
            let near = p.clamp(min, max).distance(*p).max(1e-6);
            let far = (*p - min).abs().max((*p - max).abs()).length().max(1e-6);
            s_lo = s_lo.max(r_lo * eye.scale / far);
            s_hi = s_hi.max(r_hi * eye.scale / near);
        }
        let s_lo = s_lo.min(r_lo * eye.limit) * (1.0 - 1e-4);
        let s_hi = s_hi.min(r_hi * eye.limit) * (1.0 + 1e-4);
        let (draw_lo, draw_hi, whole_lo, whole_hi) = match eye.fade {
            true => (lo / LOD_FADE, hi * LOD_FADE, lo * LOD_FADE, hi / LOD_FADE),
            false => (lo, hi, lo, hi),
        };
        if s_lo >= draw_hi || s_hi < draw_lo {
            CellLevel::None
        } else if (lo == 0.0 || s_lo >= whole_lo) && (hi.is_infinite() || s_hi < whole_hi) {
            CellLevel::All
        } else {
            CellLevel::Each
        }
    }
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
    pub fn words(&self) -> Vec<u32> {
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
    /// The active Picture-in-Picture optic camera view.
    Optic,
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
    /// `FrameTables::layout` when `seen` was last brought up to date: its
    /// entries name instances by their place in it (ADR-0078).
    layout: u64,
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
    /// Where the view's levels of detail are chosen from, for a scatter
    /// cell's placements (ADR-0078): the eye `select` chooses from.
    pub eye: &'a LodEye,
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
        // What the view draws of drawable `i`: its entry, or a scatter
        // cell's placements' (ADR-0078).
        let tables = input.tables;
        let pick = |i: usize, out: &mut Vec<u32>| {
            let Some(fade) = (input.select)(i) else {
                return;
            };
            if !tables.bounds[i].is_none_or(|b| test(&b)) {
                return;
            }
            match &tables.cluster[i] {
                None => out.push(encode_visible(i, fade)),
                Some(cluster) => cluster.expand(input.eye, &test, out),
            }
        };
        let order = |v: &u32| (tables.owner(*v), *v & INDEX_MASK);
        let memo = memos.entry(slot).or_insert_with(|| ViewMemo {
            view: key.clone(),
            structure: 0,
            layout: 0,
            current: 0,
            seen: Vec::new(),
            stamps: Vec::new(),
            batched: None,
        });
        if memo.view != key
            || memo.structure != input.cache_structure
            || memo.layout != tables.layout
        {
            // A new view, or the indices moved (a drawable's, or a
            // scatter's instances'): cull it whole.
            memo.view = key;
            memo.structure = input.cache_structure;
            memo.layout = tables.layout;
            let mut seen = Vec::new();
            (0..input.stamps.len()).for_each(|i| pick(i, &mut seen));
            memo.seen = seen;
            memo.current = 0;
            memo.batched = None;
        } else if memo.current != input.cache_list {
            // The same view and indices: test again only what was rebuilt.
            let rebuilt: Vec<u32> = (0..input.stamps.len())
                .filter(|&i| input.stamps[i] > memo.current)
                .map(|i| i as u32)
                .collect();
            if !rebuilt.is_empty() {
                let mut seen: Vec<u32> = memo
                    .seen
                    .iter()
                    .copied()
                    .filter(|&v| rebuilt.binary_search(&(tables.owner(v) as u32)).is_err())
                    .collect();
                rebuilt.iter().for_each(|&i| pick(i as usize, &mut seen));
                seen.sort_unstable_by_key(order);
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
                .map(|&v| input.stamps[tables.owner(v)])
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
                    .map(|&v| (v, (input.class)(tables.owner(v), v > INDEX_MASK)));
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
/// `level` and `span` are each drawable's level and entity; `owners` the
/// drawable each scatter instance's model is of (`owner_of`).
pub(crate) fn count_view(seen: &[u32], level: &[u8], span: &[u32], owners: &[u32]) -> ViewCount {
    let mut count = ViewCount::default();
    let mut last_span = u32::MAX;
    for &v in seen {
        let i = owner_of(v, level.len(), owners);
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny deterministic generator, for scattering test spheres.
    struct Lcg(u64);

    impl Lcg {
        fn unit(&mut self) -> f32 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 40) as f32 / (1u64 << 24) as f32
        }
    }

    fn cell(rng: &mut Lcg, at: Vec3, extent: f32, n: usize) -> ClusterData {
        let spheres: Vec<(Vec3, f32)> = (0..n)
            .map(|_| {
                let offset = Vec3::new(rng.unit(), rng.unit() * 0.2, rng.unit()) * extent;
                (at + offset, 0.5 + rng.unit() * 2.0)
            })
            .collect();
        let centers = spheres.iter().fold(
            (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)),
            |(min, max), (c, _)| (min.min(*c), max.max(*c)),
        );
        let radii = spheres
            .iter()
            .fold((f32::INFINITY, 0.0f32), |(lo, hi), (_, r)| {
                (lo.min(*r), hi.max(*r))
            });
        ClusterData {
            models: vec![Mat4::IDENTITY.to_cols_array_2d(); n],
            spheres,
            centers,
            radii,
        }
    }

    /// Whatever a cell's bounds decide, it draws exactly the placements,
    /// at exactly the fade codes, that choosing each alone gives: with
    /// crossfades and without, with a capped eye, near and far, every
    /// level's band.
    #[test]
    fn a_cell_draws_exactly_what_each_placement_would() {
        let mut rng = Lcg(7);
        let bands = [
            (0.4, f32::INFINITY),
            (0.1, 0.4),
            (0.0, 0.1),
            (0.0, f32::INFINITY),
        ];
        let mut judged = [0; 3];
        for trial in 0..400 {
            let extent = [1.0, 8.0, 64.0][trial % 3];
            let at = Vec3::new(rng.unit() - 0.5, 0.0, rng.unit() - 0.5) * 400.0;
            let data = Arc::new(cell(&mut rng, at, extent, 1 + trial % 40));
            let eye = LodEye {
                points: match trial % 4 {
                    0 => vec![Vec3::new(0.0, 1.7, 0.0), Vec3::new(30.0, 1.7, 5.0)],
                    _ => vec![Vec3::new(rng.unit(), 0.1, rng.unit()) * 50.0],
                },
                scale: 1.0 + rng.unit() * 2.0,
                fade: trial % 2 == 0,
                limit: match trial % 5 {
                    0 => 0.05,
                    _ => f32::INFINITY,
                },
            };
            for &(lo, hi) in &bands {
                let view = ClusterView {
                    first: 100,
                    data: data.clone(),
                    band: Some((lo, hi)),
                    bounds: None,
                };
                let mut drawn = Vec::new();
                view.expand(&eye, &|_| true, &mut drawn);
                let each: Vec<u32> = data
                    .spheres
                    .iter()
                    .enumerate()
                    .filter_map(|(k, &(center, radius))| {
                        let lod = WorldLod {
                            center,
                            radius,
                            lo,
                            hi,
                        };
                        Some(encode_visible(100 + k, lod.select(&eye)?))
                    })
                    .collect();
                assert_eq!(drawn, each, "trial {trial}, band {lo}..{hi}");
                judged[match view.judge(&eye, lo, hi) {
                    CellLevel::All => 0,
                    CellLevel::None => 1,
                    CellLevel::Each => 2,
                }] += 1;
            }
        }
        // Every way of deciding was exercised.
        assert!(judged.iter().all(|&n| n > 50), "{judged:?}");
    }

    #[test]
    fn a_cell_without_levels_draws_every_placement() {
        let data = Arc::new(cell(&mut Lcg(3), Vec3::ZERO, 4.0, 5));
        let mut view = ClusterView {
            first: 10,
            data,
            band: None,
            bounds: None,
        };
        let eye = LodEye {
            points: vec![Vec3::new(1000.0, 0.0, 0.0)],
            scale: 1.0,
            fade: true,
            limit: f32::INFINITY,
        };
        let mut drawn = Vec::new();
        view.expand(&eye, &|_| true, &mut drawn);
        assert_eq!(drawn, vec![10, 11, 12, 13, 14]);
        // With bounds, a view culls each placement as it would an entity.
        view.bounds = Some(
            (0..5)
                .map(|k| WorldBounds {
                    sphere: (Vec3::new(k as f32, 0.0, 0.0), 0.5),
                    center: Vec3::new(k as f32, 0.0, 0.0),
                    extents: Vec3::splat(0.5),
                })
                .collect(),
        );
        drawn.clear();
        view.expand(&eye, &|b| b.center.x != 2.0, &mut drawn);
        assert_eq!(drawn, vec![10, 11, 13, 14]);
    }

    #[test]
    fn placements_group_into_cells_in_z_then_x_order() {
        let scatter = Scatter {
            placements: [
                [5.0, 0.0, 5.0],
                [-1.0, 0.0, 5.0],
                [6.0, 0.0, -3.0],
                [7.0, 9.0, 6.0],
                [-0.5, 0.0, -0.5],
            ]
            .iter()
            .map(|p| engine_core::ScatterPlacement {
                position: Vec3::from(*p),
                rotation: glam::Quat::IDENTITY,
                scale: 1.0,
            })
            .collect::<Vec<_>>()
            .into(),
            cell: 4.0,
        };
        // Cells (z, x): (-1, -1) holds 4; (-1, 1) holds 2; (1, -1) holds
        // 1; (1, 1) holds 0 and 3.
        assert_eq!(
            scatter_cells(&scatter),
            vec![vec![4], vec![2], vec![1], vec![0, 3]]
        );
    }
}
