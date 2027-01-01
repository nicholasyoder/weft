//! Liquid in three dimensions (ADR-0117): boxes of position-based MPM
//! stepped by liquid_sim.wgsl. One is the foot of live water's fall, which
//! what leaves the lip falls into and which the lake runs on from; a
//! `LiquidBox` is one by itself, of any fluid. liquid_draw.rs draws them.

use engine_core::{FluidProfile, LiquidBox, Transform};
use glam::{IVec3, Quat, Vec2, Vec3, Vec3Swizzles};

use super::extract::ExtractedScene;
use super::steps::{groups, read_floats, uniform_binding, uniforms, Recorded};
use super::timing::{GpuTimer, Mark};
use super::GpuQueue;
use crate::error::RenderError;

/// Ticks a second.
const RATE: f32 = 60.0;
/// Particles a full cell.
const FILL: f32 = 4.0;
/// A box by itself is filled more finely.
const BOX_FILL: f32 = 8.0;
/// Parcels there's room for: the fall's, and after them the drops a stream
/// throws off stones (`FALLS`, `LIPPED`, `STRIKES` and `DROPS` in
/// liquid_sim.wgsl).
const FALLS: u32 = 131_072;
const PARCELS: u32 = FALLS + 65_536;
/// The most that leave a fall's lips in a tick.
const LIPPED: u32 = 1248;
/// Times a tick the stream can strike something, and how many of those throw
/// up drops, `DROPS` each.
const STRUCK: u32 = 1024;
const CHOSEN: u32 = 160;
const DROPS: u32 = 8;
/// The most of both that can set off in a tick.
const SET_OFF: u32 = LIPPED + CHOSEN * DROPS;
// The oldest is written over when they've gone round, so that has to take
// longer than the fall does (81 ticks at the lake), or it ends in the air.
const _: () = assert!(FALLS / LIPPED >= 100);
/// How much each is, m³.
const PARCEL: f32 = 2.44e-5;
/// Bytes of where the stream struck something in a tick.
const STRIKES: u64 = 4 + STRUCK as u64 * 24 + CHOSEN as u64 * 4;
/// Ticks between sorts.
const SORT_EVERY: i64 = 4;
/// The most lips a fall has.
pub(super) const MAX_LIPS: usize = 192;

/// `Liquid` of liquid_sim.wgsl.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct LiquidUniform {
    n: [i32; 4],
    low: [f32; 4],
    step: [f32; 4],
    fluid: [f32; 4],
    more: [i32; 4],
    fall: [f32; 4],
    pour: [f32; 4],
    way: [f32; 4],
    feel: [f32; 4],
}

const PARTICLE: u64 = 80;

/// Bytes into the counts of the four that draw the particles, past every
/// lip's (liquid_sim.wgsl's `DRAWN`).
pub(super) const DRAWN: u64 = (MAX_LIPS as u64 + 12) * 4;

fn layout_entry(binding: u32, ty: wgpu::BufferBindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: binding == 0,
            min_binding_size: None,
        },
        count: None,
    }
}

/// The steps of liquid_sim.wgsl and liquid_sort.wgsl, in the order `STEPS`
/// names them.
pub(super) struct LiquidPipelines {
    layout: wgpu::BindGroupLayout,
    sort_layout: wgpu::BindGroupLayout,
    steps: Vec<wgpu::ComputePipeline>,
    sorts: Vec<wgpu::ComputePipeline>,
}

#[derive(Clone, Copy)]
enum Step {
    Begin,
    Choose,
    Lips,
    Emit,
    Fall,
    Trade,
    Note,
    Pour,
    Clear,
    P2g,
    Solve,
    G2p,
    G2pLast,
    P2gPlain,
    SolvePlain,
    G2pPlain,
    Struck,
    EmptyColumns,
    CountColumns,
    Columns,
    Wipe,
    Fill,
}

const STEPS: [&str; 22] = [
    "begin",
    "choose",
    "lips",
    "emit",
    "fall",
    "trade",
    "note",
    "pour",
    "clear",
    "p2g",
    "solve",
    "g2p",
    "g2p_last",
    "p2g_plain",
    "solve_plain",
    "g2p_plain",
    "struck",
    "empty_columns",
    "count_columns",
    "columns",
    "wipe",
    "fill",
];
const SORTS: [&str; 5] = ["clear", "count", "blocks", "total", "place"];

impl LiquidPipelines {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let storage = |read_only| wgpu::BufferBindingType::Storage { read_only };
        let make = |source: &str, read_only: &[u32], count: u32, entries: &[&str]| {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("weft-liquid-shader"),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            });
            let bindings: Vec<_> = (0..=count)
                .map(|b| match b {
                    0 => layout_entry(0, wgpu::BufferBindingType::Uniform),
                    b => layout_entry(b, storage(read_only.contains(&b))),
                })
                .collect();
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("weft-liquid-layout"),
                entries: &bindings,
            });
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-liquid-pipeline-layout"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
            let pipelines = entries
                .iter()
                .map(|entry| {
                    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                        label: Some("weft-liquid-pipeline"),
                        layout: Some(&pipeline_layout),
                        module: &module,
                        entry_point: Some(entry),
                        compilation_options: Default::default(),
                        cache: None,
                    })
                })
                .collect::<Vec<_>>();
            (layout, pipelines)
        };
        let (layout, steps) = make(include_str!("../liquid_sim.wgsl"), &[4], 8, &STEPS);
        let (sort_layout, sorts) = make(include_str!("../liquid_sort.wgsl"), &[1], 4, &SORTS);
        Self {
            layout,
            sort_layout,
            steps,
            sorts,
        }
    }
}

