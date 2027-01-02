//! GPU-driven culling and draw submission (ADR-0085).
//!
//! The CPU lays out, once per change of the frame's tables, every
//! candidate instance (each drawable's own model and each scatter
//! placement, ADR-0078) with its bounds, its band of screen sizes
//! (ADR-0068) and the *slots* its draws take in each kind of view (see
//! `cull_common.wgsl`). Each frame it writes one `CullView` per view (the
//! camera's and every shadow view's) and records four compute steps: the
//! cull (frustum, a spot's cone, a sun cascade's receivers, ADR-0076, and
//! the level of detail with its crossfade), a prefix sum over what was
//! drawn, the compaction of each class's instances into its run of the
//! visible list, and one indexed indirect draw per class and view. The
//! passes then draw every class of a view indirectly, so the CPU never
//! walks a view's drawables, and the counts `render` reports come back
//! from the GPU (`read_stats`).
//!
//! Shadow layers are still kept while what they hold holds (ADR-0058).
//! The CPU knows when a layer must be drawn (its view or a caster in it
//! changed, the wind moved a swaying caster, it was never drawn) and when
//! nothing its culling depends on changed (it's kept, as before). When
//! only where its levels and receivers are chosen from moved (the camera
//! stepped, but not the cascade), the GPU decides: it compares a digest of
//! the casters it culled with the one the layer was drawn with, and clears
//! and draws the layer only when they differ.

use std::collections::HashMap;

use glam::{Mat4, Vec3, Vec4};

use super::lighting::SpotCone;
use super::shadows::{CascadeReceivers, ShadowLayer, SHADOW_CASCADES};
use super::GpuQueue;
use crate::batch::{frustum_planes, PassStats, WorldBounds};
use crate::components::{LOD_FADE, MAX_LOD_LEVELS};
use crate::drawables::{FrameTables, LodEye};

/// No slot: a draw the candidate never makes in a kind of view.
const NONE: u32 = u32::MAX;
/// A view's words in the stats buffer (`STAT_*` in `cull_common.wgsl`).
const STAT_WORDS: usize = 16;
const STAT_ENTITIES: usize = 0;
const STAT_INSTANCES: usize = 1;
const STAT_DRAWS: usize = 2;
const STAT_FADED: usize = 3;
const STAT_LEVELS: usize = 4;
const STAT_REDRAW: usize = 12;
/// Elements a scan workgroup sums (`SCAN_BLOCK`).
const SCAN_BLOCK: u32 = 1024;
/// A uniform's dynamic-offset alignment, for each scan level's words.
const LEVEL_STRIDE: u64 = 256;
/// Scan levels: 1,024³ slots is far past the 16,777,216 instances a
/// frame may have.
const MAX_LEVELS: usize = 4;
/// Threads in a workgroup of every kernel but `decide`.
const WORKGROUP: u32 = 256;

/// A shadow view's mode (`MODE_*` in `cull_common.wgsl`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LayerMode {
    /// The CPU knows the layer must be drawn: cleared and drawn.
    Draw,
    /// Only the eye its casters are chosen from moved: the GPU draws it
    /// when the casters it culls differ from the ones it holds.
    Maybe,
    /// Nothing its culling depends on changed: culled for the counts, not
    /// drawn.
    Keep,
}

impl LayerMode {
    fn word(self) -> u32 {
        match self {
            LayerMode::Draw => 1,
            LayerMode::Maybe => 2,
            LayerMode::Keep => 3,
        }
    }
}

/// One candidate, as `cull_common.wgsl`'s `Instance`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct CullInstance {
    sphere: [f32; 4],
    box_center: [f32; 4],
    box_extents: [f32; 4],
    lod: [f32; 4],
    band: [f32; 4],
    model: u32,
    span: u32,
    level: u32,
    slot_main: u32,
    slot_fade: u32,
    slot_shadow: u32,
    _pad: [u32; 2],
}

/// One view, as `cull_common.wgsl`'s `View`.
#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct CullView {
    planes: [[f32; 4]; 6],
    region: [[f32; 4]; 6],
    sweep: [f32; 4],
    cone_apex: [f32; 4],
    cone_axis: [f32; 4],
    eye: [f32; 4],
    lod: [f32; 4],
    kind: u32,
    slot_base: u32,
    layout_base: u32,
    slots: u32,
    stats_base: u32,
    span_base: u32,
    group_base: u32,
    args_base: u32,
    group_count: u32,
    mode: u32,
    layer: u32,
    candidates: u32,
    view_count: u32,
    _pad: [u32; 3],
}

/// One class's run of a view kind's slots (`Group`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct Group {
    start: u32,
    len: u32,
    index_count: u32,
    _pad: u32,
}

/// One kind of view's slots: each slot's group's first slot, the groups
/// in class order, and each group's class.
#[derive(Default)]
struct KindLayout {
    slot_starts: Vec<u32>,
    groups: Vec<Group>,
    classes: Vec<u32>,
    /// What bounds each group's candidates, for `GpuCull::groups_to_draw`.
    bounds: Vec<GroupBounds>,
}

