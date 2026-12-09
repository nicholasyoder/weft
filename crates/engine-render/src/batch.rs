//! Frustum culling and instanced batches (ADR-0055).
//!
//! Every mesh pass (the main pass, each shadow view, each light-probe
//! capture face) draws through the same group 0 (`draw_bindings.wgsl`): a
//! view uniform, a material uniform, the frame's model matrices and a list
//! of visible instances. A frame's [`FrameDraws`] collects all of it on the
//! CPU: each drawable's model matrix once, each distinct material once,
//! one view entry per pass, and for each view the drawables that survive
//! its culling, grouped into [`Batch`]es of drawables that share a mesh, a
//! material and a pipeline. One instanced draw per batch.
//!
//! Order is part of the output (depth ties keep the first surface drawn),
//! so it's deterministic: classes are numbered in the order drawables
//! first use them, batches come in the order of their first drawable, and
//! a batch's instances in drawable order. Hashes only find a class's
//! number, never order anything.

use crate::gpu::GpuQueue;
use std::collections::HashMap;

use glam::{Mat4, Vec3, Vec4};
use serde::Serialize;

/// Group 0, binding 0: the camera or light a pass sees from.
#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct ViewUniform {
    pub view_proj: [[f32; 4]; 4],
    /// xyz: the shading view point. w: the pass's MSAA sample count.
    pub camera_pos: [f32; 4],
    /// The wind (ADR-0082) this view's swaying draws bend in, all zero for
    /// none: see `WindFrame`.
    pub wind: WindFrame,
}

/// The frame's wind (ADR-0082) as the shaders read it (`View.wind*` in
/// `draw_bindings.wgsl`), from `[environment.wind]` and the sim's time.
/// Only pipelines built with the `WIND` override read it.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct WindFrame {
    /// `[x, z, strength, gust]`: the unit direction it blows toward, its
    /// strength and its gust share.
    pub wind: [f32; 4],
    /// `[k1, k2, phase1, phase2]`: the two gust waves' spatial frequencies
    /// (radians a metre downwind) and phases (radians, kept in `[0, 2π)`
    /// on the CPU in `f64`, so they stay smooth however long it runs).
    pub gusts: [f32; 4],
    /// `[t, 0, 0, 0]`: the sim's time in seconds, modulo
    /// `WIND_TIME_PERIOD`, which every sway's frequencies divide.
    pub time: [f32; 4],
}

/// Group 0, binding 1: the material factors a batch's instances share.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct MaterialUniform {
    /// `[r, g, b, alpha]` (ADR-0048).
    pub color: [f32; 4],
    /// `[roughness, metallic, normal_scale, occlusion_strength]`; `w` is
    /// the *effective* occlusion strength, 0 without an occlusion map
    /// (ADR-0043).
    pub material: [f32; 4],
    /// `[scale_u, scale_v, offset_u, offset_v]` (ADR-0028).
    pub uv_transform: [f32; 4],
    /// `[r, g, b, alpha_cutoff]` (ADR-0037, ADR-0048).
    pub emissive: [f32; 4],
    /// `[cos, sin, double_sided, 0]` (ADR-0049).
    pub uv_rotation: [f32; 4],
    /// A `Sway` (ADR-0083), all zero for none or still air: see
    /// `Material` in `draw_bindings.wgsl`. `[base, height, bend, detail]`
    /// in the placement's metres (no detail on an impostor's card).
    pub sway: [f32; 4],
    /// `[1 / metres, origin]`: the placement's metres per mesh metre's
    /// inverse, and its origin in the mesh's space, negated.
    pub sway_origin: [f32; 4],
    /// A mesh point's height in the placement: `dot(xyz, p) + w`.
    pub sway_up: [f32; 4],
    /// The bend's three frequencies in hertz (`sway_frequency`).
    pub sway_bend: [f32; 4],
    /// The detail's two frequencies, `1 / detail_reach` and the pivot (0
    /// the stem, 1 each piece's base).
    pub sway_detail: [f32; 4],
}

pub(crate) const MATERIAL_WORDS: usize = std::mem::size_of::<MaterialUniform>() / 4;

/// A mesh's axis-aligned bounding box in its own space, found once when
/// the mesh is uploaded.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Aabb {
    pub min: Vec3,
    pub max: Vec3,
}

impl Aabb {
    /// The box around `points`; `None` for no points.
    pub fn around(points: impl Iterator<Item = Vec3>) -> Option<Self> {
        points
            .fold(None, |acc: Option<(Vec3, Vec3)>, p| match acc {
                None => Some((p, p)),
                Some((min, max)) => Some((min.min(p), max.max(p))),
            })
            .map(|(min, max)| Self { min, max })
    }