/// What a solver holds that a tick changes.
struct Kept(Vec<wgpu::Buffer>);

/// What draws a liquid: its buffers and where it is.
#[derive(Clone)]
pub(super) struct LiquidView {
    pub(super) parts: wgpu::Buffer,
    pub(super) parcels: wgpu::Buffer,
    pub(super) ctl: wgpu::Buffer,
    pub(super) ex: wgpu::Buffer,
    pub(super) n: IVec3,
    pub(super) low: Vec3,
    pub(super) cell: f32,
    /// Metres between particles at rest.
    pub(super) spacing: f32,
    /// Parcels of a fall there may be, and those and drops off stones.
    pub(super) falling: u32,
    pub(super) parceled: u32,
    /// Whether it's a fall's foot, and its box is in use.
    pub(super) mode: i32,
    /// Whether what's left of it lies as a film.
    pub(super) films: bool,
    /// How high what it holds may reach.
    pub(super) top: f32,
}

/// A box of liquid on the GPU.
pub(super) struct Solver {
    uniform: LiquidUniform,
    substeps: u32,
    iterations: u32,
    parts: [wgpu::Buffer; 2],
    /// Which of them holds the latest.
    side: usize,
    groups: [wgpu::BindGroup; 2],
    sort_groups: [wgpu::BindGroup; 2],
    ctl: wgpu::Buffer,
    parcels: wgpu::Buffer,
    pub(super) ex: wgpu::Buffer,
    pub(super) hits: wgpu::Buffer,
    cells: u32,
    kept: Option<Kept>,
}

/// What a solver is made from.
struct Shape {
    n: IVec3,
    low: Vec3,
    cell: f32,
    fill: f32,
    capacity: u32,
    parcels: u32,
    /// Nodes up that `solids` has, and its nodes.
    tall: i32,
    solids: Vec<u32>,
    /// x, z and the way out.
    lips: Vec<[f32; 4]>,
    floor: f32,
    substeps: u32,
    iterations: u32,
    /// Liquid_sim.wgsl's `fluid`, but for the particles a cell.
    shear: f32,
    stiff: f32,
    /// Its `feel`.
    keeps: f32,
    slip: f32,
    films: bool,
}

