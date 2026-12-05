//! Drawables kept across frames (ADR-0058).
//!
//! Most of a scene's drawables don't change from one frame to the next,
//! so a [`DrawableCache`] keeps what the frame derives from them: the
//! drawables themselves, their GPU state ([`Prepared`]), the frame's
//! class and material tables ([`FrameTables`]) and each view's culled
//! batches ([`ViewMemo`]).
//!
//! Nothing is marked dirty. Each frame every drawable's components are
//! compared, bit for bit, with the copy the cache took of them, so a
//! cache can't go stale whatever changed them. What's derived is keyed on
//! *generations*, numbers handed out once per process
//! ([`fresh_generation`]) and replaced whenever what they stand for
//! changes, so equal keys mean equal inputs.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use engine_core::{JointPalette, Transform};
use glam::Mat4;

use crate::batch::{Batch, DrawKey, FrameDraws, MaterialUniform, WorldBounds, MATERIAL_WORDS};
use crate::components::{AlphaMode, Material, MeshKind, MeshRef};
use crate::error::RenderError;

/// A number no other call in this process returns: a generation.
pub(crate) fn fresh_generation() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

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
/// it: see `RenderContext::prepare`. Kept across frames while the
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

/// The components a drawable was built from, compared bit for bit with
/// the world's each frame. Floats compare by their bits, so `-0.0` and
/// `0.0` differ and a NaN equals itself: the comparison is exactly "would
/// building the drawable again give the same bits".
struct Source {
    transform: Transform,
    mesh: MeshRef,
    material: Material,
    palette: Option<JointPalette>,
}

fn bits<const N: usize>(values: [f32; N]) -> [u32; N] {
    values.map(f32::to_bits)
}

impl Source {
    fn of(t: &Transform, m: &MeshRef, mat: &Material, palette: Option<&JointPalette>) -> Self {
        Self {
            transform: *t,
            mesh: m.clone(),
            material: mat.clone(),
            palette: palette.cloned(),
        }
    }

    fn same(
        &self,
        t: &Transform,
        m: &MeshRef,
        mat: &Material,
        palette: Option<&JointPalette>,
    ) -> bool {
        same_transform(&self.transform, t)
            && self.mesh == *m
            && same_material(&self.material, mat)
            && match (&self.palette, palette) {
                (None, None) => true,
                (Some(a), Some(b)) => {
                    let words = |p: &JointPalette| -> Vec<u32> {
                        p.matrices
                            .iter()
                            .flatten()
                            .flatten()
                            .map(|v| v.to_bits())
                            .collect()
                    };
                    a.matrices.len() == b.matrices.len() && words(a) == words(b)
                }
                _ => false,
            }
    }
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

/// Builds a drawable from its components, validating them; `extract_scene`
/// passes its own.
pub(crate) type BuildDrawable<'a> = dyn FnMut(
        hecs::Entity,
        &Transform,
        &MeshRef,
        &Material,
        Option<&JointPalette>,
    ) -> Result<Drawable, RenderError>
    + 'a;

/// Every drawable the last frame saw, and what was derived from them.
pub(crate) struct DrawableCache {
    /// The drawables, in entity order.
    pub drawables: Vec<Drawable>,
    sources: Vec<Source>,
    /// Each drawable's GPU state, `None` until `RenderContext::prepare_cached`
    /// fills it.
    pub prepared: Vec<Option<Prepared>>,
    /// Each drawable's material and classes as interned numbers, `None`
    /// until `RenderContext::frame_tables` fills it.
    pub ids: Vec<Option<DrawIds>>,
    /// What `ids` number.
    pub interned: Interned,
    /// Each drawable's stamp: the generation it was built in. Kept while
    /// it's unchanged, so anything derived from a drawable can tell whether
    /// it still holds by comparing stamps.
    pub stamps: Vec<u64>,
    /// For each item of the world's query, in the query's order, its index
    /// in `drawables`: what lets a frame compare in place.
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
}