    /// The sphere around the box: its center and half diagonal. Not the
    /// tightest sphere, but cheap, deterministic and always enclosing.
    pub fn sphere(&self) -> (Vec3, f32) {
        (
            (self.min + self.max) * 0.5,
            (self.max - self.min).length() * 0.5,
        )
    }

    /// The axis-aligned box around this box moved by the affine `m`: its
    /// center moved, its half sizes through the absolute value of `m`'s
    /// linear part (Arvo).
    pub fn transformed(self, m: Mat4) -> Self {
        let center = m.transform_point3((self.min + self.max) * 0.5);
        let half = (self.max - self.min) * 0.5;
        let abs = |v: Vec4| v.truncate().abs();
        let extents = abs(m.x_axis) * half.x + abs(m.y_axis) * half.y + abs(m.z_axis) * half.z;
        Self {
            min: center - extents,
            max: center + extents,
        }
    }

    /// The box moved into the world by `model`, as both a sphere and a
    /// world-axis-aligned box. Each encloses the mesh however it's rotated
    /// or scaled, so a view may cull on either.
    pub fn to_world(self, model: Mat4) -> WorldBounds {
        let center = (self.min + self.max) * 0.5;
        let half = (self.max - self.min) * 0.5;
        // The box's extent along each world axis: its half sizes through
        // the absolute value of the model's linear part (Arvo).
        let abs = |v: Vec4| v.truncate().abs();
        let extents =
            abs(model.x_axis) * half.x + abs(model.y_axis) * half.y + abs(model.z_axis) * half.z;
        WorldBounds {
            sphere: world_sphere(model, self.sphere()),
            center: model.transform_point3(center),
            extents,
        }
    }
}

/// A skinned mesh's bounds, per joint (ADR-0065): for each joint, the box
/// around the bind-pose vertices it moves (any weight above zero), and the
/// range of the vertices' weight sums. Found once when the mesh is
/// uploaded; `posed` turns them into the mesh's box for any pose.
///
/// A skinned vertex lands at `Σ wᵢ Mᵢ v`. Each `Mᵢ v` is inside joint `i`'s
/// box moved by `Mᵢ`, so with weights summing to one the vertex is inside
/// the box around every moved joint box, whatever the pose: a clip, a
/// crossfade or a palette written by a script. Weights summing to `s`
/// give the point a clip-space `w` of `s`, which the perspective divide
/// cancels, so the drawn point is the weighted average and stays in that
/// box. The box is still widened to hold it scaled by the smallest and the
/// largest sum, each taken together with 1, so it holds both.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SkinBounds {
    /// Indexed by joint; `None` for a joint no vertex weighs.
    joints: Vec<Option<Aabb>>,
    /// The smallest and largest weight sum of a weighted vertex.
    weight_sum: (f32, f32),
    /// A negative or non-finite weight or position, for which the bound
    /// doesn't hold: such a mesh is never culled, as before.
    unbounded: bool,
}

impl SkinBounds {
    /// The bounds of a skinned mesh's vertices, each `(position, joints,
    /// weights)`. A vertex with no weight lands at the origin with `w = 0`,
    /// which clips away; it's left out.
    pub fn new(vertices: impl Iterator<Item = ([f32; 3], [u32; 4], [f32; 4])>) -> Self {
        let mut joints: Vec<Option<(Vec3, Vec3)>> = Vec::new();
        let mut weight_sum: Option<(f32, f32)> = None;
        let mut unbounded = false;
        for (position, ids, weights) in vertices {
            let p = Vec3::from(position);
            if !p.is_finite() || weights.iter().any(|w| !(w.is_finite() && *w >= 0.0)) {
                unbounded = true;
                continue;
            }
            let sum: f32 = weights.iter().sum();
            if sum <= 0.0 {
                continue;
            }
            weight_sum = Some(match weight_sum {
                None => (sum, sum),
                Some((lo, hi)) => (lo.min(sum), hi.max(sum)),
            });
            for (&joint, &w) in ids.iter().zip(&weights) {
                if w <= 0.0 {
                    continue;
                }
                let j = joint as usize;
                if joints.len() <= j {
                    joints.resize(j + 1, None);
                }
                joints[j] = Some(match joints[j] {
                    None => (p, p),
                    Some((min, max)) => (min.min(p), max.max(p)),
                });
            }
        }
        Self {
            joints: joints
                .into_iter()
                .map(|b| b.map(|(min, max)| Aabb { min, max }))
                .collect(),
            weight_sum: weight_sum.unwrap_or((1.0, 1.0)),
            unbounded,
        }
    }