impl Solver {
    fn new(
        (device, queue): (&wgpu::Device, &GpuQueue),
        p: &LiquidPipelines,
        uniforms: &wgpu::Buffer,
        shape: Shape,
    ) -> Self {
        let n = shape.n;
        let cells = (n.x * n.y * n.z) as u32;
        let columns = (n.x * n.z) as u64;
        let lips = shape.lips.len() as u64;
        let buffer = |label, size: u64| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_DST
                    | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            })
        };
        let parts = [(); 2].map(|()| {
            buffer(
                "weft-liquid-particles",
                u64::from(shape.capacity) * PARTICLE,
            )
        });
        let grid = buffer("weft-liquid-grid", u64::from(cells) * 16);
        let vel = buffer("weft-liquid-velocities", u64::from(cells) * 16);
        let solids = buffer("weft-liquid-solids", shape.solids.len() as u64 * 4);
        queue.write_buffer(&solids, 0, bytemuck::cast_slice(&shape.solids));
        let ctl = buffer("weft-liquid-counts", (16 + MAX_LIPS as u64) * 4);
        let parcels = buffer("weft-liquid-parcels", u64::from(shape.parcels.max(1)) * 32);
        let ex = buffer("weft-liquid-columns", (2 * columns + 2 * lips.max(1)) * 16);
        if lips > 0 {
            queue.write_buffer(&ex, 2 * columns * 16, bytemuck::cast_slice(&shape.lips));
        }
        let hits = buffer("weft-liquid-hits", columns * 9 * 4 + STRIKES);
        let sorted = buffer(
            "weft-liquid-cells",
            u64::from(cells + cells.div_ceil(256)) * 4,
        );
        let bind = |layout, rest: &[&wgpu::Buffer]| {
            let mut entries = vec![uniform_binding(
                uniforms,
                std::mem::size_of::<LiquidUniform>(),
            )];
            entries.extend(rest.iter().enumerate().map(|(i, b)| wgpu::BindGroupEntry {
                binding: i as u32 + 1,
                resource: b.as_entire_binding(),
            }));
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("weft-liquid-bind-group"),
                layout,
                entries: &entries,
            })
        };
        let dt = 1.0 / RATE / shape.substeps as f32;
        let uniform = LiquidUniform {
            n: [n.x, n.y, n.z, shape.capacity as i32],
            low: shape.low.extend(shape.cell).to_array(),
            step: [9.81 * dt * dt / shape.cell, dt, 1.0 / RATE, 0.0],
            fluid: [shape.shear, shape.stiff, 1.5, shape.fill],
            more: [0, lips as i32, 0, shape.parcels as i32],
            fall: [
                PARCEL,
                shape.cell.powi(3) / shape.fill / PARCEL,
                shape.tall as f32,
                shape.floor,
            ],
            pour: [0.0; 4],
            way: [0.0; 4],
            feel: [
                shape.keeps,
                shape.slip,
                f32::from(u8::from(shape.films)),
                0.0,
            ],
        };
        Self {
            groups: [0, 1].map(|i| {
                let rest = [&parts[i], &grid, &vel, &solids, &ctl, &parcels, &ex, &hits];
                bind(&p.layout, &rest)
            }),
            sort_groups: [0, 1]
                .map(|i| bind(&p.sort_layout, &[&parts[i], &parts[1 - i], &sorted, &ctl])),
            uniform,
            substeps: shape.substeps,
            iterations: shape.iterations,
            parts,
            side: 0,
            ctl,
            parcels,
            ex,
            hits,
            cells,
            kept: None,
        }
    }

    fn run(&self, p: &LiquidPipelines, out: &mut Recorded, slot: u32, step: Step, size: [u32; 3]) {
        let pipeline = &p.steps[step as usize];
        let group = &self.groups[self.side];
        out.run(Mark::Liquid, pipeline, group, slot, None, size);
    }

    fn sort(&mut self, p: &LiquidPipelines, out: &mut Recorded, slot: u32) {
        let blocks = self.cells.div_ceil(256);
        let all = groups(self.uniform.n[3] as u32, 64);
        let sizes = [
            groups(self.cells + blocks, 256),
            all,
            [blocks, 1, 1],
            [1, 1, 1],
            all,
        ];
        for (pipeline, size) in p.sorts.iter().zip(sizes) {
            let group = &self.sort_groups[self.side];
            out.run(Mark::LiquidSort, pipeline, group, slot, None, size);
        }
        self.side = 1 - self.side;
    }

    /// Every particle, a tick on.
    fn substeps(&self, p: &LiquidPipelines, out: &mut Recorded, slot: u32) {
        let [x, y, z, most] = self.uniform.n.map(|v| v as u32);
        let all = groups(most, 64);
        for _ in 0..self.substeps {
            if self.uniform.feel[0] > 0.0 {
                self.run(p, out, slot, Step::Clear, groups(self.cells * 4, 256));
                self.run(p, out, slot, Step::P2gPlain, all);
                let size = [x.div_ceil(4), y.div_ceil(4), z.div_ceil(4)];
                self.run(p, out, slot, Step::SolvePlain, size);
                self.run(p, out, slot, Step::G2pPlain, all);
            }
            for i in 1..=self.iterations {
                self.run(p, out, slot, Step::Clear, groups(self.cells * 4, 256));
                self.run(p, out, slot, Step::P2g, all);
                let size = [x.div_ceil(4), y.div_ceil(4), z.div_ceil(4)];
                self.run(p, out, slot, Step::Solve, size);
                let last = i == self.iterations;
                let gather = if last { Step::G2pLast } else { Step::G2p };
                self.run(p, out, slot, gather, all);
            }
        }
    }

    fn time(&mut self, tick: i64) {
        self.uniform.more[0] = tick.rem_euclid(1 << 24) as i32;
        self.uniform.step[3] = (tick.rem_euclid(1 << 18) as f64 / f64::from(RATE)) as f32;
    }

    /// Copies what it holds to where it's kept, or back.
    pub(super) fn keep(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        back: bool,
    ) {
        let now = [
            &self.parts[self.side],
            &self.ctl,
            &self.parcels,
            &self.ex,
            &self.hits,
        ];
        let like = |b: &&wgpu::Buffer| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("weft-liquid-kept"),
                size: b.size(),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            })
        };
        let kept = self
            .kept
            .get_or_insert_with(|| Kept(now.iter().map(like).collect()));
        for (now, kept) in now.into_iter().zip(&kept.0) {
            let (from, to) = if back { (kept, now) } else { (now, kept) };
            encoder.copy_buffer_to_buffer(from, 0, to, 0, now.size());
        }
    }

    pub(super) fn view(&self) -> LiquidView {
        let u = &self.uniform;
        let n = IVec3::from_slice(&u.n);
        let low = Vec3::from_slice(&u.low);
        LiquidView {
            parts: self.parts[self.side].clone(),
            parcels: self.parcels.clone(),
            ctl: self.ctl.clone(),
            ex: self.ex.clone(),
            n,
            low,
            cell: u.low[3],
            spacing: u.low[3] / u.fluid[3].cbrt(),
            falling: (u.more[3] as u32).min(FALLS),
            parceled: u.more[3] as u32,
            mode: u.more[2],
            films: u.feel[2] > 0.0,
            top: low.y + u.fall[2].max(u.n[1] as f32) * u.low[3],
        }
    }
}

// --- What's solid ------------------------------------------------------------