/// What bounds a group's candidates, so the CPU can leave out the draw of
/// a class no candidate of which a view can draw (each indirect draw
/// costs the GPU a little even when empty): the box around their boxes
/// (`None` when one is never culled), and the box around their levels'
/// spheres' centres, the range of their radii and of their bands (`None`
/// when one has no levels).
#[derive(Debug, Clone, Copy, PartialEq)]
struct GroupBounds {
    aabb: Option<(Vec3, Vec3)>,
    lod: Option<GroupLod>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct GroupLod {
    centers: (Vec3, Vec3),
    radii: (f32, f32),
    /// The smallest `lo` and the largest `hi` (infinite for one without).
    lo: f32,
    hi: f32,
}

impl GroupBounds {
    const EMPTY: GroupBounds = GroupBounds {
        aabb: Some((Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY))),
        lod: Some(GroupLod {
            centers: (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)),
            radii: (f32::INFINITY, 0.0),
            lo: f32::INFINITY,
            hi: 0.0,
        }),
    };

    /// Grows it to hold `inst`.
    fn add(&mut self, inst: &CullInstance) {
        self.aabb = match (self.aabb, inst.sphere[3] >= 0.0) {
            (Some((min, max)), true) => {
                let c = Vec3::from_slice(&inst.box_center[..3]);
                let e = Vec3::from_slice(&inst.box_extents[..3]);
                Some((min.min(c - e), max.max(c + e)))
            }
            _ => None,
        };
        self.lod = match (self.lod, inst.lod[3] >= 0.0) {
            (Some(l), true) => {
                let c = Vec3::from_slice(&inst.lod[..3]);
                let hi = match inst.band[2] != 0.0 {
                    true => inst.band[1],
                    false => f32::INFINITY,
                };
                Some(GroupLod {
                    centers: (l.centers.0.min(c), l.centers.1.max(c)),
                    radii: (l.radii.0.min(inst.lod[3]), l.radii.1.max(inst.lod[3])),
                    lo: l.lo.min(inst.band[0]),
                    hi: l.hi.max(hi),
                })
            }
            _ => None,
        };
    }

    /// Whether a view whose volume is `test`'s and whose levels are
    /// chosen from `eye` may draw any of the group: never wrong the other
    /// way, so the GPU's culling alone decides what's drawn.
    fn may_draw(&self, test: &dyn Fn(Vec3, Vec3) -> bool, eye: &LodEye) -> bool {
        if let Some((min, max)) = self.aabb {
            if !test(min, max) {
                return false;
            }
        }
        let Some(l) = self.lod else {
            return true;
        };
        // The screen sizes any of the group can have (`ClusterView::judge`),
        // widened a little so rounding can't leave out a draw.
        let (min, max) = l.centers;
        let mut s_lo: f32 = f32::INFINITY;
        let mut s_hi: f32 = 0.0;
        for p in &eye.points {
            let near = p.clamp(min, max).distance(*p).max(1e-6);
            let far = (*p - min).abs().max((*p - max).abs()).length().max(1e-6);
            s_lo = s_lo.min(l.radii.0 * eye.scale / far);
            s_hi = s_hi.max(l.radii.1 * eye.scale / near);
        }
        let s_lo = s_lo.min(l.radii.0 * eye.limit) * (1.0 - 1e-3);
        let s_hi = s_hi.min(l.radii.1 * eye.limit) * (1.0 + 1e-3);
        let (lo, hi) = match eye.fade {
            true => (l.lo / LOD_FADE, l.hi * LOD_FADE),
            false => (l.lo, l.hi),
        };
        s_hi >= lo && s_lo < hi
    }
}

impl KindLayout {
    /// The layout of `emissions`, each `(class, candidate's slot field)`,
    /// in candidate order: slots sorted by class, then by candidate (a
    /// stable counting sort). Returns each emission's slot.
    fn of(
        emissions: &[(u32, usize)],
        class_count: usize,
        index_counts: &[u32],
    ) -> (Self, Vec<u32>) {
        let mut counts = vec![0u32; class_count];
        for &(class, _) in emissions {
            counts[class as usize] += 1;
        }
        let mut next = Vec::with_capacity(class_count);
        let mut layout = KindLayout::default();
        let mut start = 0u32;
        for (class, &n) in counts.iter().enumerate() {
            next.push(start);
            if n > 0 {
                layout.groups.push(Group {
                    start,
                    len: n,
                    index_count: index_counts[class],
                    _pad: 0,
                });
                layout.classes.push(class as u32);
                layout
                    .slot_starts
                    .extend(std::iter::repeat_n(start, n as usize));
            }
            start += n;
        }
        let slots = emissions
            .iter()
            .map(|&(class, _)| {
                let s = &mut next[class as usize];
                *s += 1;
                *s - 1
            })
            .collect();
        (layout, slots)
    }

    fn slots(&self) -> u32 {
        self.slot_starts.len() as u32
    }
}

/// Everything a frame's culling reads that only the tables decide.
struct CullLayout {
    /// The tables' `(list, id, layout)` it was built from.
    key: (u64, u64, u64),
    instances: Vec<CullInstance>,
    main: KindLayout,
    shadow: KindLayout,
    /// One more than the largest span.
    spans: u32,
    /// The entities each kind of view could draw (`frame::candidates`).
    main_candidates: u32,
    shadow_candidates: u32,
}

/// `bounds` and a band as an instance's words: no bounds is a negative
/// radius (never culled), no band too (drawn whole).
fn instance_words(
    bounds: Option<&WorldBounds>,
    lod: Option<((Vec3, f32), (f32, f32))>,
) -> [[f32; 4]; 5] {
    let (sphere, center, extents) = match bounds {
        Some(b) => (
            b.sphere.0.extend(b.sphere.1).to_array(),
            b.center.extend(0.0).to_array(),
            b.extents.extend(0.0).to_array(),
        ),
        None => ([0.0, 0.0, 0.0, -1.0], [0.0; 4], [0.0; 4]),
    };
    let (lod, band) = match lod {
        Some(((c, r), (lo, hi))) => (
            c.extend(r).to_array(),
            [
                lo,
                if hi.is_finite() { hi } else { 0.0 },
                f32::from(u8::from(hi.is_finite())),
                0.0,
            ],
        ),
        None => ([0.0, 0.0, 0.0, -1.0], [0.0; 4]),
    };
    [sphere, center, extents, lod, band]
}