    /// The mesh's box in its own space posed by `matrices` (a
    /// `JointPalette`'s, each a joint's skinning matrix): the box around
    /// each weighted joint's box moved by its matrix. `None` when the
    /// bound doesn't hold (a weighted joint has no matrix, a matrix isn't
    /// affine or finite, or the weights are bad), and the mesh is then
    /// never culled.
    pub fn posed(&self, matrices: &[[[f32; 4]; 4]]) -> Option<Aabb> {
        if self.unbounded {
            return None;
        }
        let mut posed: Option<(Vec3, Vec3)> = None;
        for (joint, aabb) in self.joints.iter().enumerate() {
            let Some(aabb) = aabb else { continue };
            let m = Mat4::from_cols_array_2d(matrices.get(joint)?);
            if m.row(3) != Vec4::W {
                return None;
            }
            let moved = aabb.transformed(m);
            posed = Some(match posed {
                None => (moved.min, moved.max),
                Some((min, max)) => (min.min(moved.min), max.max(moved.max)),
            });
        }
        let (min, max) = posed?;
        // Always including 1: the rasterized point is the average (see
        // above), and scaling by `s` alone could shrink the box off it.
        let (lo, hi) = (self.weight_sum.0.min(1.0), self.weight_sum.1.max(1.0));
        let (min, max) = ((min * lo).min(min * hi), (max * lo).max(max * hi));
        (min.is_finite() && max.is_finite()).then_some(Aabb { min, max })
    }
}

/// A drawable's bounds in the world (`Aabb::to_world`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct WorldBounds {
    pub sphere: (Vec3, f32),
    pub center: Vec3,
    pub extents: Vec3,
}

impl WorldBounds {
    /// Whether the drawable may be seen in the frustum `planes` bound: only
    /// when neither its sphere nor its box is wholly outside one plane.
    pub fn in_frustum(&self, planes: &[Vec4; 6]) -> bool {
        sphere_in_frustum(planes, self.sphere) && box_in_frustum(planes, self.center, self.extents)
    }
}

/// `sphere` (in a mesh's own space) moved into the world by `model`: the
/// center transformed, the radius scaled by the largest axis scale, so the
/// result encloses the mesh however it's scaled.
pub(crate) fn world_sphere(model: Mat4, (center, radius): (Vec3, f32)) -> (Vec3, f32) {
    let scale = model
        .x_axis
        .truncate()
        .length()
        .max(model.y_axis.truncate().length())
        .max(model.z_axis.truncate().length());
    (model.transform_point3(center), radius * scale)
}

/// The six planes of the frustum `view_proj` sees (wgpu's clip space, depth
/// from 0 to 1), each `(normal, d)` with the inside where `normal · p + d
/// >= 0`, normalized so a sphere test reads distances (Gribb and Hartmann).
pub(crate) fn frustum_planes(view_proj: Mat4) -> [Vec4; 6] {
    let (r0, r1, r2, r3) = (
        view_proj.row(0),
        view_proj.row(1),
        view_proj.row(2),
        view_proj.row(3),
    );
    [r3 + r0, r3 - r0, r3 + r1, r3 - r1, r2, r3 - r2].map(|p| p / p.truncate().length())
}

/// Whether a sphere is at least partly inside the frustum: a conservative
/// test (a sphere just outside a frustum's corner passes), so it never
/// drops anything that could be seen or write depth.
pub(crate) fn sphere_in_frustum(planes: &[Vec4; 6], (center, radius): (Vec3, f32)) -> bool {
    planes
        .iter()
        .all(|p| p.truncate().dot(center) + p.w >= -radius)
}

/// Whether a world-axis-aligned box is at least partly inside the
/// frustum, as conservative as the sphere test: the box is out only when
/// its corner nearest a plane's inside is still outside it.
pub(crate) fn box_in_frustum(planes: &[Vec4; 6], center: Vec3, extents: Vec3) -> bool {
    planes.iter().all(|p| {
        let n = p.truncate();
        n.dot(center) + p.w >= -n.abs().dot(extents)
    })
}

/// What one instanced draw binds: everything but the instances. Drawables
/// whose keys are equal share a class, and drawables of one class seen by
/// one view are one draw.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct DrawKey {
    pub pipeline: wgpu::RenderPipeline,
    pub vertex: wgpu::Buffer,
    pub index: wgpu::Buffer,
    pub count: u32,
    /// Group 1's material textures; `None` for a depth-only shadow draw.
    pub textures: Option<wgpu::BindGroup>,
    /// A skinned mesh's joint matrices, one entity's own, so a skinned
    /// drawable is always a class of its own.
    pub joints: Option<wgpu::BindGroup>,
    /// The material's dynamic offset (`FrameDraws::material`).
    pub material: u32,
    /// A swaying mesh's pieces (ADR-0083), its second vertex buffer, in
    /// a swaying pipeline.
    pub sway: Option<wgpu::Buffer>,
}