/// The most of `values` over each cell of an `n.x` by `n.y` grid, of the
/// triangles of `points`, each `(place in cells, value)`.
pub(super) fn raster(
    grid: &mut [f32],
    n: [usize; 2],
    triangle: [(Vec2, f32); 3],
    keep: impl Fn(f32, f32) -> bool,
) {
    let [(a, va), (b, vb), (c, vc)] = triangle;
    let area = (b - a).perp_dot(c - a);
    if area.abs() < 1e-9 {
        return;
    }
    let most = Vec2::new(n[0] as f32 - 1.0, n[1] as f32 - 1.0);
    let from = a.min(b).min(c).ceil().max(Vec2::ZERO);
    let to = a.max(b).max(c).floor().min(most);
    for y in from.y as i64..=to.y as i64 {
        for x in from.x as i64..=to.x as i64 {
            let p = Vec2::new(x as f32, y as f32);
            let v = (p - a).perp_dot(c - a) / area;
            let w = (b - a).perp_dot(p - a) / area;
            if v >= 0.0 && w >= 0.0 && v + w <= 1.0 {
                let i = y as usize * n[0] + x as usize;
                let value = va + (vb - va) * v + (vc - va) * w;
                if keep(grid[i], value) {
                    grid[i] = grid[i].max(value);
                }
            }
        }
    }
}

/// liquid_sim.wgsl's `solids` from how solid each node is, 0 to 1.
fn solid_field(mut full: Vec<f32>, n: IVec3) -> Vec<u32> {
    let [nx, ny, nz] = n.to_array().map(|v| v as usize);
    let at = |x: usize, y: usize, z: usize| (z * ny + y) * nx + x;
    // Blurred, its slope is the way out.
    for _ in 0..2 {
        for axis in 0..3 {
            let before = full.clone();
            for z in 0..nz {
                for y in 0..ny {
                    for x in 0..nx {
                        let step = |by: i64| {
                            let mut c = [x as i64, y as i64, z as i64];
                            let most = [nx, ny, nz][axis] as i64 - 1;
                            c[axis] = (c[axis] + by).clamp(0, most);
                            before[at(c[0] as usize, c[1] as usize, c[2] as usize)]
                        };
                        full[at(x, y, z)] = (step(-1) + step(0) + step(1)) / 3.0;
                    }
                }
            }
        }
    }
    let mut out = Vec::with_capacity(full.len());
    for z in 0..nz {
        for y in 0..ny {
            for x in 0..nx {
                let f = |x: usize, y: usize, z: usize| full[at(x, y, z)];
                let slope = Vec3::new(
                    f(x.saturating_sub(1), y, z) - f((x + 1).min(nx - 1), y, z),
                    f(x, y.saturating_sub(1), z) - f(x, (y + 1).min(ny - 1), z),
                    f(x, y, z.saturating_sub(1)) - f(x, y, (z + 1).min(nz - 1)),
                );
                let way = slope.normalize_or(Vec3::Y);
                let out_by = (0.5 - f(x, y, z)) * 1.5;
                let byte = |v: f32| u32::from(((v.clamp(-1.0, 1.0) * 127.0).round() as i8) as u8);
                out.push(
                    byte(way.x)
                        | byte(way.y) << 8
                        | byte(way.z) << 16
                        | byte(out_by.clamp(-1.0, 1.0)) << 24,
                );
            }
        }
    }
    out
}

// --- The foot of a fall ------------------------------------------------------

/// What the foot of a fall is made from, in the world.
pub(super) struct FootShape<'a> {
    /// Where the stream's last fall begins, and the way it goes on.
    pub(super) lip: Vec3,
    pub(super) way: Vec2,
    pub(super) level: f32,
    /// The bed in cells of 12.5 cm from `low`, `n` on a side, cliffs'
    /// faces `cliff` higher.
    pub(super) bed: &'a [f32],
    pub(super) bed_low: Vec2,
    pub(super) bed_n: usize,
    pub(super) cliff: f32,
    /// Everything solid's triangles.
    pub(super) triangles: &'a [[Vec3; 3]],
}

/// `Foot` of river_sim.wgsl.
#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct FootUniform {
    low: [f32; 4],
    n: [i32; 4],
}

/// Metres a cell of the foot's box.
const FOOT_CELL: f32 = 0.125;
/// How deep under the lake's surface its floor is, at most.
pub(super) const FOOT_DEEP: f32 = 1.1;

/// The box at the foot of live water's fall, and what falls into it.
pub(super) struct Foot {
    pub(super) solver: Solver,
    /// Whether the box is in use, or what falls lands on the lake.
    boxed: bool,
    /// Whether it may be.
    may: bool,
    started: bool,
}