impl CullLayout {
    /// The candidates of `tables`, in (drawable, model) order, and their
    /// slots. `main_counts` and `shadow_counts` are each class's index
    /// count.
    fn new(
        tables: &FrameTables,
        main_counts: &[u32],
        shadow_counts: &[u32],
        main_rank: &[u8],
    ) -> Self {
        let mut instances = Vec::new();
        let drawables = tables.level.len();
        for i in 0..drawables {
            let (span, level) = (tables.span[i], u32::from(tables.level[i]));
            let mut push = |model: u32, bounds: Option<&WorldBounds>, lod| {
                let [sphere, box_center, box_extents, lod, band] = instance_words(bounds, lod);
                instances.push(CullInstance {
                    sphere,
                    box_center,
                    box_extents,
                    lod,
                    band,
                    model,
                    span,
                    level,
                    slot_main: NONE,
                    slot_fade: NONE,
                    slot_shadow: NONE,
                    _pad: [0; 2],
                });
            };
            match &tables.cluster[i] {
                None => push(
                    i as u32,
                    tables.bounds[i].as_ref(),
                    tables.lod[i].map(|l| ((l.center, l.radius), (l.lo, l.hi))),
                ),
                // A scatter cell's placements (ADR-0078), each culled by
                // its own bounds, or by the cell's without.
                Some(cluster) => {
                    for k in 0..cluster.data.models.len() {
                        let bounds = match &cluster.bounds {
                            Some(b) => Some(&b[k]),
                            None => tables.bounds[i].as_ref(),
                        };
                        let lod = cluster.band.map(|band| (cluster.data.spheres[k], band));
                        push(cluster.first + k as u32, bounds, lod);
                    }
                }
            }
        }
        // Each candidate's draws, in candidate order: the main view's
        // whole draw, then its crossfading one; a shadow view's cast.
        let owner = |c: &CullInstance| tables.owner(c.model);
        let mut main = Vec::new();
        let mut shadow = Vec::new();
        for (c, inst) in instances.iter().enumerate() {
            let i = owner(inst);
            if let Some(class) = tables.main_class[i] {
                main.push((class, 2 * c));
                if let Some(fade) = tables.fade_class[i] {
                    main.push((fade, 2 * c + 1));
                }
            }
            if let Some(class) = tables.shadow_class[i] {
                shadow.push((class, c));
            }
        }
        let (mut main_layout, main_slots) = KindLayout::of(&main, main_counts.len(), main_counts);
        // The main view draws its meshes, then terrain, then impostors
        // (`main_rank`), each in class order, so each part of the pass is
        // one run (and one timed section, ADR-0075).
        let mut order: Vec<usize> = (0..main_layout.groups.len()).collect();
        order.sort_by_key(|&g| main_rank[main_layout.classes[g] as usize]);
        main_layout.groups = order.iter().map(|&g| main_layout.groups[g]).collect();
        main_layout.classes = order.iter().map(|&g| main_layout.classes[g]).collect();
        let (shadow_layout, shadow_slots) =
            KindLayout::of(&shadow, shadow_counts.len(), shadow_counts);
        for (&(_, at), slot) in main.iter().zip(main_slots) {
            let inst = &mut instances[at / 2];
            match at % 2 {
                0 => inst.slot_main = slot,
                _ => inst.slot_fade = slot,
            }
        }
        for (&(_, c), slot) in shadow.iter().zip(shadow_slots) {
            instances[c].slot_shadow = slot;
        }
        // Each group's bounds, by class.
        let mut main_bounds = vec![GroupBounds::EMPTY; main_counts.len()];
        let mut shadow_bounds = vec![GroupBounds::EMPTY; shadow_counts.len()];
        for &(class, at) in &main {
            main_bounds[class as usize].add(&instances[at / 2]);
        }
        for &(class, c) in &shadow {
            shadow_bounds[class as usize].add(&instances[c]);
        }
        main_layout.bounds = main_layout
            .classes
            .iter()
            .map(|&c| main_bounds[c as usize])
            .collect();
        let mut shadow_layout = shadow_layout;
        shadow_layout.bounds = shadow_layout
            .classes
            .iter()
            .map(|&c| shadow_bounds[c as usize])
            .collect();
        CullLayout {
            key: (tables.key.0, tables.id, tables.layout),
            instances,
            main: main_layout,
            shadow: shadow_layout,
            spans: tables.span.iter().max().map_or(0, |s| s + 1),
            main_candidates: super::frame::candidates(&tables.main_class, &tables.level),
            shadow_candidates: super::frame::candidates(&tables.shadow_class, &tables.level),
        }
    }
}

/// A view to cull: what its volume and levels are, and (for a shadow
/// view) its layer and mode.
pub(super) struct ViewSpec<'a> {
    pub view_proj: Mat4,
    pub eye: &'a LodEye,
    pub cone: Option<SpotCone>,
    pub receivers: Option<&'a CascadeReceivers>,
    /// `None` for the main view.
    pub shadow: Option<(ShadowLayer, LayerMode)>,
}

/// A storage buffer kept across frames, grown to a power of two when a
/// frame needs more.
pub(super) struct Grown {
    pub(super) buffer: wgpu::Buffer,
    size: u64,
    label: &'static str,
    usage: wgpu::BufferUsages,
    /// The largest a storage binding may be (`fits`).
    limit: u64,
}

impl Grown {
    pub(super) fn new(
        device: &wgpu::Device,
        label: &'static str,
        usage: wgpu::BufferUsages,
    ) -> Self {
        let usage = usage | wgpu::BufferUsages::COPY_DST;
        Self {
            buffer: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: 256,
                usage,
                mapped_at_creation: false,
            }),
            size: 256,
            label,
            usage,
            limit: binding_limit(device),
        }
    }

    /// Grows it to hold `bytes`, which `fits`; whether it's a new buffer.
    pub(super) fn fit(&mut self, device: &wgpu::Device, bytes: u64) -> bool {
        if bytes <= self.size {
            return false;
        }
        debug_assert!(bytes <= self.limit, "{bytes} bytes for {}", self.label);
        self.size = bytes.next_power_of_two().min(self.limit).max(bytes);
        self.buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(self.label),
            size: self.size,
            usage: self.usage,
            mapped_at_creation: false,
        });
        true
    }
}

/// The largest buffer a frame's culling can bind: past it, the frame is
/// culled on the CPU (ADR-0085).
fn binding_limit(device: &wgpu::Device) -> u64 {
    let limits = device.limits();
    limits
        .max_storage_buffer_binding_size
        .min(limits.max_buffer_size)
        / 4
        * 4
}