/// A pass's classes, numbered densely in the order they're first seen.
#[derive(Default)]
pub(crate) struct Classes {
    pub keys: Vec<DrawKey>,
    ids: HashMap<DrawKey, u32>,
}

impl Classes {
    /// `key`'s class number, a new one if it's new.
    pub fn id(&mut self, key: DrawKey) -> u32 {
        if let Some(&id) = self.ids.get(&key) {
            return id;
        }
        let id = self.keys.len() as u32;
        self.ids.insert(key.clone(), id);
        self.keys.push(key);
        id
    }
}

/// One instanced draw: `instances` of `class`, their drawable indices at
/// `first..` in the frame's visible list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Batch {
    pub class: u32,
    pub first: u32,
    pub instances: u32,
}

impl Batch {
    pub fn instance_range(&self) -> std::ops::Range<u32> {
        self.first..self.first + self.instances
    }
}

/// How much one kind of pass drew in a frame (ADR-0055): the views it
/// drew, its draw calls, the drawables they drew, and the drawables it
/// could have drawn but culled. Summed over views.
///
/// With levels of detail (ADR-0068) a candidate is an entity, and it's
/// culled when it draws no level at all (out of the view, or at a level
/// with no mesh); `instances` counts the levels drawn, so an entity
/// crossfading between two counts twice. `levels[k]` is the instances
/// drawn at level `k` (0 is a `MeshRef`'s own mesh, every drawable
/// without levels included), and `faded` those drawn dithered,
/// crossfading.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct PassStats {
    pub views: u32,
    pub draws: u32,
    pub instances: u32,
    pub culled: u32,
    pub levels: [u32; crate::components::MAX_LOD_LEVELS + 1],
    pub faded: u32,
}

/// One view's draws as `PassStats` counts them (`drawables::count_view`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ViewCount {
    pub entities: u32,
    pub levels: [u32; crate::components::MAX_LOD_LEVELS + 1],
    pub faded: u32,
}

impl PassStats {
    /// Adds a view of `candidates` entities, its `batches`, and what they
    /// drew (`count`).
    pub(crate) fn add_view(&mut self, batches: &[Batch], candidates: u32, count: ViewCount) {
        let instances: u32 = batches.iter().map(|b| b.instances).sum();
        self.views += 1;
        self.draws += batches.len() as u32;
        self.instances += instances;
        self.culled += candidates - count.entities;
        for (sum, n) in self.levels.iter_mut().zip(count.levels) {
            *sum += n;
        }
        self.faded += count.faded;
    }
}

/// What the last frame drew, mesh draws only (the sky, particles and text
/// are a few fixed draws of their own): `engine render`'s `stats`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct RenderStats {
    /// Entities with a `MeshRef`, terrain chunks (ADR-0070) and scatter
    /// cells (ADR-0078), before culling, hidden ones (ADR-0060) included;
    /// `main`'s candidates leave those out.
    pub drawables: u32,
    /// The terrains' chunks among `drawables` (ADR-0070). Each is counted
    /// in a pass like an entity, its levels of detail like a mesh's.
    pub terrain_chunks: u32,
    /// The scatters' cells among `drawables` (ADR-0078), in place of
    /// their entities. Each is counted in a pass like an entity (culled
    /// when it draws no placement), and each placement drawn at a level
    /// as an instance at that level.
    pub scatter_cells: u32,
    /// The camera's view.
    pub main: PassStats,
    /// The sun's cascades and every local light's views (ADR-0051,
    /// ADR-0052).
    pub shadow: PassStats,
    /// The light probes' faces (ADR-0054), when this frame captured them:
    /// one capture pass's worth (a capture runs `PROBE_CAPTURE_PASSES`
    /// with the same draws), not counting its own shadow views.
    pub probes: PassStats,
}

/// Everything group 0 holds for one submission's mesh passes, built on the
/// CPU, then written by `DrawBuffers::upload`.
#[derive(Clone)]
pub(crate) struct FrameDraws {
    /// The uniforms' dynamic-offset stride.
    stride: usize,
    pub views: Vec<u8>,
    pub materials: Vec<u8>,
    material_offsets: HashMap<[u32; MATERIAL_WORDS], u32>,
    /// Shared, so a frame copied from the kept tables (ADR-0058) doesn't
    /// copy every model: with scatters (ADR-0078) there can be tens of
    /// thousands.
    pub models: std::sync::Arc<Vec<[[f32; 4]; 4]>>,
    /// A generation (`fresh_generation`) for `models`' contents, replaced
    /// whenever they change: draw buffers that last uploaded these models
    /// don't upload them again.
    pub models_id: u64,
    pub visible: Vec<u32>,
}