impl Default for DrawableCache {
    fn default() -> Self {
        Self {
            drawables: Vec::new(),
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
        }
    }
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
        let mut query = world.query::<(&Transform, &MeshRef, &Material, Option<&JointPalette>)>();
        let mut changes = Changes::default();
        // The common case: the same entities in the same order. Compared
        // in place, and a changed drawable rebuilt in place; nothing else
        // moves.
        let mut count = 0;
        let mut same_entities = true;
        for (e, (t, m, mat, palette)) in query.iter() {
            let Some(&i) = self.query_order.get(count) else {
                same_entities = false;
                break;
            };
            count += 1;
            let i = i as usize;
            if self.drawables[i].entity != e {
                same_entities = false;
                break;
            }
            if !self.sources[i].same(t, m, mat, palette) {
                let drawable = build(e, t, m, mat, palette)?;
                changes.touched(&self.drawables[i]);
                changes.touched(&drawable);
                self.drawables[i] = drawable;
                self.sources[i] = Source::of(t, m, mat, palette);
                self.prepared[i] = None;
                self.ids[i] = None;
                self.stamps[i] = fresh_generation();
            }
        }
        if !(same_entities && count == self.drawables.len()) {
            self.rebuild(&mut query, build, &mut changes)?;
        }
        if changes.list {
            self.list = fresh_generation();
        }
        if changes.probe_seen {
            self.probe_seen = fresh_generation();
        }
        Ok(())
    }

    /// Rebuilds the list when the entities changed (or only their order in
    /// the query), keeping every entry that's unchanged.
    fn rebuild(
        &mut self,
        query: &mut hecs::QueryBorrow<'_, (&Transform, &MeshRef, &Material, Option<&JointPalette>)>,
        build: &mut BuildDrawable<'_>,
        changes: &mut Changes,
    ) -> Result<(), RenderError> {
        type Entry = (Drawable, Source, Option<Prepared>, Option<DrawIds>, u64);
        let index: HashMap<hecs::Entity, usize> = self
            .drawables
            .iter()
            .enumerate()
            .map(|(i, d)| (d.entity, i))
            .collect();
        let before: Vec<hecs::Entity> = self.drawables.iter().map(|d| d.entity).collect();
        let mut old: Vec<Option<Entry>> = std::mem::take(&mut self.drawables)
            .into_iter()
            .zip(std::mem::take(&mut self.sources))
            .zip(std::mem::take(&mut self.prepared))
            .zip(std::mem::take(&mut self.ids))
            .zip(std::mem::take(&mut self.stamps))
            .map(|((((d, s), p), ids), stamp)| Some((d, s, p, ids, stamp)))
            .collect();
        let mut entries: Vec<Entry> = Vec::with_capacity(old.len());
        for (e, (t, m, mat, palette)) in query.iter() {
            let slot = index.get(&e).map(|&i| &mut old[i]);
            let kept = slot.and_then(|s| s.take_if(|entry| entry.1.same(t, m, mat, palette)));
            match kept {
                Some(entry) => entries.push(entry),
                None => {
                    if let Some(gone) = index.get(&e).and_then(|&i| old[i].take()) {
                        changes.touched(&gone.0);
                    }
                    let drawable = build(e, t, m, mat, palette)?;
                    changes.touched(&drawable);
                    let source = Source::of(t, m, mat, palette);
                    entries.push((drawable, source, None, None, fresh_generation()));
                }
            }
        }
        // Whatever wasn't claimed is gone.
        for gone in old.iter().flatten() {
            changes.touched(&gone.0);
        }

        // Entity order, as `extract_scene` always sorted them; the query's
        // own order is the archetypes', which a component added elsewhere
        // can change.
        let mut order: Vec<u32> = (0..entries.len() as u32).collect();
        order.sort_by_key(|&q| entries[q as usize].0.entity.to_bits());
        self.query_order = vec![0; entries.len()];
        for (sorted, &q) in order.iter().enumerate() {
            self.query_order[q as usize] = sorted as u32;
        }
        let mut entries: Vec<Option<Entry>> = entries.into_iter().map(Some).collect();
        for &q in &order {
            let (d, s, p, ids, stamp) = entries[q as usize].take().unwrap();
            self.drawables.push(d);
            self.sources.push(s);
            self.prepared.push(p);
            self.ids.push(ids);
            self.stamps.push(stamp);
        }
        if self.drawables.iter().map(|d| d.entity).ne(before) {
            self.structure = fresh_generation();
            changes.list = true;
        }
        Ok(())
    }

    /// Forgets every drawable's GPU state, for when a mesh or texture it
    /// may hold was evicted from the context's caches: rebuilt, two
    /// drawables of one mesh could hold different buffers and batch apart.
    pub fn forget_prepared(&mut self) {
        self.prepared.iter_mut().for_each(|p| *p = None);
        self.forget_ids(0);
        self.list = fresh_generation();
    }

    /// Forgets every drawable's interned numbers and what they number,
    /// which holds GPU handles; `msaa` is the sample count the new ones
    /// are for.
    pub fn forget_ids(&mut self, msaa: u32) {
        self.ids.iter_mut().for_each(|i| *i = None);
        self.interned = Interned {
            msaa,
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
#[derive(Debug, Clone, Copy)]
pub(crate) struct DrawIds {
    pub material: u32,
    /// `None` for a hidden drawable (ADR-0060).
    pub main: Option<u32>,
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
/// whole (`DrawableCache::forget_ids`), when the sample count changes or
/// it grows well past what the drawables use (materials that animate add
/// one a frame).
#[derive(Default)]
pub(crate) struct Interned {
    /// The sample count the main keys' pipelines are for.
    pub msaa: u32,
    pub materials: Interner<[u32; MATERIAL_WORDS]>,
    pub main: Interner<DrawKey>,
    pub shadow: Interner<DrawKey>,
}

/// A shadow key's material when the draw reads none (depth only).
pub(crate) const NO_MATERIAL: u32 = u32::MAX;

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
/// (and the sample count, which picks the main pipelines): the model
/// matrices and material table, each drawable's class in the main pass
/// and in the shadow views, and its bounds. Rebuilt only when the list
/// changes (ADR-0058).
pub(crate) struct FrameTables {
    /// `(DrawableCache::list, msaa)` it was built for.
    pub key: (u64, u32),
    /// A generation of its own, which batches key on. Kept by a rebuild
    /// that leaves every class as it was (ADR-0065).
    pub id: u64,
    /// The frame's group 0 before any view: models and materials.
    pub template: FrameDraws,
    pub main_keys: Vec<DrawKey>,
    /// `None` for a hidden drawable (ADR-0060).
    pub main_class: Vec<Option<u32>>,
    pub shadow_keys: Vec<DrawKey>,
    /// `None` for a drawable that casts no shadow.
    pub shadow_class: Vec<Option<u32>>,
    pub bounds: Vec<Option<WorldBounds>>,
}

/// Which of a frame's views a memo is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ViewSlot {
    Main,
    /// The frame's `i`th shadow view: the sun's cascades, then the local
    /// lights' views.
    Shadow(usize),
}

/// A view as culling sees it, in bits: its view-projection and, for a
/// spot's view, its cone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ViewKey {
    pub view_proj: [u32; 16],
    pub cone: Option<[u32; 7]>,
}

impl ViewKey {
    pub fn new(view_proj: Mat4, cone: Option<[f32; 7]>) -> Self {
        Self {
            view_proj: bits(view_proj.to_cols_array()),
            cone: cone.map(bits),
        }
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
    /// The drawables that pass, in drawable order.
    seen: Vec<u32>,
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
pub(crate) struct CullInput<'a> {
    pub cache_structure: u64,
    pub cache_list: u64,
    pub stamps: &'a [u64],
    pub tables: &'a FrameTables,
    /// Each drawable's class in this view's pass, `None` for one it never
    /// draws (a drawable that casts no shadow, in a shadow view).
    pub class: &'a dyn Fn(usize) -> Option<u32>,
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
        let passes = |i: usize| {
            (input.class)(i).is_some() && input.tables.bounds[i].is_none_or(|b| test(&b))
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
            memo.seen = (0..input.stamps.len())
                .filter(|&i| passes(i))
                .map(|i| i as u32)
                .collect();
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
                    .filter(|i| rebuilt.binary_search(i).is_err());
                let now = rebuilt.iter().copied().filter(|&i| passes(i as usize));
                let mut seen: Vec<u32> = kept.chain(now).collect();
                seen.sort_unstable();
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
                .map(|&i| input.stamps[i as usize])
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
                    .map(|&i| (i, (input.class)(i as usize).expect("seen only when drawn")));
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