/// The culling's kernels and buffers, kept across frames.
pub(super) struct GpuCull {
    cull: wgpu::ComputePipeline,
    scan_block: wgpu::ComputePipeline,
    scan_add: wgpu::ComputePipeline,
    compact: wgpu::ComputePipeline,
    decide: wgpu::ComputePipeline,
    draw_args: wgpu::ComputePipeline,
    /// Clears a shadow layer the GPU decides on: a fullscreen triangle at
    /// the far plane, drawn indirectly (`clear_args`).
    pub(super) clear: wgpu::RenderPipeline,
    instances: Grown,
    views: Grown,
    /// The flags, scanned in place, and each scan level's block sums.
    scan: Grown,
    entries: Grown,
    stats: Grown,
    spans: Grown,
    slot_starts: Grown,
    groups: Grown,
    /// Each view's groups' indexed indirect draws.
    pub(super) args: Grown,
    /// Each view's clearing draw (a shadow layer the GPU decides on).
    pub(super) clear_args: Grown,
    /// The compacted visible lists, every view's: what the mesh passes
    /// read as group 0's binding 3.
    pub(super) visible: Grown,
    /// Each shadow layer's digest of what it holds.
    digests: wgpu::Buffer,
    levels: wgpu::Buffer,
    stats_readback: Grown,
    /// Bind groups over the buffers, rebuilt when one grows.
    bind_groups: Option<BindGroups>,
    layout: Option<CullLayout>,
    /// The views this frame culls, as `prepare_views` laid them out.
    frame: Option<FrameViews>,
    /// The frame's counts, copied for `read_stats`.
    pending: Option<PendingStats>,
    /// Shadow layers' casters seen changing (`LayerWatch`).
    pub(super) watch: LayerWatch,
    /// Whether this frame's counts are copied out to be read.
    pub(super) want_stats: bool,
}

struct BindGroups {
    cull: wgpu::BindGroup,
    scan: Vec<(wgpu::BindGroup, wgpu::BindGroup)>,
    compact: wgpu::BindGroup,
    decide: wgpu::BindGroup,
    draw_args: wgpu::BindGroup,
}

/// This frame's views, laid out.
struct FrameViews {
    views: Vec<CullView>,
    /// Each view's kind: true for a shadow view.
    shadow: Vec<bool>,
    slots: u32,
    span_words: u32,
    max_groups: u32,
    /// The scan's levels: `(offset, len, sums)` in `scan`'s words.
    levels: Vec<[u32; 3]>,
    scan_words: u32,
}

/// What `read_stats` reads: the frame's counts, copied.
struct PendingStats {
    views: usize,
    main_candidates: u32,
    shadow_candidates: u32,
    shadow: Vec<bool>,
}

/// What the GPU counted for a frame: the camera's view's and the shadow
/// views' `PassStats`, and which shadow views it drew.
pub(super) struct CulledStats {
    pub main: PassStats,
    pub shadow: PassStats,
    pub shadow_drawn: Vec<bool>,
}

fn pipeline(
    device: &wgpu::Device,
    label: &str,
    source: &str,
    entry: &str,
) -> wgpu::ComputePipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(
            [include_str!("../cull_common.wgsl"), source]
                .concat()
                .into(),
        ),
    });
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(label),
        layout: None,
        module: &module,
        entry_point: Some(entry),
        compilation_options: Default::default(),
        cache: None,
    })
}