impl FrameDraws {
    /// A frame whose drawables have these model matrices, in order. Offset
    /// 0 of the material table is all zeros, for draws that read no
    /// material (a depth-only shadow).
    pub fn new(stride: usize, models: Vec<[[f32; 4]; 4]>) -> Self {
        let mut frame = Self {
            stride,
            views: Vec::new(),
            materials: Vec::new(),
            material_offsets: HashMap::new(),
            models: std::sync::Arc::new(models),
            models_id: crate::drawables::fresh_generation(),
            visible: Vec::new(),
        };
        frame.material(bytemuck::Zeroable::zeroed());
        frame
    }

    /// Appends a view, returning its dynamic offset.
    pub fn view(&mut self, view: ViewUniform) -> u32 {
        push_padded(&mut self.views, bytemuck::bytes_of(&view), self.stride)
    }

    /// A material's dynamic offset, appending it if it's new. Equal bit
    /// patterns share an entry.
    pub fn material(&mut self, material: MaterialUniform) -> u32 {
        let key: [u32; MATERIAL_WORDS] = bytemuck::cast(material);
        if let Some(&offset) = self.material_offsets.get(&key) {
            return offset;
        }
        let offset = push_padded(
            &mut self.materials,
            bytemuck::bytes_of(&material),
            self.stride,
        );
        self.material_offsets.insert(key, offset);
        offset
    }

    /// One view's batches from its visible drawables, each `(drawable
    /// index, class)`, in drawable order: one batch per class, in the order
    /// of each class's first drawable.
    pub fn batch(&mut self, classes: usize, items: impl Iterator<Item = (u32, u32)>) -> Vec<Batch> {
        let mut slot = vec![u32::MAX; classes];
        let mut groups: Vec<(u32, Vec<u32>)> = Vec::new();
        for (drawable, class) in items {
            let s = &mut slot[class as usize];
            if *s == u32::MAX {
                *s = groups.len() as u32;
                groups.push((class, Vec::new()));
            }
            groups[*s as usize].1.push(drawable);
        }
        groups
            .into_iter()
            .map(|(class, drawables)| {
                let first = self.visible.len() as u32;
                self.visible.extend_from_slice(&drawables);
                Batch {
                    class,
                    first,
                    instances: drawables.len() as u32,
                }
            })
            .collect()
    }
}

impl FrameDraws {
    /// Appends a view's batches as `batch` made them before: its visible
    /// drawable indices, in batch order, and each batch's class and
    /// length (`drawables::memo_batches`).
    pub fn replay(&mut self, visible: &[u32], batches: &[(u32, u32)]) -> Vec<Batch> {
        let mut first = self.visible.len() as u32;
        self.visible.extend_from_slice(visible);
        batches
            .iter()
            .map(|&(class, instances)| {
                let batch = Batch {
                    class,
                    first,
                    instances,
                };
                first += instances;
                batch
            })
            .collect()
    }
}

fn push_padded(bytes: &mut Vec<u8>, data: &[u8], stride: usize) -> u32 {
    let offset = bytes.len();
    bytes.extend_from_slice(data);
    bytes.resize(offset + stride, 0);
    offset as u32
}

/// The GPU side of `FrameDraws`: four buffers and the bind group over
/// them, kept across frames and grown (to a power of two) when a frame
/// needs more, never shrunk.
pub(crate) struct DrawBuffers {
    buffers: [(wgpu::Buffer, u64); 4],
    bind_group: wgpu::BindGroup,
    /// The bind group with another visible list in binding 3 (the GPU's
    /// culling's, ADR-0085), and that buffer.
    with_visible: Option<(wgpu::Buffer, wgpu::BindGroup)>,
    /// The `FrameDraws::models_id` whose models the models buffer holds.
    models_id: u64,
}