impl Foot {
    /// `may`: whether it has a box at all. `None` with no lip found.
    pub(super) fn new(
        gpu: (&wgpu::Device, &GpuQueue),
        p: &LiquidPipelines,
        uniforms: &wgpu::Buffer,
        shape: &FootShape,
        may: bool,
    ) -> Option<Self> {
        let cell = FOOT_CELL;
        let bed = |p: Vec2| {
            let q = ((p - shape.bed_low) / cell).floor().max(Vec2::ZERO);
            let most = shape.bed_n - 1;
            let h = shape.bed[(q.y as usize).min(most) * shape.bed_n + (q.x as usize).min(most)];
            match h > shape.cliff * 0.5 {
                true => (h - shape.cliff, true),
                false => (h, false),
            }
        };
        // The faces the stream's water leaves the grid by.
        let mut lips = Vec::new();
        let middle = ((shape.lip.xz() - shape.bed_low) / cell).floor();
        for z in -28..=28 {
            for x in -28..=28 {
                let c = middle + Vec2::new(x as f32, z as f32);
                let at = shape.bed_low + (c + 0.5) * cell;
                let (ground, face) = bed(at);
                if face || ground > shape.lip.y + 0.25 || ground < shape.lip.y - 1.6 {
                    continue;
                }
                for way in [Vec2::X, Vec2::NEG_X, Vec2::Y, Vec2::NEG_Y] {
                    if bed(at + way * cell).1 && way.dot(shape.way) > -0.3 {
                        let edge = at + way * (cell * 0.5);
                        lips.push([edge.x, edge.y, way.x, way.y]);
                    }
                }
            }
        }
        lips.truncate(MAX_LIPS);
        if lips.is_empty() {
            return None;
        }
        // From a little behind the lip to well out into the pool.
        let n = IVec3::new(64, 24, 56);
        let out = shape.lip.xz() + shape.way * (n.z as f32 * 0.5 * cell - 0.6);
        let low = Vec3::new(
            out.x - n.x as f32 * 0.5 * cell,
            shape.level - FOOT_DEEP - 3.0 * cell,
            out.y - n.z as f32 * 0.5 * cell,
        );
        // On the coarsest grid's cells, so columns lie alike in all.
        let low = Vec3::new(
            (low.x / 0.5).round() * 0.5,
            low.y,
            (low.z / 0.5).round() * 0.5,
        );
        let tall = ((shape.lip.y + 1.2 - low.y) / cell).ceil() as i32;
        let [nx, ny, nz] = [n.x as usize, tall as usize, n.z as usize];
        // The top of what's solid over each column, and how far out along
        // the fall's way the cliff reaches at each height.
        let side = shape.way.perp();
        let across_n = nx + nz;
        let origin = shape.lip.xz() - side * (across_n as f32 * 0.5 * cell);
        let mut top = vec![f32::MIN; nx * nz];
        let mut face = vec![f32::MIN; across_n * ny];
        for t in shape.triangles {
            let over = t.map(|p| ((p.xz() - low.xz()) / cell, p.y));
            raster(&mut top, [nx, nz], over, |_, _| true);
            let front = t.map(|p| {
                let off = p.xz() - origin;
                let place = Vec2::new(off.dot(side), p.y - low.y) / cell;
                (place, off.dot(shape.way))
            });
            // What stands out in the pool is its bed, not its wall.
            raster(&mut face, [across_n, ny], front, |_, along| along < 1.9);
        }
        let mut full = vec![0.0f32; nx * ny * nz];
        for z in 0..nz {
            for x in 0..nx {
                let at = low.xz() + Vec2::new(x as f32, z as f32) * cell;
                let ground = bed(at).0;
                let over = top[z * nx + x].max(ground);
                let off = at - origin;
                let across = (off.dot(side) / cell)
                    .round()
                    .clamp(0.0, across_n as f32 - 1.0);
                for y in 0..ny {
                    let h = low.y + y as f32 * cell;
                    let share = |by: f32| (by / cell + 0.5).clamp(0.0, 1.0);
                    let behind = share(face[y * across_n + across as usize] - off.dot(shape.way));
                    full[(z * ny + y) * nx + x] =
                        share(ground - h).max(share(over - h).min(behind));
                }
            }
        }
        let solver = Solver::new(
            gpu,
            p,
            uniforms,
            Shape {
                n,
                low,
                cell,
                fill: FILL,
                capacity: 131_072,
                parcels: PARCELS,
                tall,
                solids: solid_field(full, IVec3::new(n.x, tall, n.z)),
                lips,
                floor: shape.level - FOOT_DEEP,
                substeps: 2,
                iterations: 1,
                shear: 0.002,
                stiff: 0.0,
                keeps: 0.97,
                slip: 0.995,
                films: false,
            },
        );
        Some(Self {
            solver,
            boxed: false,
            may,
            started: false,
        })
    }

    pub(super) fn uniform(&self) -> FootUniform {
        let u = &self.solver.uniform;
        FootUniform {
            low: u.low,
            n: [u.n[0], u.n[2], u.more[1], u.more[2]],
        }
    }

    /// Groups river_sim.wgsl's `gather` and `gather_lips` take.
    pub(super) fn gathers(&self) -> [[u32; 3]; 2] {
        let u = &self.solver.uniform;
        [
            [(u.n[0] as u32).div_ceil(8), (u.n[2] as u32).div_ceil(8), 1],
            [(u.more[1] as u32).div_ceil(64), 1, 1],
        ]
    }