/// The layer-clearing draw's pipeline: depth 1.0 everywhere, whatever
/// is there.
fn clear_pipeline(device: &wgpu::Device) -> wgpu::RenderPipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("weft-cull-clear"),
        source: wgpu::ShaderSource::Wgsl(
            "@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
                let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0;
                return vec4<f32>(p, 1.0, 1.0);
            }"
            .into(),
        ),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("weft-cull-clear"),
        bind_group_layouts: &[],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("weft-cull-clear"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: None,
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: Some(wgpu::DepthStencilState {
            format: super::DEPTH_FORMAT,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

/// `n` workgroups as a dispatch's x and y, each within the 65,535 a
/// dimension may have; the kernels fold y back into their index.
fn spread(n: u32) -> (u32, u32) {
    const MAX: u32 = 65_535;
    if n <= MAX {
        (n.max(1), 1)
    } else {
        (MAX, n.div_ceil(MAX))
    }
}

impl GpuCull {
    /// Whether `device` can draw this way: indirect draws that start at
    /// an instance other than 0.
    pub(super) fn supported(device: &wgpu::Device) -> bool {
        device
            .features()
            .contains(wgpu::Features::INDIRECT_FIRST_INSTANCE)
    }

    pub(super) fn new(device: &wgpu::Device) -> Self {
        use wgpu::BufferUsages as U;
        let cull_src = include_str!("../cull.wgsl");
        let scan_src = include_str!("../cull_scan.wgsl");
        let args_src = include_str!("../cull_args.wgsl");
        let digest_words = 4 * (SHADOW_CASCADES + super::shadows::MAX_LOCAL_SHADOW_VIEWS) as u64;
        GpuCull {
            cull: pipeline(device, "weft-cull", cull_src, "cull"),
            scan_block: pipeline(device, "weft-cull-scan", scan_src, "scan_block"),
            scan_add: pipeline(device, "weft-cull-scan-add", scan_src, "scan_add"),
            compact: pipeline(
                device,
                "weft-cull-compact",
                include_str!("../cull_compact.wgsl"),
                "compact",
            ),
            decide: pipeline(device, "weft-cull-decide", args_src, "decide"),
            draw_args: pipeline(device, "weft-cull-args", args_src, "draw_args"),
            clear: clear_pipeline(device),
            instances: Grown::new(device, "weft-cull-instances", U::STORAGE),
            views: Grown::new(device, "weft-cull-views", U::STORAGE),
            scan: Grown::new(device, "weft-cull-scan", U::STORAGE),
            entries: Grown::new(device, "weft-cull-entries", U::STORAGE),
            stats: Grown::new(device, "weft-cull-stats", U::STORAGE | U::COPY_SRC),
            spans: Grown::new(device, "weft-cull-spans", U::STORAGE),
            slot_starts: Grown::new(device, "weft-cull-slot-starts", U::STORAGE),
            groups: Grown::new(device, "weft-cull-groups", U::STORAGE),
            args: Grown::new(device, "weft-cull-args", U::STORAGE | U::INDIRECT),
            clear_args: Grown::new(device, "weft-cull-clear-args", U::STORAGE | U::INDIRECT),
            visible: Grown::new(device, "weft-cull-visible", U::STORAGE),
            digests: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("weft-cull-digests"),
                size: digest_words * 4,
                usage: U::STORAGE,
                mapped_at_creation: false,
            }),
            levels: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("weft-cull-levels"),
                size: LEVEL_STRIDE * MAX_LEVELS as u64,
                usage: U::UNIFORM | U::COPY_DST,
                mapped_at_creation: false,
            }),
            stats_readback: Grown::new(device, "weft-cull-stats-readback", U::MAP_READ),
            bind_groups: None,
            layout: None,
            frame: None,
            pending: None,
            watch: LayerWatch::default(),
            want_stats: false,
        }
    }

    /// Lays out `tables`' candidates, unless they're laid out already,
    /// and uploads them.
    pub(super) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &GpuQueue,
        tables: &FrameTables,
        main_rank: impl Fn(&crate::batch::DrawKey) -> u8,
    ) -> bool {
        let key = (tables.key.0, tables.id, tables.layout);
        if self.layout.as_ref().is_some_and(|l| l.key == key) {
            return true;
        }
        self.layout = None;
        let main_counts: Vec<u32> = tables.main_keys.iter().map(|k| k.count).collect();
        let shadow_counts: Vec<u32> = tables.shadow_keys.iter().map(|k| k.count).collect();
        let ranks: Vec<u8> = tables.main_keys.iter().map(main_rank).collect();
        let layout = CullLayout::new(tables, &main_counts, &shadow_counts, &ranks);
        let limit = self.instances.limit;
        let words = |n: usize| (n as u64).saturating_mul(4);
        let sizes = [
            (layout.instances.len() as u64).saturating_mul(size_of::<CullInstance>() as u64),
            words(layout.main.slot_starts.len() + layout.shadow.slot_starts.len()),
            (layout.main.groups.len() + layout.shadow.groups.len()) as u64
                * size_of::<Group>() as u64,
        ];
        if sizes.iter().any(|&b| b > limit) {
            return false;
        }
        let mut grew = self.instances.fit(
            device,
            (layout.instances.len() * size_of::<CullInstance>()) as u64,
        );
        let starts: Vec<u32> = layout
            .main
            .slot_starts
            .iter()
            .chain(&layout.shadow.slot_starts)
            .copied()
            .collect();
        let groups: Vec<Group> = layout
            .main
            .groups
            .iter()
            .chain(&layout.shadow.groups)
            .copied()
            .collect();
        grew |= self.slot_starts.fit(device, (starts.len() * 4) as u64);
        grew |= self
            .groups
            .fit(device, (groups.len() * size_of::<Group>()) as u64);
        if !layout.instances.is_empty() {
            queue.write_buffer(
                &self.instances.buffer,
                0,
                bytemuck::cast_slice(&layout.instances),
            );
        }
        if !starts.is_empty() {
            queue.write_buffer(&self.slot_starts.buffer, 0, bytemuck::cast_slice(&starts));
        }
        if !groups.is_empty() {
            queue.write_buffer(&self.groups.buffer, 0, bytemuck::cast_slice(&groups));
        }
        if grew {
            self.bind_groups = None;
        }
        self.layout = Some(layout);
        true
    }

    /// The main view's groups' classes, and the shadow views', in the
    /// order their draws are in `args`.
    pub(super) fn classes(&self) -> (&[u32], &[u32]) {
        let layout = self.layout.as_ref().expect("prepared");
        (&layout.main.classes, &layout.shadow.classes)
    }

    /// The groups of a view (`spec`) that may draw anything, by their
    /// index among its kind's: the rest are left out of its pass. A view
    /// unchanged since the last frame keeps its answer.
    pub(super) fn groups_to_draw(&mut self, spec: &ViewSpec) -> Vec<u32> {
        let layout = self.layout.as_ref().expect("prepared");
        let kind = match spec.shadow {
            None => &layout.main,
            Some(_) => &layout.shadow,
        };
        let planes = frustum_planes(spec.view_proj);
        let test = |min: Vec3, max: Vec3| {
            let (center, extents) = ((min + max) * 0.5, (max - min) * 0.5);
            let sphere = (center, extents.length());
            crate::batch::box_in_frustum(&planes, center, extents)
                && spec.cone.is_none_or(|c| c.reaches(sphere))
                && spec.receivers.is_none_or(|r| r.reached_by(sphere))
        };
        kind.bounds
            .iter()
            .enumerate()
            .filter(|(_, b)| b.may_draw(&test, spec.eye))
            .map(|(g, _)| g as u32)
            .collect()
    }

    /// Lays out this frame's views: `specs`, the main view (if any)
    /// first. Returns each view's first indirect draw, by index into
    /// `args` (`DrawIndexedIndirectArgs`).
    pub(super) fn prepare_views(
        &mut self,
        device: &wgpu::Device,
        queue: &GpuQueue,
        specs: &[ViewSpec],
    ) -> Option<Vec<u32>> {
        let layout = self.layout.as_ref().expect("prepared");
        // Every view's slots, args and spans fit one binding each, and a
        // word indexes them; or the frame is culled on the CPU.
        let limit = self.instances.limit;
        let shadows = specs.iter().filter(|s| s.shadow.is_some()).count() as u64;
        let mains = specs.len() as u64 - shadows;
        let all_slots =
            mains * u64::from(layout.main.slots()) + shadows * u64::from(layout.shadow.slots());
        let all_groups =
            mains * layout.main.groups.len() as u64 + shadows * layout.shadow.groups.len() as u64;
        let spans = u64::from(layout.spans.div_ceil(32).max(1)) * specs.len() as u64 * 4;
        // The scan holds the flags and each level's sums, under 1.002 of
        // the slots, plus a word a level.
        if all_slots * 4 + all_slots / 256 + 64 > limit
            || all_slots >= u64::from(u32::MAX) / 2
            || all_groups * 20 > limit
            || spans > limit
        {
            return None;
        }
        let (main_slots, shadow_slots) = (layout.main.slots(), layout.shadow.slots());
        let (main_groups, shadow_groups) = (
            layout.main.groups.len() as u32,
            layout.shadow.groups.len() as u32,
        );
        let span_words = layout.spans.div_ceil(32).max(1);
        let mut views = Vec::with_capacity(specs.len());
        let mut firsts = Vec::with_capacity(specs.len());
        let (mut slot_base, mut args_base) = (0u32, 0u32);
        for (v, spec) in specs.iter().enumerate() {
            let shadow = spec.shadow.is_some();
            let (slots, groups, layout_base, group_base) = match shadow {
                false => (main_slots, main_groups, 0, 0),
                true => (shadow_slots, shadow_groups, main_slots, main_groups),
            };
            let planes = frustum_planes(spec.view_proj).map(|p| p.to_array());
            let (region, sweep) = match spec.receivers {
                Some(r) => (
                    r.planes.map(|p| p.to_array()),
                    r.sweep.extend(1.0).to_array(),
                ),
                None => ([[0.0; 4]; 6], [0.0; 4]),
            };
            let (cone_apex, cone_axis) = match &spec.cone {
                Some(c) => (
                    c.apex.extend(c.outer).to_array(),
                    c.axis.extend(1.0).to_array(),
                ),
                None => ([0.0; 4], [0.0; 4]),
            };
            let point = spec.eye.points.first().copied().unwrap_or(Vec3::ZERO);
            debug_assert!(spec.eye.points.len() <= 1, "one eye point a view");
            let (mode, layer) = match spec.shadow {
                None => (0, 0),
                Some((layer, mode)) => (mode.word(), layer_index(layer)),
            };
            views.push(CullView {
                planes,
                region,
                sweep,
                cone_apex,
                cone_axis,
                eye: point.extend(spec.eye.scale).to_array(),
                lod: [
                    spec.eye.limit.min(f32::MAX),
                    f32::from(u8::from(spec.eye.fade)),
                    0.0,
                    0.0,
                ],
                kind: u32::from(shadow),
                slot_base,
                layout_base,
                slots,
                stats_base: (v * STAT_WORDS) as u32,
                span_base: v as u32 * span_words,
                group_base,
                args_base,
                group_count: groups,
                mode,
                layer,
                candidates: layout.instances.len() as u32,
                view_count: specs.len() as u32,
                _pad: [0; 3],
            });
            firsts.push(args_base);
            slot_base += slots;
            args_base += groups;
        }
        let slots = slot_base;
        // The scan's levels: the flags and one more word (the total), then
        // each level's block sums, until one block holds them.
        let mut levels = Vec::new();
        let (mut offset, mut len) = (0u32, slots + 1);
        loop {
            let blocks = len.div_ceil(SCAN_BLOCK);
            let sums = offset + len;
            levels.push([offset, len, sums]);
            if blocks <= 1 {
                offset = sums + 1;
                break;
            }
            (offset, len) = (sums, blocks);
        }
        assert!(levels.len() <= MAX_LEVELS, "{slots} slots");
        let n = views.len();
        let mut grew = self.views.fit(device, (n * size_of::<CullView>()) as u64);
        grew |= self.scan.fit(device, u64::from(offset) * 4);
        grew |= self.entries.fit(device, u64::from(slots.max(1)) * 4);
        grew |= self.visible.fit(device, u64::from(slots.max(1)) * 4);
        grew |= self.stats.fit(device, (n * STAT_WORDS * 4) as u64);
        grew |= self.spans.fit(device, u64::from(span_words) * n as u64 * 4);
        grew |= self.args.fit(device, u64::from(args_base.max(1)) * 20);
        grew |= self.clear_args.fit(device, (n.max(1) * 16) as u64);
        self.stats_readback.fit(device, (n * STAT_WORDS * 4) as u64);
        if grew {
            self.bind_groups = None;
        }
        if !views.is_empty() {
            queue.write_buffer(&self.views.buffer, 0, bytemuck::cast_slice(&views));
        }
        let mut words = vec![0u8; LEVEL_STRIDE as usize * MAX_LEVELS];
        for (i, l) in levels.iter().enumerate() {
            let at = i * LEVEL_STRIDE as usize;
            words[at..at + 12].copy_from_slice(bytemuck::cast_slice(l));
        }
        queue.write_buffer(&self.levels, 0, &words);
        self.frame = Some(FrameViews {
            shadow: specs.iter().map(|s| s.shadow.is_some()).collect(),
            views,
            slots,
            span_words,
            max_groups: main_groups.max(shadow_groups),
            levels,
            scan_words: offset,
        });
        Some(firsts)
    }

    fn bind_groups(&mut self, device: &wgpu::Device) -> &BindGroups {
        if self.bind_groups.is_none() {
            fn group(
                device: &wgpu::Device,
                pipeline: &wgpu::ComputePipeline,
                label: &str,
                buffers: &[&wgpu::Buffer],
            ) -> wgpu::BindGroup {
                let entries: Vec<wgpu::BindGroupEntry> = buffers
                    .iter()
                    .enumerate()
                    .map(|(i, b)| wgpu::BindGroupEntry {
                        binding: i as u32,
                        resource: b.as_entire_binding(),
                    })
                    .collect();
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some(label),
                    layout: &pipeline.get_bind_group_layout(0),
                    entries: &entries,
                })
            }
            let scan_group = |pipeline: &wgpu::ComputePipeline, level: usize| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("weft-cull-scan"),
                    layout: &pipeline.get_bind_group_layout(0),
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.scan.buffer.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                buffer: &self.levels,
                                offset: level as u64 * LEVEL_STRIDE,
                                size: wgpu::BufferSize::new(16),
                            }),
                        },
                    ],
                })
            };
            fn b(g: &Grown) -> &wgpu::Buffer {
                &g.buffer
            }
            self.bind_groups = Some(BindGroups {
                cull: group(
                    device,
                    &self.cull,
                    "weft-cull",
                    &[
                        b(&self.instances),
                        b(&self.views),
                        b(&self.scan),
                        b(&self.entries),
                        b(&self.stats),
                        b(&self.spans),
                    ],
                ),
                scan: (0..MAX_LEVELS)
                    .map(|l| {
                        (
                            scan_group(&self.scan_block, l),
                            scan_group(&self.scan_add, l),
                        )
                    })
                    .collect(),
                compact: group(
                    device,
                    &self.compact,
                    "weft-cull-compact",
                    &[
                        b(&self.views),
                        b(&self.scan),
                        b(&self.entries),
                        b(&self.slot_starts),
                        b(&self.visible),
                    ],
                ),
                decide: device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("weft-cull-decide"),
                    layout: &self.decide.get_bind_group_layout(0),
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.views.buffer.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: self.stats.buffer.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 5,
                            resource: self.digests.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 6,
                            resource: self.clear_args.buffer.as_entire_binding(),
                        },
                    ],
                }),
                draw_args: group(
                    device,
                    &self.draw_args,
                    "weft-cull-args",
                    &[
                        b(&self.views),
                        b(&self.scan),
                        b(&self.groups),
                        b(&self.args),
                        b(&self.stats),
                    ],
                ),
            });
        }
        self.bind_groups.as_ref().unwrap()
    }

    /// Records the frame's culling (`prepare_views`'s views) into
    /// `encoder`, timed by `timestamps`, and, when `want_stats`, copies
    /// its counts out for `read_stats`.
    pub(super) fn encode(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        self.bind_groups(device);
        let frame = self.frame.as_ref().expect("views prepared");
        let layout = self.layout.as_ref().expect("prepared");
        let groups = self.bind_groups.as_ref().unwrap();
        let n = frame.views.len() as u32;
        encoder.clear_buffer(
            &self.stats.buffer,
            0,
            Some(u64::from(n) * STAT_WORDS as u64 * 4),
        );
        encoder.clear_buffer(
            &self.spans.buffer,
            0,
            Some(u64::from(frame.span_words) * u64::from(n) * 4),
        );
        // The flags' extra word, which the scan turns into the total.
        encoder.clear_buffer(&self.scan.buffer, u64::from(frame.slots) * 4, Some(4));
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("weft-cull"),
            timestamp_writes: timestamps,
        });
        if n > 0 {
            let candidates = layout.instances.len() as u32;
            let (x, y) = spread(candidates.div_ceil(WORKGROUP));
            pass.set_pipeline(&self.cull);
            pass.set_bind_group(0, &groups.cull, &[]);
            pass.dispatch_workgroups(x, y, n);
            for (i, l) in frame.levels.iter().enumerate() {
                let (x, y) = spread(l[1].div_ceil(SCAN_BLOCK));
                pass.set_pipeline(&self.scan_block);
                pass.set_bind_group(0, &groups.scan[i].0, &[]);
                pass.dispatch_workgroups(x, y, 1);
            }
            for (i, l) in frame.levels.iter().enumerate().rev().skip(1) {
                let (x, y) = spread(l[1].div_ceil(SCAN_BLOCK));
                pass.set_pipeline(&self.scan_add);
                pass.set_bind_group(0, &groups.scan[i].1, &[]);
                pass.dispatch_workgroups(x, y, 1);
            }
            let most = layout.main.slots().max(layout.shadow.slots());
            let (x, y) = spread(most.div_ceil(WORKGROUP));
            pass.set_pipeline(&self.compact);
            pass.set_bind_group(0, &groups.compact, &[]);
            pass.dispatch_workgroups(x, y, n);
            pass.set_pipeline(&self.decide);
            pass.set_bind_group(0, &groups.decide, &[]);
            pass.dispatch_workgroups(n.div_ceil(64), 1, 1);
            pass.set_pipeline(&self.draw_args);
            pass.set_bind_group(0, &groups.draw_args, &[]);
            pass.dispatch_workgroups(frame.max_groups.div_ceil(WORKGROUP).max(1), 1, n);
        }
        drop(pass);
        let _ = frame.scan_words;
        self.pending = None;
        if self.want_stats {
            let bytes = u64::from(n) * STAT_WORDS as u64 * 4;
            if bytes > 0 {
                encoder.copy_buffer_to_buffer(
                    &self.stats.buffer,
                    0,
                    &self.stats_readback.buffer,
                    0,
                    bytes,
                );
            }
            self.pending = Some(PendingStats {
                views: n as usize,
                main_candidates: layout.main_candidates,
                shadow_candidates: layout.shadow_candidates,
                shadow: frame.shadow.clone(),
            });
        }
    }

    /// The counts the last frame copied out (`want_stats`), waiting for
    /// the GPU: `None` when it copied none.
    /// Drops the stats of a frame culled on the GPU, for one culled on
    /// the CPU.
    pub(super) fn forget_stats(&mut self) {
        self.pending = None;
    }

    pub(super) fn read_stats(
        &mut self,
        device: &wgpu::Device,
    ) -> Result<Option<CulledStats>, crate::error::RenderError> {
        let Some(pending) = self.pending.take() else {
            return Ok(None);
        };
        let mut stats = CulledStats {
            main: PassStats::default(),
            shadow: PassStats::default(),
            shadow_drawn: Vec::new(),
        };
        if pending.views == 0 {
            return Ok(Some(stats));
        }
        let bytes = super::resources::map_readback(device, &self.stats_readback.buffer)?;
        let words: &[u32] = bytemuck::cast_slice(&bytes);
        for v in 0..pending.views {
            let w = &words[v * STAT_WORDS..(v + 1) * STAT_WORDS];
            let is_shadow = pending.shadow.get(v).copied().unwrap_or(false);
            // Extra non-shadow views (e.g. a PiP optic view at the end of specs)
            // are excluded from shadow stats and main stats remain the primary camera's.
            if !is_shadow && v > 0 {
                continue;
            }
            let (pass, candidates) = match !is_shadow {
                true => (&mut stats.main, pending.main_candidates),
                false => (&mut stats.shadow, pending.shadow_candidates),
            };
            pass.views += 1;
            pass.draws += w[STAT_DRAWS];
            pass.instances += w[STAT_INSTANCES];
            pass.culled += candidates - w[STAT_ENTITIES];
            for k in 0..=MAX_LOD_LEVELS {
                pass.levels[k] += w[STAT_LEVELS + k];
            }
            pass.faded += w[STAT_FADED];
            if is_shadow {
                stats.shadow_drawn.push(w[STAT_REDRAW] != 0);
            }
        }
        Ok(Some(stats))
    }
}