impl DrawBuffers {
    /// Writes `frame` into `slot`'s buffers, first (re)creating any too
    /// small, and returns the bind group over them.
    pub fn upload(
        slot: &mut Option<DrawBuffers>,
        device: &wgpu::Device,
        queue: &GpuQueue,
        layout: &wgpu::BindGroupLayout,
        frame: &FrameDraws,
    ) -> wgpu::BindGroup {
        let data: [&[u8]; 4] = [
            &frame.views,
            &frame.materials,
            bytemuck::cast_slice(&frame.models),
            bytemuck::cast_slice(&frame.visible),
        ];
        const LABELS: [&str; 4] = [
            "weft-draw-views",
            "weft-draw-materials",
            "weft-draw-models",
            "weft-draw-visible",
        ];
        const USAGES: [wgpu::BufferUsages; 4] = [
            wgpu::BufferUsages::UNIFORM,
            wgpu::BufferUsages::UNIFORM,
            wgpu::BufferUsages::STORAGE,
            wgpu::BufferUsages::STORAGE,
        ];
        let need = |i: usize| (data[i].len() as u64).max(frame.stride as u64);
        let fits = slot
            .as_ref()
            .is_some_and(|s| (0..4).all(|i| s.buffers[i].1 >= need(i)));
        if !fits {
            let buffers = std::array::from_fn(|i| {
                let size = match slot.as_ref() {
                    Some(s) if s.buffers[i].1 >= need(i) => s.buffers[i].1,
                    _ => need(i).next_power_of_two(),
                };
                let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(LABELS[i]),
                    size,
                    usage: USAGES[i] | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                (buffer, size)
            });
            fn uniform(buffer: &wgpu::Buffer, size: usize) -> wgpu::BindingResource<'_> {
                wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer,
                    offset: 0,
                    size: wgpu::BufferSize::new(size as u64),
                })
            }
            let [(views, _), (materials, _), (models, _), (visible, _)] = &buffers;
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("weft-draw-bind-group"),
                layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: uniform(views, std::mem::size_of::<ViewUniform>()),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: uniform(materials, std::mem::size_of::<MaterialUniform>()),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: models.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: visible.as_entire_binding(),
                    },
                ],
            });
            *slot = Some(DrawBuffers {
                buffers,
                bind_group,
                with_visible: None,
                models_id: 0,
            });
        }
        let buffers = slot.as_mut().unwrap();
        for (i, (bytes, (buffer, _))) in data.iter().zip(&buffers.buffers).enumerate() {
            // The models only when they changed (ADR-0078).
            let kept = i == 2 && buffers.models_id == frame.models_id;
            if !bytes.is_empty() && !kept {
                queue.write_buffer(buffer, 0, bytes);
            }
        }
        buffers.models_id = frame.models_id;
        buffers.bind_group.clone()
    }

    /// `upload`, with `visible` (when given) bound as the visible list in
    /// place of the frame's own: a view culled on the GPU (ADR-0085)
    /// reads the list the GPU compacted.
    pub fn upload_with_visible(
        slot: &mut Option<DrawBuffers>,
        device: &wgpu::Device,
        queue: &GpuQueue,
        layout: &wgpu::BindGroupLayout,
        frame: &FrameDraws,
        visible: Option<&wgpu::Buffer>,
    ) -> wgpu::BindGroup {
        let own = Self::upload(slot, device, queue, layout, frame);
        let Some(visible) = visible else {
            return own;
        };
        let buffers = slot.as_mut().expect("uploaded");
        if let Some((kept, group)) = &buffers.with_visible {
            if kept == visible {
                return group.clone();
            }
        }
        let [(views, _), (materials, _), (models, _), _] = &buffers.buffers;
        fn entry(
            binding: u32,
            buffer: &wgpu::Buffer,
            size: Option<usize>,
        ) -> wgpu::BindGroupEntry<'_> {
            wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer,
                    offset: 0,
                    size: size.and_then(|s| wgpu::BufferSize::new(s as u64)),
                }),
            }
        }
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("weft-draw-bind-group-gpu-culled"),
            layout,
            entries: &[
                entry(0, views, Some(std::mem::size_of::<ViewUniform>())),
                entry(1, materials, Some(std::mem::size_of::<MaterialUniform>())),
                entry(2, models, None),
                entry(3, visible, None),
            ],
        });
        buffers.with_visible = Some((visible.clone(), group.clone()));
        group
    }
}