    /// Whether the box is in use with the camera at `eye`, which decides
    /// what the next tick does. `all` starts it over.
    pub(super) fn watch(&mut self, eye: Vec3, all: bool) {
        if all {
            self.started = false;
        }
        let u = &self.solver.uniform;
        let middle = Vec3::from_slice(&u.low)
            + Vec3::new(u.n[0] as f32, u.n[1] as f32, u.n[2] as f32) * (u.low[3] * 0.5);
        let far = eye.distance(middle);
        let was = self.boxed && !all;
        self.boxed = self.may && far < if was { 46.0 } else { 40.0 };
        self.solver.uniform.more[2] = if self.boxed { 2 } else { 1 };
        if self.boxed && !was {
            self.started = false;
        }
    }

    /// Records a tick of it, after what the lake has was gathered.
    pub(super) fn tick(&mut self, p: &LiquidPipelines, tick: i64, out: &mut Recorded) {
        let s = &mut self.solver;
        s.time(tick);
        let slot = out.uniform(&s.uniform);
        let [nx, _, nz, most] = s.uniform.n.map(|v| v as u32);
        let columns = nx * nz;
        let square = [nx.div_ceil(8), nz.div_ceil(8), 1];
        if !std::mem::replace(&mut self.started, true) {
            let all = groups(PARCELS.max(columns), 64);
            s.run(p, out, slot, Step::Wipe, all);
            if self.boxed {
                s.run(p, out, slot, Step::Fill, square);
                s.run(p, out, slot, Step::Note, [1, 1, 1]);
            }
        }
        s.run(p, out, slot, Step::Begin, groups(columns * 4, 64));
        s.run(p, out, slot, Step::Choose, groups(STRUCK, 64));
        s.run(p, out, slot, Step::Lips, [1, 1, 1]);
        s.run(p, out, slot, Step::Emit, groups(SET_OFF, 64));
        s.run(p, out, slot, Step::Struck, [1, 1, 1]);
        s.run(p, out, slot, Step::Fall, groups(PARCELS, 64));
        if !self.boxed {
            return;
        }
        s.run(p, out, slot, Step::Trade, square);
        s.run(p, out, slot, Step::Note, [1, 1, 1]);
        if tick.rem_euclid(SORT_EVERY) == 0 {
            s.sort(p, out, slot);
        }
        s.substeps(p, out, slot);
        s.run(p, out, slot, Step::EmptyColumns, groups(columns * 5, 64));
        s.run(p, out, slot, Step::CountColumns, groups(most, 64));
        s.run(p, out, slot, Step::Columns, square);
    }
}

// --- Boxes by themselves -----------------------------------------------------

pub(super) struct ExtractedBox {
    pub(super) it: LiquidBox,
    pub(super) low: Vec3,
    pub(super) fluid: FluidProfile,
}

impl ExtractedBox {
    pub(super) fn center(&self) -> Vec3 {
        self.low + Vec3::from(self.it.size) * 0.5
    }
}

/// The most boxes a scene has: each holds tens of megabytes.
const MAX_BOXES: usize = 16;

/// The scene's boxes of liquid, by entity.
pub(super) fn extract(
    world: &hecs::World,
    fluids: &engine_core::Fluids,
) -> Result<Vec<ExtractedBox>, RenderError> {
    let mut found: Vec<_> = world
        .query::<(&LiquidBox, &Transform)>()
        .iter()
        .map(|(e, (b, t))| (e, b.clone(), *t))
        .collect();
    found.sort_by_key(|(e, ..)| e.to_bits());
    let invalid = |entity: hecs::Entity, reason| RenderError::InvalidLiquidBox {
        entity: format!("{entity:?}"),
        reason,
    };
    if let Some((entity, ..)) = found.get(MAX_BOXES) {
        return Err(invalid(*entity, format!("a scene has at most {MAX_BOXES}")));
    }
    found
        .into_iter()
        .map(|(entity, it, at)| {
            it.validate().map_err(|reason| invalid(entity, reason))?;
            let turned = !at.rotation.abs_diff_eq(Quat::IDENTITY, 1e-4);
            if turned || !at.position.is_finite() || at.scale != Vec3::ONE {
                let reason = format!(
                    "its Transform can only place it: no rotation, and a scale of 1 (got {at:?})"
                );
                return Err(invalid(entity, reason));
            }
            Ok(ExtractedBox {
                fluid: super::fluids::profile(fluids, entity, &it.fluid)?.clone(),
                low: at.position,
                it,
            })
        })
        .collect()
}

struct RunningBox {
    of: (LiquidBox, Vec3, FluidProfile),
    solver: Solver,
    tick: i64,
}