/// A shadow layer's place among the digests.
fn layer_index(layer: ShadowLayer) -> u32 {
    match layer {
        ShadowLayer::Cascade(i) => i as u32,
        ShadowLayer::Local(i) => (SHADOW_CASCADES + i) as u32,
    }
}

/// What a shadow view's culling covers, for testing what changed against
/// it: its frustum, a spot's cone and a cascade's receivers, without the
/// levels of detail (so conservative).
pub(super) struct LayerVolume<'a> {
    pub planes: [Vec4; 6],
    pub cone: Option<&'a SpotCone>,
    pub receivers: Option<&'a CascadeReceivers>,
}

impl LayerVolume<'_> {
    fn holds(&self, bounds: Option<&WorldBounds>) -> bool {
        bounds.is_none_or(|b| {
            b.in_frustum(&self.planes)
                && self.cone.is_none_or(|c| c.reaches(b.sphere))
                && self.receivers.is_none_or(|r| r.reached_by(b.sphere))
        })
    }
}

/// Which drawables changed since the last frame, and whether a shadow
/// layer's casters did: a layer's *dirt* goes up whenever a changed
/// drawable that casts a shadow, before or after, reaches its volume.
/// One that casts none (`MeshRef.casts_shadow = false`, or hidden) draws
/// nothing into any layer, so it changing (an animated character
/// without a shadow) dirties none.
#[derive(Default)]
pub(super) struct LayerWatch {
    /// The drawables' stamps and what they cast as last seen, and the
    /// structure.
    stamps: Vec<u64>,
    casters: Vec<Caster>,
    structure: u64,
    list: u64,
    /// Each layer's dirt.
    dirt: HashMap<ShadowLayer, u64>,
    /// The drawables changed this frame (`None`: every one).
    changed: Option<Vec<usize>>,
    /// What the drawables changed this frame cast before.
    old_casters: Vec<Caster>,
    /// Each layer's answer to "might it hold a swaying caster?", for the
    /// view (its view-projection and cone, in bits) and the list it was
    /// found for.
    sway: HashMap<ShadowLayer, (Vec<u32>, u64, bool)>,
}