/// Group 0's layout (`draw_bindings.wgsl`), shared by every mesh pipeline.
pub(crate) fn draw_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let uniform = |binding, size: usize| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: true,
            min_binding_size: wgpu::BufferSize::new(size as u64),
        },
        count: None,
    };
    let storage = |binding| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    };
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("weft-draw-layout"),
        entries: &[
            uniform(0, std::mem::size_of::<ViewUniform>()),
            uniform(1, std::mem::size_of::<MaterialUniform>()),
            storage(2),
            storage(3),
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batches_follow_first_use_and_keep_drawable_order() {
        let mut frame = FrameDraws::new(256, vec![[[0.0; 4]; 4]; 6]);
        // Drawables 0..6 in classes 2, 0, 2, 1, 0, 2; drawable 3 culled.
        let items = [(0, 2), (1, 0), (2, 2), (4, 0), (5, 2)];
        let batches = frame.batch(3, items.into_iter());
        assert_eq!(
            batches,
            vec![
                Batch {
                    class: 2,
                    first: 0,
                    instances: 3
                },
                Batch {
                    class: 0,
                    first: 3,
                    instances: 2
                },
            ]
        );
        assert_eq!(frame.visible, vec![0, 2, 5, 1, 4]);
        // A second view appends after the first.
        let batches = frame.batch(3, [(3, 1)].into_iter());
        assert_eq!(batches[0].instance_range(), 5..6);
    }

    #[test]
    fn equal_materials_share_an_offset() {
        let mut frame = FrameDraws::new(256, Vec::new());
        let a = MaterialUniform {
            color: [1.0, 0.5, 0.25, 1.0],
            ..bytemuck::Zeroable::zeroed()
        };
        let b = MaterialUniform {
            color: [1.0, 0.5, 0.25, 0.5],
            ..a
        };
        // Offset 0 is the zeroed material.
        assert_eq!(frame.material(bytemuck::Zeroable::zeroed()), 0);
        assert_eq!(frame.material(a), 256);
        assert_eq!(frame.material(b), 512);
        assert_eq!(frame.material(a), 256);
        assert_eq!(frame.materials.len(), 3 * 256);
    }

    #[test]
    fn world_bounds_enclose_a_rotated_scaled_box() {
        let aabb = Aabb::around([Vec3::splat(-0.5), Vec3::splat(0.5)].into_iter()).unwrap();
        assert_eq!(aabb.sphere(), (Vec3::ZERO, 0.75f32.sqrt()));
        assert_eq!(Aabb::around(std::iter::empty()), None);
        // A 4 m by 1 m by 1 m slab turned 90 degrees about y: 4 m along z.
        let model = Mat4::from_scale_rotation_translation(
            Vec3::new(4.0, 1.0, 1.0),
            glam::Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            Vec3::new(2.0, 0.0, 0.0),
        );
        let world = aabb.to_world(model);
        assert!((world.center - Vec3::new(2.0, 0.0, 0.0)).length() < 1e-6);
        assert!((world.extents - Vec3::new(0.5, 0.5, 2.0)).length() < 1e-5);
        assert!((world.sphere.1 - 0.75f32.sqrt() * 4.0).abs() < 1e-5);
    }

    #[test]
    fn a_box_is_culled_only_when_wholly_outside_one_plane() {
        let proj = glam::camera::rh::proj::directx::perspective(90f32.to_radians(), 1.0, 0.1, 10.0);
        let view = glam::camera::rh::view::look_at_mat4(Vec3::ZERO, Vec3::NEG_Z, Vec3::Y);
        let planes = frustum_planes(proj * view);
        let inside = |c: Vec3, e: Vec3| box_in_frustum(&planes, c, e);
        assert!(inside(Vec3::new(0.0, 0.0, -5.0), Vec3::splat(0.1)));
        assert!(inside(Vec3::new(5.5, 0.0, -5.0), Vec3::splat(0.6))); // straddles x = -z
        assert!(!inside(Vec3::new(7.0, 0.0, -5.0), Vec3::splat(1.0)));
        assert!(!inside(Vec3::new(0.0, 0.0, 1.0), Vec3::splat(0.5))); // behind
                                                                      // A long thin wall beside the frustum, which its sphere (radius
                                                                      // ~5) reaches but its box doesn't.
        let wall = Aabb {
            min: Vec3::new(-0.1, -5.0, -0.1),
            max: Vec3::new(0.1, 5.0, 0.1),
        }
        .to_world(Mat4::from_translation(Vec3::new(8.0, 0.0, -2.0)));
        assert!(sphere_in_frustum(&planes, wall.sphere));
        assert!(!wall.in_frustum(&planes));
    }

    /// The skinned positions `Σ wᵢ Mᵢ v`, divided by their `w` (the weight
    /// sum) as the perspective divide does to what the shaders compute.
    fn skinned(
        vertices: &[([f32; 3], [u32; 4], [f32; 4])],
        matrices: &[[[f32; 4]; 4]],
    ) -> Vec<Vec3> {
        vertices
            .iter()
            .map(|(p, joints, weights)| {
                let v = Vec3::from(*p).extend(1.0);
                let mut sum = Vec4::ZERO;
                for (&j, &w) in joints.iter().zip(weights) {
                    sum += Mat4::from_cols_array_2d(&matrices[j as usize]) * v * w;
                }
                sum.truncate() / sum.w
            })
            .collect()
    }

    fn contains(aabb: &Aabb, p: Vec3) -> bool {
        let eps = 1e-5;
        p.cmpge(aabb.min - eps).all() && p.cmple(aabb.max + eps).all()
    }

    #[test]
    fn posed_skin_bounds_hold_every_vertex_of_any_pose() {
        // A three-joint strip: a root, a middle and a tip, with vertices
        // weighted to one, to two in between, and one with three.
        let vertices = [
            ([-0.5, 0.0, 0.0], [0, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]),
            ([0.5, 0.0, 0.0], [0, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]),
            ([-0.5, 1.0, 0.0], [0, 1, 0, 0], [0.5, 0.5, 0.0, 0.0]),
            ([0.5, 1.0, 0.2], [0, 1, 2, 0], [0.2, 0.5, 0.3, 0.0]),
            ([-0.5, 2.0, 0.0], [1, 2, 0, 0], [0.25, 0.75, 0.0, 0.0]),
            ([0.5, 2.0, -0.1], [2, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]),
        ];
        let bounds = SkinBounds::new(vertices.into_iter());
        // The bind pose: the box around the vertices.
        let identity = [Mat4::IDENTITY.to_cols_array_2d(); 3];
        let bind = bounds.posed(&identity).unwrap();
        assert!((bind.min - Vec3::new(-0.5, 0.0, -0.1)).abs().max_element() < 1e-6);
        assert!((bind.max - Vec3::new(0.5, 2.0, 0.2)).abs().max_element() < 1e-6);
        // Poses bending the middle and tip far out, and one throwing the
        // tip 10 m away: every skinned vertex stays inside.
        let bend = |a: f32, b: f32, reach: Vec3| {
            let middle = Mat4::from_translation(Vec3::Y)
                * Mat4::from_rotation_z(a)
                * Mat4::from_translation(-Vec3::Y);
            let tip = middle
                * Mat4::from_translation(Vec3::Y * 2.0 + reach)
                * Mat4::from_rotation_x(b)
                * Mat4::from_translation(-Vec3::Y * 2.0);
            [Mat4::IDENTITY, middle, tip].map(|m| m.to_cols_array_2d())
        };
        for pose in [
            bend(0.5, 0.0, Vec3::ZERO),
            bend(-2.0, 1.3, Vec3::ZERO),
            bend(3.0, -2.5, Vec3::new(10.0, 0.0, 0.0)),
        ] {
            let aabb = bounds.posed(&pose).unwrap();
            for p in skinned(&vertices, &pose) {
                assert!(contains(&aabb, p), "{p} outside {aabb:?}");
            }
        }
        let far = bend(0.0, 0.0, Vec3::new(10.0, 0.0, 0.0));
        assert!(bounds.posed(&far).unwrap().max.x >= 10.5);
    }

    #[test]
    fn skin_bounds_widen_for_weights_off_one_and_give_up_when_they_cannot_hold() {
        // Weights summing to 1.2 and 0.9: the box holds the drawn points.
        let vertices = [
            ([0.0, 1.0, 0.0], [0, 0, 0, 0], [1.2, 0.0, 0.0, 0.0]),
            ([0.0, -1.0, 0.0], [0, 0, 0, 0], [0.9, 0.0, 0.0, 0.0]),
        ];
        let bounds = SkinBounds::new(vertices.into_iter());
        let shift = [Mat4::from_translation(Vec3::new(3.0, 0.0, 0.0)).to_cols_array_2d()];
        let aabb = bounds.posed(&shift).unwrap();
        for p in skinned(&vertices, &shift) {
            assert!(contains(&aabb, p), "{p} outside {aabb:?}");
        }
        // Every weight summing to 0.5, on a box away from the origin: the
        // drawn point is still the unscaled one, which the box must hold.
        let half = [([4.0, 4.0, 4.0], [0, 0, 0, 0], [0.5, 0.0, 0.0, 0.0])];
        let half_bounds = SkinBounds::new(half.into_iter());
        let aabb = half_bounds.posed(&shift).unwrap();
        for p in skinned(&half, &shift) {
            assert!(contains(&aabb, p), "{p} outside {aabb:?}");
        }
        // A weighted joint with no matrix, a projective matrix, and a
        // negative weight: no bound, so never culled.
        assert_eq!(bounds.posed(&[]), None);
        let mut projective = Mat4::IDENTITY;
        projective.x_axis.w = 0.5;
        assert_eq!(bounds.posed(&[projective.to_cols_array_2d()]), None);
        let negative =
            SkinBounds::new([([0.0; 3], [0, 1, 0, 0], [1.5, -0.5, 0.0, 0.0])].into_iter());
        assert_eq!(
            negative.posed(&[Mat4::IDENTITY.to_cols_array_2d(); 2]),
            None
        );
        // Joints no vertex weighs need no matrix: the palette can be
        // shorter than the skeleton past the last weighted joint.
        let first =
            SkinBounds::new([([1.0, 0.0, 0.0], [0, 5, 0, 0], [1.0, 0.0, 0.0, 0.0])].into_iter());
        assert!(first.posed(&[Mat4::IDENTITY.to_cols_array_2d()]).is_some());
    }
}