impl RunningBox {
    fn new(
        gpu: (&wgpu::Device, &GpuQueue),
        p: &LiquidPipelines,
        uniforms: &wgpu::Buffer,
        b: &ExtractedBox,
    ) -> Self {
        let cell = b.it.cell;
        // Three nodes past it all round, as far as anything can reach.
        let n = (Vec3::from(b.it.size) / cell).round().as_ivec3() + 6;
        let low = b.low - 2.5 * cell;
        let mut full = vec![0.0f32; (n.x * n.y * n.z) as usize];
        for (i, f) in full.iter_mut().enumerate() {
            let i = i as i32;
            let c = IVec3::new(i % n.x, i / n.x % n.y, i / n.x / n.y);
            let at = (c.as_vec3() - 2.5) * cell;
            for block in &b.it.blocks {
                let (a, z) = (Vec3::from(block.low), Vec3::from(block.high));
                // What reaches a side of the box goes on past it.
                let size = Vec3::from(b.it.size) - 0.5 * cell;
                let a = Vec3::select(a.cmplt(Vec3::splat(0.5 * cell)), a - 1.0, a);
                let z = Vec3::select(z.cmpgt(size), z + 1.0, z);
                let inside = (at - a).min(z - at).min_element() / cell + 0.5;
                *f = f.max(inside.clamp(0.0, 1.0));
            }
        }
        // What a cell's shear loses in an iteration, as if it were worked
        // out at the end of it.
        let yields = b.it.stiff > 0.0;
        let (substeps, iterations) = (4, if yields { 4 } else { 2 });
        let dt = 1.0 / RATE / substeps as f32;
        let thick = b.fluid.viscosity / b.fluid.density * dt / (cell * cell) * 2.0;
        let shape = Shape {
            n,
            low,
            cell,
            fill: BOX_FILL,
            capacity: b.it.particles,
            parcels: 0,
            tall: n.y,
            solids: solid_field(full, n),
            lips: Vec::new(),
            floor: b.low.y,
            substeps,
            iterations,
            shear: thick / (1.0 + thick),
            stiff: b.it.stiff,
            // What's thick loses it as it would its shear.
            keeps: if yields {
                0.0
            } else {
                0.97 * (1.0 - thick / (1.0 + thick)).powi(4)
            },
            slip: if yields {
                0.55
            } else {
                1.0 - thick / (1.0 + thick)
            },
            films: !yields,
        };
        Self {
            of: (b.it.clone(), b.low, b.fluid.clone()),
            solver: {
                let mut solver = Solver::new(gpu, p, uniforms, shape);
                solver.uniform.fall[0] = b.fluid.foam;
                solver
            },
            tick: 0,
        }
    }

    fn step(&mut self, p: &LiquidPipelines, out: &mut Recorded) {
        let pour = &self.of.0.pour;
        let at = self.of.1 + Vec3::from(pour.at);
        let s = &mut self.solver;
        s.time(self.tick);
        let speed = Vec3::from(pour.velocity).length();
        let flow = std::f32::consts::PI * pour.radius * pour.radius * speed;
        let each = f64::from(s.uniform.low[3].powi(3) / BOX_FILL);
        let total = |tick: i64| (tick as f64 * f64::from(flow / RATE) / each).floor();
        let on = (self.tick as f32) < pour.until * RATE;
        let count = if on {
            // No more at once than there's room for.
            (total(self.tick + 1) - total(self.tick)).min(f64::from(self.of.0.particles))
        } else {
            0.0
        };
        s.uniform.pour = at.extend(pour.radius).to_array();
        s.uniform.way = Vec3::from(pour.velocity).extend(count as f32).to_array();
        let slot = out.uniform(&s.uniform);
        s.run(p, out, slot, Step::Note, [1, 1, 1]);
        s.run(p, out, slot, Step::Pour, groups((count as u32).max(1), 64));
        s.run(p, out, slot, Step::Note, [1, 1, 1]);
        if self.tick % SORT_EVERY == 0 {
            s.sort(p, out, slot);
        }
        s.substeps(p, out, slot);
        self.tick += 1;
    }
}

/// The scene's `LiquidBox`es on the GPU.
#[derive(Default)]
pub(super) struct Liquids {
    pipelines: Option<(LiquidPipelines, wgpu::Buffer)>,
    boxes: Vec<RunningBox>,
}

impl Liquids {
    /// Brings every box to `time`, its last tick recorded into `encoder`.
    pub(super) fn advance(
        &mut self,
        gpu @ (device, queue): (&wgpu::Device, &GpuQueue),
        encoder: &mut wgpu::CommandEncoder,
        scene: &ExtractedScene,
        time: f64,
        timer: &GpuTimer,
    ) -> Vec<LiquidView> {
        if scene.boxes.is_empty() {
            self.boxes.clear();
            return Vec::new();
        }
        let (p, buffer) = self
            .pipelines
            .get_or_insert_with(|| (LiquidPipelines::new(device), uniforms(device)));
        self.boxes.truncate(scene.boxes.len());
        let to = (time * f64::from(RATE)).round() as i64;
        for (i, b) in scene.boxes.iter().enumerate() {
            let of = (b.it.clone(), b.low, b.fluid.clone());
            if self.boxes.get(i).is_none_or(|r| r.of != of || r.tick > to) {
                let new = RunningBox::new(gpu, p, buffer, b);
                match self.boxes.get_mut(i) {
                    Some(r) => *r = new,
                    None => self.boxes.push(new),
                }
            }
        }
        // All but the last tick by themselves, a few at a time.
        let mut recorded = Recorded::default();
        for r in &mut self.boxes {
            while r.tick < to - 1 {
                r.step(p, &mut recorded);
                if recorded.slots() >= 16 {
                    std::mem::take(&mut recorded).submit(gpu, buffer);
                }
            }
        }
        if !recorded.is_empty() {
            std::mem::take(&mut recorded).submit(gpu, buffer);
        }
        for r in self.boxes.iter_mut().filter(|r| r.tick < to) {
            r.step(p, &mut recorded);
        }
        recorded.encode(queue, buffer, encoder, Some(timer));
        self.boxes.iter().map(|r| r.solver.view()).collect()
    }
}