/// What a drawable can draw into a shadow layer: nothing, or depth
/// within its bounds (`None`: anywhere, as it's never culled).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Caster {
    Nothing,
    Within(Option<WorldBounds>),
}

impl Caster {
    fn reaches(&self, volume: &LayerVolume) -> bool {
        match self {
            Self::Nothing => false,
            Self::Within(bounds) => volume.holds(bounds.as_ref()),
        }
    }
}

impl LayerWatch {
    /// Finds what changed since the last frame (`stamps`, `structure` and
    /// `list` are the drawable cache's, `bounds` and `shadow_class` the
    /// tables').
    pub(super) fn update(
        &mut self,
        stamps: &[u64],
        structure: u64,
        list: u64,
        (bounds, shadow_class): (&[Option<WorldBounds>], &[Option<u32>]),
    ) {
        if self.list == list {
            self.changed = Some(Vec::new());
            self.old_casters.clear();
            return;
        }
        self.changed = match self.structure == structure && self.stamps.len() == stamps.len() {
            true => Some(
                (0..stamps.len())
                    .filter(|&i| self.stamps[i] != stamps[i])
                    .collect(),
            ),
            false => None,
        };
        self.structure = structure;
        self.list = list;
        let casters = bounds
            .iter()
            .zip(shadow_class)
            .map(|(&b, class)| match class {
                Some(_) => Caster::Within(b),
                None => Caster::Nothing,
            })
            .collect();
        let old = std::mem::replace(&mut self.casters, casters);
        self.stamps = stamps.to_vec();
        self.old_casters = match &self.changed {
            Some(changed) => changed
                .iter()
                .map(|&i| old.get(i).copied().unwrap_or(Caster::Nothing))
                .collect(),
            None => Vec::new(),
        };
    }

    /// `layer`'s dirt after this frame's changes: up by one when any
    /// drawable that changed cast into `volume` before or does after.
    pub(super) fn dirt(&mut self, layer: ShadowLayer, volume: &LayerVolume) -> u64 {
        let touched = match &self.changed {
            None => true,
            Some(changed) => changed
                .iter()
                .zip(&self.old_casters)
                .any(|(&i, old)| old.reaches(volume) || self.casters[i].reaches(volume)),
        };
        let dirt = self.dirt.entry(layer).or_insert(0);
        *dirt += u64::from(touched);
        *dirt
    }

    /// Whether `layer`'s view (`view_words`: its view-projection and cone,
    /// in bits) might draw a caster that sways (ADR-0082): one whose
    /// bounds reach its frustum and cone. Found again only when the view
    /// or the drawables change.
    pub(super) fn may_sway(
        &mut self,
        layer: ShadowLayer,
        view_words: &[u32],
        volume: &LayerVolume,
        tables: &FrameTables,
    ) -> bool {
        if let Some((words, list, sways)) = self.sway.get(&layer) {
            if words == view_words && *list == self.list {
                return *sways;
            }
        }
        let volume = LayerVolume {
            receivers: None,
            ..*volume
        };
        let sways = tables.shadow_class.iter().enumerate().any(|(i, class)| {
            class.is_some_and(|c| tables.shadow_sway[c as usize])
                && volume.holds(tables.bounds[i].as_ref())
        });
        self.sway
            .insert(layer, (view_words.to_vec(), self.list, sways));
        sways
    }
}