// --- Measuring -----------------------------------------------------------------

/// What a liquid in three dimensions holds ([`super::RenderContext::measure_liquids`]).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LiquidStats {
    pub particles: u32,
    /// Parcels falling, and drops of spray.
    pub falling: u32,
    pub spray: u32,
    /// Of the spray, what a stream threw off stones. And how many of either
    /// are in the other's room: none, or one would end the other in the air.
    pub drops: u32,
    pub mixed: u32,
    /// Of those falling, how many are in the lowest metre of the fall.
    pub landing: u32,
    /// m³ of the box's particles, and what the lake has over its floor in
    /// the same columns.
    pub volume: f32,
    /// How high its middle is over its floor, metres: half its depth at rest.
    pub middle: f32,
    pub lake: f32,
    /// m³ a second that come to its lips, and how many lips it has.
    pub flow: f32,
    pub lips: u32,
    /// How white with air its surface is, on the whole.
    pub foam: f32,
    /// Metres between the highest and the lowest of its surface.
    pub relief: f32,
    /// Particles' greatest m/s.
    pub fastest: f32,
}

impl Solver {
    pub(super) fn measure(
        &self,
        device: &wgpu::Device,
        queue: &GpuQueue,
    ) -> Result<LiquidStats, RenderError> {
        let read = |buffer| read_floats(device, queue, buffer);
        let u = &self.uniform;
        let (cell, fill, dt) = (u.low[3], u.fluid[3], u.step[1]);
        let mut out = LiquidStats::default();
        let count = (read(&self.ctl)?[0].to_bits() as usize).min(u.n[3] as usize);
        for q in read(&self.parts[self.side])?.chunks(20).take(count) {
            if q[3] > 0.0 {
                out.particles += 1;
                let speed = Vec3::from_slice(&q[4..7]).length() * cell / dt;
                out.fastest = out.fastest.max(speed);
                out.middle += q[1] * cell + u.low[1] - u.fall[3];
            }
        }
        out.middle /= f32::max(out.particles as f32, 1.0);
        out.volume = out.particles as f32 * cell.powi(3) / fill;
        for (i, q) in read(&self.parcels)?.chunks(8).enumerate() {
            out.falling += u32::from(q[7] == 1.0);
            out.landing += u32::from(q[7] == 1.0 && q[1] < 1.3);
            out.spray += u32::from(q[7] >= 2.0);
            out.drops += u32::from(q[7] >= 3.0);
            out.mixed += u32::from(q[7] > 0.0 && (q[7] >= 3.0) != (i >= FALLS as usize));
        }
        let ex = read(&self.ex)?;
        let (nx, nz) = (u.n[0] as usize, u.n[2] as usize);
        out.lips = u.more[1] as u32;
        for i in 0..out.lips as usize {
            let s = &ex[8 * nx * nz + 4 * i..];
            let w = &ex[8 * nx * nz + 4 * (out.lips as usize + i)..];
            let run = (w[1] * s[2] + w[2] * s[3]).max(0.0);
            out.flow += w[0] * run * cell;
        }
        let (mut low, mut high, mut wet) = (f32::MAX, f32::MIN, 0.0);
        for i in 0..nx * nz {
            let (x, z) = (i % nx, i / nx);
            if x.min(z).min(nx - 1 - x).min(nz - 1 - z) < 3 || u.more[2] == 0 {
                continue;
            }
            let near = &ex[4 * i..];
            let own = &ex[4 * (nx * nz + i)..];
            let deep = near[0] - near[3].max(u.fall[3]);
            if deep > 0.02 && near[3] < u.fall[3] + FOOT_DEEP {
                out.lake += deep * cell * cell;
                out.foam += own[3];
                wet += 1.0;
                low = low.min(own[0]);
                high = high.max(own[0]);
            }
        }
        out.foam /= f32::max(wet, 1.0);
        out.relief = (high - low).max(0.0);
        Ok(out)
    }
}

impl Liquids {
    pub(super) fn measure(
        &self,
        device: &wgpu::Device,
        queue: &GpuQueue,
    ) -> Result<Vec<LiquidStats>, RenderError> {
        self.boxes
            .iter()
            .map(|b| b.solver.measure(device, queue))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What both count by is written down in both.
    #[test]
    fn the_shader_has_the_same_numbers() {
        let source = include_str!("../liquid_sim.wgsl");
        for line in [
            format!("const FALLS: u32 = {FALLS}u;"),
            format!("const LIPPED: u32 = {LIPPED}u;"),
            format!("const STRIKES: u32 = {STRUCK}u;"),
            format!("const CHOSEN: u32 = {CHOSEN}u;"),
            format!("const DROPS: u32 = {DROPS}u;"),
            format!("const DRAWN: i32 = {};", DRAWN / 4),
        ] {
            assert!(source.contains(&line), "{line}");
        }
        let river = include_str!("../river_sim.wgsl");
        assert!(river.contains(&format!("const STRIKES: i32 = {STRUCK};")));
    }
}
