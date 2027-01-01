//! Live water (ADR-0116): a `LiveWater`'s shallow-water grids, nested
//! round the camera, stepped by river_sim.wgsl and laid out by
//! river_publish.wgsl as textures its surface (river.wgsl, drawn with
//! gpu/water.rs) reads.
//!
//! Where the water is at a tick follows from the scene, the camera and the
//! tick alone when a frame is drawn by itself: every grid starts from the
//! same settled water a while before, and is stepped up to the tick. A
//! window steps on from the last frame instead.

use std::collections::HashMap;

use engine_assets::AssetStore;
use engine_core::{
    Falls, FluidVolume, LiveWater, Scatter, SceneName, Spring, StreamCourse, Terrain, Transform,
    MAX_MOUTHS,
};
use glam::{IVec2, Mat4, Vec2, Vec3, Vec3Swizzles};

use super::extract::ExtractedScene;
use super::liquid::{raster, Foot, FootShape, FootUniform, LiquidPipelines, LiquidView};
use super::steps::{read_floats, uniform_binding, uniforms, Recorded};
use super::timing::{GpuTimer, Mark};
use super::GpuQueue;
use crate::batch::frustum_planes;
use crate::components::{MeshKind, MeshRef};
use crate::error::RenderError;
use crate::mesh;
use crate::terrain::TerrainGeometries;

/// Cells on a side of a grid.
const N: u32 = 512;
/// Metres on a side of the world whose bed is known, and its finest cells.
const WORLD: f32 = 192.0;
const FINEST: f32 = 0.0625;
/// Cells on a side of the settled water, 25 cm each.
const SETTLED_N: u32 = 768;
const SETTLED_MIP: usize = 2;
/// Layers of the textures: the grids, and the settled water.
const LAYERS: u32 = 5;
/// Ticks a second.
const RATE: f64 = 60.0;
/// A grid's window moves by this many cells at a time.
const SNAP: i32 = 16;
/// Ticks a window catches up in one frame, at most.
const CATCH_UP: i64 = 8;
/// Ticks in one submission.
const BATCH: i64 = 24;
/// What marks a cliff's face in the bed.
const CLIFF: f32 = 1000.0;

/// `Level` of river_sim.wgsl.
#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct LevelUniform {
    origin: [i32; 4],
    shift: [i32; 4],
    step: [f32; 4],
    bed: [f32; 4],
    lake: [f32; 4],
    world: [f32; 4],
    springs: [[f32; 4]; 4],
    falls: [[f32; 4]; 4],
}

/// `River` of river.wgsl.
#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct SurfaceUniform {
    grids: [[f32; 4]; LAYERS as usize],
    info: [f32; 4],
    lake: [f32; 4],
}

/// `Tiles` of river_tiles.wgsl.
#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct TilesUniform {
    planes: [[f32; 4]; 6],
    grids: [[f32; 4]; LAYERS as usize],
    eye: [f32; 4],
}

/// What a scene's live water is made from.
#[derive(Clone, PartialEq)]
struct Source {
    live: LiveWater,
    level: f32,
    /// The lake's rectangle: low x, z, high x, z.
    lake: [f32; 4],
    terrain: Terrain,
    terrain_at: Transform,
    solids: Vec<(MeshKind, Transform)>,
    courses: Vec<StreamCourse>,
    falls: [[f32; 4]; 4],
    /// Where the stream's last fall begins, and the way it goes on, if its
    /// water is to leave the grids there.
    lip: Option<(Vec3, Vec2)>,
}

pub(super) struct ExtractedLive {
    source: Source,
    /// Which of `ExtractedScene::waters`.
    pub(super) water: usize,
}

/// Metres along x and z a lake can have: the world's square reaches a
/// little past it.
const MOST_LAKE: f32 = 180.0;

/// The scene's live water, if it has any that's drawn.
pub(super) fn extract(
    world: &hecs::World,
    scene: &ExtractedScene,
) -> Result<Option<ExtractedLive>, RenderError> {
    let mut query = world.query::<(&LiveWater, Option<&FluidVolume>, Option<&Transform>)>();
    let mut found: Vec<_> = query.iter().collect();
    found.sort_by_key(|(e, _)| e.to_bits());
    let Some(&(entity, (live, volume, at))) = found.first() else {
        return Ok(None);
    };
    let wrong = |entity: hecs::Entity, reason: String| RenderError::InvalidLiveWater {
        entity: format!("{entity:?}"),
        reason,
    };
    let invalid = |reason: String| wrong(entity, reason);
    if let Some((second, _)) = found.get(1) {
        return Err(wrong(*second, "a scene has at most one".to_string()));
    }
    live.validate().map_err(invalid)?;
    let (Some(volume), Some(at)) = (volume, at) else {
        return Err(invalid(
            "it needs a FluidVolume and a Transform".to_string(),
        ));
    };
    if volume.size[0].max(volume.size[2]) > MOST_LAKE {
        return Err(invalid(format!(
            "its FluidVolume can be at most {MOST_LAKE} m along x and z"
        )));
    }
    let off = |s: &Spring| Vec2::from(s.at) - at.position.xz();
    let reach = WORLD * 0.5 - 1.0;
    if let Some(s) = live
        .springs
        .iter()
        .find(|s| off(s).abs().max_element() + s.radius > reach)
    {
        return Err(invalid(format!(
            "the spring at {:?} is over {reach} m from the FluidVolume's middle along x or z",
            s.at
        )));
    }
    let mut grounds = world.query::<(&Terrain, &Transform)>();
    let ground = grounds.iter().min_by_key(|(e, _)| e.to_bits());
    let Some((_, (terrain, terrain_at))) = ground else {
        return Err(invalid("it needs a Terrain to run over".to_string()));
    };
    let mut solids = Vec::new();
    for prefix in &live.solids {
        let mut named = world.query::<(&SceneName, &MeshRef, &Transform, Option<&Scatter>)>();
        let before = solids.len();
        for (e, (name, mesh, t, scatter)) in named.iter() {
            if name.0.starts_with(prefix.as_str()) {
                if scatter.is_some() {
                    return Err(invalid(format!(
                        "`solids` names '{}', a Scatter: what stands in it is a mesh of its own",
                        name.0
                    )));
                }
                solids.push((e.to_bits(), mesh.mesh.clone(), *t));
            }
        }
        if solids.len() == before {
            return Err(invalid(format!(
                "`solids` has '{prefix}', which starts no name of an entity with a MeshRef"
            )));
        }
    }
    // One that two of them name stands in it once.
    solids.sort_by_key(|(e, ..)| *e);
    solids.dedup_by_key(|(e, ..)| *e);
    // Hidden water isn't there to step.
    let Some(water) = scene.waters.iter().position(|w| w.entity == entity) else {
        return Ok(None);
    };
    let lake = &scene.waters[water];
    let flow: f32 = live.springs.iter().map(|s| s.flow).sum();
    let mut falls = [[0.0; 4]; 4];
    let mouths = lake.mouths.iter().take(falls.len() / 2);
    let share = flow / lake.mouths.len().clamp(1, MAX_MOUTHS) as f32;
    for (row, m) in falls.as_chunks_mut::<2>().0.iter_mut().zip(mouths) {
        // Clear of the rock it falls by.
        let at = m.at + m.way * 0.2;
        row[0] = [at.x, at.y, m.way.x, m.way.y];
        row[1] = [share, m.width, m.speed, 0.0];
    }
    let lip = scene
        .streams
        .iter()
        .find(|s| s.runs_into == Some(lake.center.y))
        .filter(|_| live.falls != Falls::Sheet)
        .map(|s| {
            let at = s.course.stations[s.falls_from().unwrap_or(0)].position;
            (at, s.course.mouth().way)
        });
    if lip.is_some() {
        falls = Default::default();
    }
    let [x, _, z] = lake.volume.size;
    Ok(Some(ExtractedLive {
        water,
        source: Source {
            live: live.clone(),
            level: lake.center.y,
            lake: [
                lake.center.x - x * 0.5,
                lake.center.z - z * 0.5,
                lake.center.x + x * 0.5,
                lake.center.z + z * 0.5,
            ],
            terrain: terrain.clone(),
            terrain_at: *terrain_at,
            solids: solids.into_iter().map(|(_, h, t)| (h, t)).collect(),
            courses: scene.streams.iter().map(|s| s.course.clone()).collect(),
            falls,
            lip,
        },
    }))
}

impl ExtractedLive {
    /// Whether what goes over its fall is drawn as liquid.
    pub(super) fn has_foot(&self) -> bool {
        self.source.lip.is_some()
    }
}

// --- The bed ---------------------------------------------------------------

fn hash(x: i32, z: i32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x8da6_b343) ^ (z as u32).wrapping_mul(0xd816_3841);
    h = (h ^ (h >> 15)).wrapping_mul(0x2c1b_3c6d);
    h = (h ^ (h >> 12)).wrapping_mul(0x297a_2d39);
    ((h ^ (h >> 15)) & 0xff_ffff) as f32 / 8_388_607.5 - 1.0
}

/// Smooth noise, -1 to 1.
fn noise(p: Vec2) -> f32 {
    let i = p.floor();
    let f = p - i;
    let u = f * f * (3.0 - 2.0 * f);
    let (x, z) = (i.x as i32, i.y as i32);
    let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
    mix(
        mix(hash(x, z), hash(x + 1, z), u.x),
        mix(hash(x, z + 1), hash(x + 1, z + 1), u.x),
        u.y,
    )
}

/// The middle of the world's square: on the coarsest grid's cells.
fn world_low(source: &Source) -> Vec2 {
    let [a, b, c, d] = source.lake;
    (Vec2::new(a + c, b + d) * 0.5).round() - WORLD * 0.5
}

/// In the world.
type Triangles = Vec<[Vec3; 3]>;

/// A built-in mesh's points and triangles.
fn plain(mesh: mesh::MeshData) -> (Vec<[f32; 3]>, Vec<u32>) {
    let points = mesh.vertices.iter().map(|v| v.position).collect();
    (points, mesh.indices)
}

/// The ground's height over the world, in cells of 6.25 cm and then of
/// twice that and so on, the finest first; cliffs' faces `CLIFF` higher.
/// And what's solid in it.
fn build_bed(
    source: &Source,
    terrains: &mut TerrainGeometries,
    store: &AssetStore,
) -> Result<(Vec<Vec<f32>>, Triangles), RenderError> {
    let geometry = terrains.get(&source.terrain, store)?;
    let grid = &geometry.grid;
    let n = (WORLD / FINEST) as usize;
    let low = world_low(source);
    let to_local = source.terrain_at.rotation.inverse();
    let at = source.terrain_at.position;
    let level = source.level;
    let mut finest = vec![0.0_f32; n * n];
    let threads = std::thread::available_parallelism().map_or(4, |t| t.get().min(16));
    let rows = n.div_ceil(threads);
    std::thread::scope(|scope| {
        for (part, chunk) in finest.chunks_mut(rows * n).enumerate() {
            scope.spawn(move || {
                for (i, h) in chunk.iter_mut().enumerate() {
                    let (x, z) = (i % n, part * rows + i / n);
                    let p = low + (Vec2::new(x as f32, z as f32) + 0.5) * FINEST;
                    let q = to_local * (Vec3::new(p.x, 0.0, p.y) - at);
                    *h = grid.height_at(q.x, q.z) + at.y;
                    // Stones too small for the terrain.
                    if *h > level + 0.2 {
                        *h += 0.022 * noise(p * 1.9) + 0.016 * noise(p * 4.7 + 17.0);
                    }
                }
            });
        }
    });
    let mut triangles = Vec::new();
    for (mesh, transform) in &source.solids {
        let (positions, indices) = match mesh {
            MeshKind::Asset(hash) => {
                let mesh = engine_assets::mesh::decode(&store.get(hash)?)?;
                (mesh.positions, mesh.indices)
            }
            MeshKind::Cube => plain(mesh::cube()),
            MeshKind::Plane => plain(mesh::plane()),
            MeshKind::Sphere => plain(mesh::sphere()),
        };
        let to_world = Mat4::from_scale_rotation_translation(
            transform.scale,
            transform.rotation,
            transform.position,
        );
        let points: Vec<Vec3> = positions
            .iter()
            .map(|p| to_world.transform_point3(Vec3::from(*p)))
            .collect();
        for t in indices.as_chunks::<3>().0 {
            let [a, b, c] = t.map(|i| points[i as usize]);
            triangles.push([a, b, c]);
            let place = |p: Vec3| ((p.xz() - low) / FINEST - 0.5, p.y);
            raster(
                &mut finest,
                [n, n],
                [place(a), place(b), place(c)],
                |h, top| {
                    // What hangs over the lake isn't its bed.
                    h > level || top < level + 2.0
                },
            );
        }
    }
    let mut beds = vec![finest];
    for k in 1..4 {
        let m = n >> k;
        let finer = &beds[k - 1];
        let coarser = (0..m * m).map(|i| {
            let (x, z) = (i % m * 2, i / m * 2);
            let f = |x: usize, z: usize| finer[z * m * 2 + x];
            0.25 * (f(x, z) + f(x + 1, z) + f(x, z + 1) + f(x + 1, z + 1))
        });
        let coarser = coarser.collect();
        beds.push(coarser);
    }
    // A cliff's face: ground that drops over 2 m within a third of one.
    let m = n >> SETTLED_MIP;
    let quarter = &beds[SETTLED_MIP];
    let faces: Vec<bool> = (0..m * m)
        .map(|i| {
            let (x, z) = ((i % m) as i32, (i / m) as i32);
            let here = quarter[i];
            here > level + 0.5
                && (-1..=1).any(|dz| {
                    (-1..=1).any(|dx| {
                        let (x, z) = (x + dx, z + dz);
                        let inside = (0..m as i32).contains(&x) && (0..m as i32).contains(&z);
                        inside && here - quarter[z as usize * m + x as usize] > 2.0
                    })
                })
        })
        .collect();
    for (k, bed) in beds.iter_mut().enumerate() {
        let side = n >> k;
        for (i, h) in bed.iter_mut().enumerate() {
            let (x, z) = (i % side, i / side);
            let face = match k {
                3 => [(0, 0), (1, 0), (0, 1), (1, 1)]
                    .iter()
                    .any(|(a, b)| faces[(z * 2 + b) * m + x * 2 + a]),
                _ => faces[(z >> (2 - k)) * m + (x >> (2 - k))],
            };
            if face {
                *h += CLIFF;
            }
        }
    }
    Ok((beds, triangles))
}

/// The water to settle: the lake's, and the streams' as they're said to
/// run.
fn first_water(source: &Source, bed: &[f32]) -> Vec<[f32; 4]> {
    let low = world_low(source);
    let [x0, z0, x1, z1] = source.lake;
    let cell = WORLD / SETTLED_N as f32;
    (0..(SETTLED_N * SETTLED_N) as usize)
        .map(|i| {
            let n = SETTLED_N as usize;
            let p = low + (Vec2::new((i % n) as f32, (i / n) as f32) + 0.5) * cell;
            let ground = bed[i];
            if ground > CLIFF * 0.5 {
                return [0.0, 0.0, 0.0, ground];
            }
            if p.x > x0 && p.x < x1 && p.y > z0 && p.y < z1 && ground < source.level {
                return [source.level - ground, 0.0, 0.0, ground];
            }
            let run = source.courses.iter().find_map(|c| c.at(p.x, p.y));
            match run.filter(|r| r.height > ground && r.height - ground < 1.5) {
                // Less than that: it's been a little high everywhere.
                Some(r) => [
                    (r.height - 0.12 - ground).max(0.0),
                    r.flow.x * 0.6,
                    r.flow.z * 0.6,
                    ground,
                ],
                None => [0.0, 0.0, 0.0, ground],
            }
        })
        .collect()
}

// --- The grids --------------------------------------------------------------

/// A grid on the GPU, each of its buffers twice: one is read while the
/// other is written.
struct Grid {
    id: usize,
    n: u32,
    cell: f32,
    substeps: u32,
    /// Where its cells start in the beds.
    bed_at: u32,
    state: [wgpu::Buffer; 2],
    foam: [wgpu::Buffer; 2],
    /// Which of each holds the latest.
    s: usize,
    f: usize,
    /// The world index of its first cell.
    origin: IVec2,
    /// What it held before the last tick, to take it again.
    kept: Option<[wgpu::Buffer; 2]>,
}

impl Grid {
    fn new(device: &wgpu::Device, id: usize, n: u32, cell: f32, bed_at: u32) -> Self {
        let buffer = |stride: u64| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("weft-river-grid"),
                size: u64::from(n * n) * stride,
                usage: wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_DST
                    | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            })
        };
        Self {
            id,
            n,
            cell,
            substeps: (0.5 / cell) as u32,
            bed_at,
            state: [buffer(16), buffer(16)],
            foam: [buffer(8), buffer(8)],
            s: 0,
            f: 0,
            origin: IVec2::ZERO,
            kept: None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Scroll,
    React,
    Momentum,
    Depth,
    GiveBack,
    /// What the foot of a fall needs of the water, and its lips.
    Gather,
    GatherLips,
}

/// A scene's live water on the GPU.
struct Live {
    source: Source,
    beds: wgpu::BindGroup,
    /// The same with no settled water, for settling it.
    first_beds: wgpu::BindGroup,
    settled: Grid,
    /// The finest first.
    grids: Vec<Grid>,
    /// The tick the grids are at.
    tick: i64,
    ready: bool,
    groups: HashMap<[usize; 6], wgpu::BindGroup>,
    foot: Option<Foot>,
    /// River_sim.wgsl's group 2: the foot's, and none.
    foot_uniform: wgpu::Buffer,
    foot_group: wgpu::BindGroup,
    no_foot: wgpu::BindGroup,
    publish: Vec<wgpu::Buffer>,
}

/// What draws the surface.
#[derive(Clone)]
pub(super) struct RiverDraw {
    pub(super) uniform: wgpu::Buffer,
    pub(super) heights: wgpu::TextureView,
    pub(super) looks: wgpu::TextureView,
    pub(super) flows: wgpu::TextureView,
    pub(super) list: wgpu::Buffer,
    pub(super) args: wgpu::Buffer,
}

struct Pipelines {
    layout: wgpu::BindGroupLayout,
    bed_layout: wgpu::BindGroupLayout,
    foot_layout: wgpu::BindGroupLayout,
    steps: [wgpu::ComputePipeline; 7],
    liquid: LiquidPipelines,
    publish_layout: wgpu::BindGroupLayout,
    publish: wgpu::ComputePipeline,
    pick: wgpu::ComputePipeline,
    pick_group: wgpu::BindGroup,
    uniforms: wgpu::Buffer,
    /// Bound where a grid has no coarser one.
    nothing: wgpu::Buffer,
    tiles: wgpu::Buffer,
    draw: RiverDraw,
}

#[derive(Default)]
pub(super) struct Rivers {
    pipelines: Option<Pipelines>,
    live: Option<Live>,
    /// Take the last tick again, for timing it (`RenderContext::forget_views`).
    pub(super) again: bool,
}

fn storage_entry(binding: u32, read_only: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn uniform_entry(has_dynamic_offset: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding: 0,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset,
            min_binding_size: None,
        },
        count: None,
    }
}

fn bind(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    entries: &[wgpu::BindGroupEntry],
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("weft-river-bind-group"),
        layout,
        entries,
    })
}

fn whole(binding: u32, buffer: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: buffer.as_entire_binding(),
    }
}

fn view(binding: u32, view: &wgpu::TextureView) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: wgpu::BindingResource::TextureView(view),
    }
}

impl Pipelines {
    fn new(device: &wgpu::Device) -> Self {
        let layout_of = |entries: &[wgpu::BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("weft-river-layout"),
                entries,
            })
        };
        let layout = layout_of(&[
            uniform_entry(true),
            storage_entry(1, true),
            storage_entry(2, false),
            storage_entry(3, true),
            storage_entry(4, false),
            storage_entry(5, true),
            storage_entry(6, true),
        ]);
        let bed_layout = layout_of(&[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                ..storage_entry(0, true)
            },
            storage_entry(1, true),
        ]);
        let foot_layout = layout_of(&[
            uniform_entry(false),
            storage_entry(1, false),
            storage_entry(2, false),
        ]);
        let compute =
            |source: &str, groups: &[Option<&wgpu::BindGroupLayout>], entries: &[&str]| {
                let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("weft-river-shader"),
                    source: wgpu::ShaderSource::Wgsl(source.into()),
                });
                let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("weft-river-pipeline-layout"),
                    bind_group_layouts: groups,
                    immediate_size: 0,
                });
                let pipelines = entries.iter().map(|entry| {
                    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                        label: Some("weft-river-pipeline"),
                        layout: Some(&layout),
                        module: &module,
                        entry_point: Some(entry),
                        compilation_options: Default::default(),
                        cache: None,
                    })
                });
                pipelines.collect::<Vec<_>>()
            };
        let source = include_str!("../river_sim.wgsl");
        let plain = compute(
            source,
            &[Some(&layout), Some(&bed_layout)],
            &["scroll", "momentum", "depth", "give_back"],
        );
        let with_foot = compute(
            source,
            &[Some(&layout), None, Some(&foot_layout)],
            &["react", "gather", "gather_lips"],
        );
        let [scroll, momentum, depth, give_back] = plain.try_into().expect("four");
        let [react, gather, gather_lips] = with_foot.try_into().expect("three");
        let texture = |format| {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("weft-river-texture"),
                size: wgpu::Extent3d {
                    width: N,
                    height: N,
                    depth_or_array_layers: LAYERS,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
                view_formats: &[],
            });
            texture.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                ..Default::default()
            })
        };
        let buffer = |label, size, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: usage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let uniform = wgpu::BufferUsages::UNIFORM;
        let storage = wgpu::BufferUsages::STORAGE;
        let draw = RiverDraw {
            uniform: buffer(
                "weft-river-uniform",
                std::mem::size_of::<SurfaceUniform>() as u64,
                uniform,
            ),
            heights: texture(wgpu::TextureFormat::R32Float),
            looks: texture(wgpu::TextureFormat::Rgba16Float),
            flows: texture(wgpu::TextureFormat::Rgba16Float),
            list: buffer(
                "weft-river-tiles",
                u64::from(LAYERS * (N / 8) * (N / 8)) * 4,
                storage,
            ),
            args: buffer(
                "weft-river-args",
                u64::from(LAYERS) * 20,
                storage | wgpu::BufferUsages::INDIRECT,
            ),
        };
        let written = |binding, format| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format,
                view_dimension: wgpu::TextureViewDimension::D2Array,
            },
            count: None,
        };
        let read = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2Array,
                multisampled: false,
            },
            count: None,
        };
        let publish_layout = layout_of(&[
            uniform_entry(false),
            storage_entry(1, true),
            storage_entry(2, true),
            written(3, wgpu::TextureFormat::R32Float),
            written(4, wgpu::TextureFormat::Rgba16Float),
            written(5, wgpu::TextureFormat::Rgba16Float),
        ]);
        let pick_layout = layout_of(&[
            uniform_entry(false),
            read(1),
            read(2),
            storage_entry(3, false),
            storage_entry(4, false),
        ]);
        let tiles = buffer(
            "weft-river-tiles-uniform",
            std::mem::size_of::<TilesUniform>() as u64,
            uniform,
        );
        let only = |mut all: Vec<wgpu::ComputePipeline>| all.remove(0);
        Self {
            publish: only(compute(
                include_str!("../river_publish.wgsl"),
                &[Some(&publish_layout)],
                &["publish"],
            )),
            pick: only(compute(
                include_str!("../river_tiles.wgsl"),
                &[Some(&pick_layout)],
                &["pick"],
            )),
            pick_group: bind(
                device,
                &pick_layout,
                &[
                    whole(0, &tiles),
                    view(1, &draw.heights),
                    view(2, &draw.flows),
                    whole(3, &draw.list),
                    whole(4, &draw.args),
                ],
            ),
            steps: [
                scroll,
                react,
                momentum,
                depth,
                give_back,
                gather,
                gather_lips,
            ],
            liquid: LiquidPipelines::new(device),
            foot_layout,
            layout,
            bed_layout,
            publish_layout,
            uniforms: uniforms(device),
            nothing: buffer("weft-river-nothing", 256, storage),
            tiles,
            draw,
        }
    }
}

impl Rivers {
    /// What its foot holds, where there's one.
    pub(super) fn measure(
        &self,
        device: &wgpu::Device,
        queue: &GpuQueue,
    ) -> Result<Option<super::liquid::LiquidStats>, RenderError> {
        let foot = self.live.as_ref().and_then(|l| l.foot.as_ref());
        foot.map(|f| f.solver.measure(device, queue)).transpose()
    }

    /// The coarsest of its grids.
    pub(super) fn measure_grid(
        &self,
        device: &wgpu::Device,
        queue: &GpuQueue,
    ) -> Result<Option<LiveWaterGrid>, RenderError> {
        let Some(grid) = self.live.as_ref().and_then(|l| l.grids.last()) else {
            return Ok(None);
        };
        let values = read_floats(device, queue, &grid.state[grid.s])?;
        let cells = values.as_chunks::<4>().0.iter().map(|&[depth, x, z, bed]| {
            // A cliff's face is a wall to it.
            let bed = if bed > CLIFF * 0.5 { bed - CLIFF } else { bed };
            [depth, x, z, bed]
        });
        Ok(Some(LiveWaterGrid {
            low: (grid.origin.as_vec2() * grid.cell).to_array(),
            cell: grid.cell,
            side: grid.n as usize,
            cells: cells.collect(),
        }))
    }
}

/// A grid of live water, read back
/// ([`super::RenderContext::measure_live_water`]).
#[derive(Debug, Clone, PartialEq)]
pub struct LiveWaterGrid {
    /// Its low corner, `[x, z]`, and metres a cell.
    pub low: [f32; 2],
    pub cell: f32,
    /// Cells on a side.
    pub side: usize,
    /// Row by row along x: depth, m/s across the cell's east and south
    /// faces, and the height of its bed.
    pub cells: Vec<[f32; 4]>,
}

impl LiveWaterGrid {
    /// The cell that's over `x` and `z`, if it's in the grid.
    pub fn at(&self, x: f32, z: f32) -> Option<[f32; 4]> {
        let [i, j] = [(x - self.low[0]) / self.cell, (z - self.low[1]) / self.cell];
        let inside = |v: f32| v >= 0.0 && v < self.side as f32;
        let here = inside(i) && inside(j);
        here.then(|| self.cells[j as usize * self.side + i as usize])
    }

    /// m³ in it.
    pub fn volume(&self) -> f64 {
        let depths: f64 = self.cells.iter().map(|c| f64::from(c[0])).sum();
        depths * f64::from(self.cell * self.cell)
    }

    /// The fastest it goes across any face, m/s: infinite where a number of
    /// it isn't finite.
    pub fn fastest(&self) -> f32 {
        let fastest = |c: &[f32; 4]| match c.iter().all(|v| v.is_finite()) {
            true => c[1].abs().max(c[2].abs()),
            false => f32::INFINITY,
        };
        self.cells.iter().map(fastest).fold(0.0, f32::max)
    }
}

impl Live {
    fn new(
        device: &wgpu::Device,
        queue: &GpuQueue,
        p: &Pipelines,
        source: &Source,
        terrains: &mut TerrainGeometries,
        store: &AssetStore,
    ) -> Result<Self, RenderError> {
        let (beds, triangles) = build_bed(source, terrains, store)?;
        let storage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST;
        let count: usize = beds.iter().map(Vec::len).sum();
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-river-beds"),
            size: count as u64 * 4,
            usage: storage,
            mapped_at_creation: false,
        });
        let mut starts = Vec::new();
        let mut at = 0;
        for bed in &beds {
            starts.push(at as u32);
            // In pieces, so no one upload is long (ADR-0079).
            for (i, piece) in bed.chunks(1 << 21).enumerate() {
                let offset = (at + (i << 21)) as u64 * 4;
                queue.write_buffer(&buffer, offset, bytemuck::cast_slice(piece));
            }
            at += bed.len();
        }
        let low = world_low(source);
        let mut settled = Grid::new(
            device,
            LAYERS as usize - 1,
            SETTLED_N,
            0.25,
            starts[SETTLED_MIP],
        );
        settled.origin = (low / settled.cell).round().as_ivec2();
        let first = first_water(source, &beds[SETTLED_MIP]);
        queue.write_buffer(&settled.state[0], 0, bytemuck::cast_slice(&first));
        let finest = source.live.finest().expect("validated") as usize;
        let grids = (0..source.live.levels as usize)
            .map(|k| {
                let mip = finest + k;
                let cell = FINEST * (1 << mip) as f32;
                Grid::new(device, k, N, cell, starts[mip])
            })
            .collect();
        let group = |water: &wgpu::Buffer| {
            bind(device, &p.bed_layout, &[whole(0, &buffer), whole(1, water)])
        };
        let foot = source.lip.and_then(|(lip, way)| {
            let shape = FootShape {
                lip,
                way,
                level: source.level,
                bed: &beds[1],
                bed_low: low,
                bed_n: (WORLD / FINEST) as usize / 2,
                cliff: CLIFF,
                triangles: &triangles,
            };
            let may = source.live.falls == Falls::Volume;
            Foot::new((device, queue), &p.liquid, &p.uniforms, &shape, may)
        });
        let foot_buffer = || {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("weft-river-foot-uniform"),
                size: std::mem::size_of::<FootUniform>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let foot_uniform = foot_buffer();
        let spare = || {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("weft-river-no-foot"),
                size: 256,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            })
        };
        let foot_bind = |uniform: &wgpu::Buffer, ex: &wgpu::Buffer, hits: &wgpu::Buffer| {
            let entries = [whole(0, uniform), whole(1, ex), whole(2, hits)];
            bind(device, &p.foot_layout, &entries)
        };
        let no_foot = foot_bind(&foot_buffer(), &spare(), &spare());
        let foot_group = match &foot {
            Some(f) => foot_bind(&foot_uniform, &f.solver.ex, &f.solver.hits),
            None => no_foot.clone(),
        };
        let publish = (0..LAYERS).map(|_| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("weft-river-publish-uniform"),
                size: 32,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        Ok(Self {
            first_beds: group(&p.nothing),
            beds: group(&settled.state[0]),
            publish: publish.collect(),
            settled,
            grids,
            source: source.clone(),
            tick: 0,
            ready: false,
            groups: HashMap::new(),
            foot,
            foot_uniform,
            foot_group,
            no_foot,
        })
    }

    fn uniform(
        &self,
        grid: &Grid,
        coarser: Option<&Grid>,
        tick: i64,
        shift: IVec2,
    ) -> LevelUniform {
        let live = &self.source.live;
        let low = world_low(&self.source);
        let mut springs = [[0.0; 4]; 4];
        for (row, s) in springs.iter_mut().zip(&live.springs) {
            *row = [s.at[0], s.at[1], s.radius, s.flow];
        }
        let around = coarser.map_or(IVec2::ZERO, |c| c.origin);
        LevelUniform {
            origin: [grid.origin.x, grid.origin.y, around.x, around.y],
            shift: [shift.x, shift.y, grid.n as i32, grid.bed_at as i32],
            step: [
                grid.cell,
                (1.0 / RATE / f64::from(grid.substeps)) as f32,
                (1.0 / RATE) as f32,
                (tick.rem_euclid(1 << 18) as f64 / RATE) as f32,
            ],
            bed: [
                live.roughness,
                self.source.level,
                live.stirring,
                f32::from(u8::from(coarser.is_some())),
            ],
            lake: self.source.lake,
            world: [low.x, low.y, WORLD, (WORLD / grid.cell).round()],
            springs,
            falls: self.source.falls,
        }
    }

    /// The bindings a step on `grid` reads and writes with, kept.
    fn group(
        groups: &mut HashMap<[usize; 6], wgpu::BindGroup>,
        device: &wgpu::Device,
        p: &Pipelines,
        step: Step,
        grid: &Grid,
        coarser: Option<&Grid>,
    ) -> wgpu::BindGroup {
        let back = step == Step::GiveBack;
        let (cs, cf) = coarser.map_or((2, 2), |c| (c.s, c.f));
        let key = [usize::from(back), grid.id, grid.s, grid.f, cs, cf];
        let build = || {
            let (to, to_foam, from, from_foam) = match coarser {
                Some(c) if back => (&c.state[c.s], &c.foam[c.f], &p.nothing, &p.nothing),
                Some(c) => (
                    &grid.state[1 - grid.s],
                    &grid.foam[1 - grid.f],
                    &c.state[c.s],
                    &c.foam[c.f],
                ),
                None => (
                    &grid.state[1 - grid.s],
                    &grid.foam[1 - grid.f],
                    &p.nothing,
                    &p.nothing,
                ),
            };
            bind(
                device,
                &p.layout,
                &[
                    uniform_binding(&p.uniforms, std::mem::size_of::<LevelUniform>()),
                    whole(1, &grid.state[grid.s]),
                    whole(2, to),
                    whole(3, &grid.foam[grid.f]),
                    whole(4, to_foam),
                    whole(5, from),
                    whole(6, from_foam),
                ],
            )
        };
        groups.entry(key).or_insert_with(build).clone()
    }

    /// Records a tick of one grid (`None`: the settled water's).
    fn step_grid(
        &mut self,
        device: &wgpu::Device,
        p: &Pipelines,
        which: Option<usize>,
        tick: i64,
        out: &mut Recorded,
    ) {
        let coarser = which.and_then(|k| self.grids.get(k + 1));
        let grid = which.map_or(&self.settled, |k| &self.grids[k]);
        let slot = out.uniform(&self.uniform(grid, coarser, tick, IVec2::ZERO));
        let substeps = grid.substeps;
        let side = grid.n / 8;
        let steps = std::iter::once(Step::React)
            .chain((0..substeps).flat_map(|_| [Step::Momentum, Step::Depth]));
        for step in steps {
            let coarser = which.and_then(|k| self.grids.get(k + 1));
            let grid = which.map_or(&self.settled, |k| &self.grids[k]);
            let group = Self::group(&mut self.groups, device, p, step, grid, coarser);
            let others = match (step, which) {
                (Step::React, Some(_)) => (2, &self.foot_group),
                (Step::React, None) => (2, &self.no_foot),
                // No settled water to settle it with.
                (_, None) => (1, &self.first_beds),
                _ => (1, &self.beds),
            };
            let size = [side, side, 1];
            let pipeline = &p.steps[step as usize];
            out.run(Mark::WaterSim, pipeline, &group, slot, Some(others), size);
            let grid = match which {
                Some(k) => &mut self.grids[k],
                None => &mut self.settled,
            };
            grid.s = 1 - grid.s;
            if step == Step::React {
                grid.f = 1 - grid.f;
            }
        }
    }

    /// Records tick `tick` of every grid: the coarsest first, each taking
    /// its rim from the one round it, and then each giving what it found
    /// back.
    fn step(&mut self, device: &wgpu::Device, p: &Pipelines, tick: i64, out: &mut Recorded) {
        if let Some(sizes) = self.foot.as_ref().map(Foot::gathers) {
            for k in (0..self.grids.len()).rev() {
                let (grid, coarser) = (&self.grids[k], self.grids.get(k + 1));
                let slot = out.uniform(&self.uniform(grid, coarser, tick, IVec2::ZERO));
                let groups = &mut self.groups;
                let group = Self::group(groups, device, p, Step::Gather, grid, coarser);
                for (step, size) in [Step::Gather, Step::GatherLips].into_iter().zip(sizes) {
                    let others = Some((2, &self.foot_group));
                    let pipeline = &p.steps[step as usize];
                    out.run(Mark::WaterSim, pipeline, &group, slot, others, size);
                }
            }
        }
        if let Some(foot) = &mut self.foot {
            foot.tick(&p.liquid, tick, out);
        }
        for k in (0..self.grids.len()).rev() {
            self.step_grid(device, p, Some(k), tick, out);
        }
        for k in 0..self.grids.len() - 1 {
            let (grid, coarser) = (&self.grids[k], &self.grids[k + 1]);
            let slot = out.uniform(&self.uniform(grid, Some(coarser), tick, IVec2::ZERO));
            let group = Self::group(
                &mut self.groups,
                device,
                p,
                Step::GiveBack,
                grid,
                Some(coarser),
            );
            let pipeline = &p.steps[Step::GiveBack as usize];
            let size = [grid.n / 16, grid.n / 16, 1];
            let others = Some((1, &self.beds));
            out.run(Mark::WaterSim, pipeline, &group, slot, others, size);
        }
    }

    /// Moves the grids' windows to where the camera is, `all` of their
    /// cells new or only those that come into them.
    fn follow(
        &mut self,
        device: &wgpu::Device,
        p: &Pipelines,
        focus: Vec2,
        ahead: Vec2,
        all: bool,
        out: &mut Recorded,
    ) {
        for k in (0..self.grids.len()).rev() {
            let grid = &self.grids[k];
            let half = (N / 2) as f32 * grid.cell;
            let wanted = (focus + ahead * (half * 0.25)) / grid.cell - (N / 2) as f32;
            let to = (wanted / SNAP as f32).round().as_ivec2() * SNAP;
            // Not back and forth over a line.
            let off = (wanted - grid.origin.as_vec2()).abs().max_element();
            if !all && off < SNAP as f32 * 0.75 {
                continue;
            }
            let shift = match all {
                true => IVec2::splat(1 << 20),
                false => to - grid.origin,
            };
            self.grids[k].origin = to;
            let (grid, coarser) = (&self.grids[k], self.grids.get(k + 1));
            let slot = out.uniform(&self.uniform(grid, coarser, self.tick, shift));
            let group = Self::group(&mut self.groups, device, p, Step::Scroll, grid, coarser);
            let pipeline = &p.steps[Step::Scroll as usize];
            let others = Some((1, &self.beds));
            let size = [N / 8, N / 8, 1];
            out.run(Mark::WaterSim, pipeline, &group, slot, others, size);
            self.grids[k].s = 1 - self.grids[k].s;
            self.grids[k].f = 1 - self.grids[k].f;
            if !all {
                // One a tick, so no tick costs much more than another.
                break;
            }
        }
    }

    /// Each layer's low corner, cell size and cells on a side.
    fn layers(&self) -> [[f32; 4]; LAYERS as usize] {
        let mut rows = [[0.0; 4]; LAYERS as usize];
        for (row, g) in rows.iter_mut().zip(&self.grids) {
            let low = g.origin.as_vec2() * g.cell;
            *row = [low.x, low.y, g.cell, N as f32];
        }
        let low = world_low(&self.source);
        rows[LAYERS as usize - 1] = [low.x, low.y, 0.5, (SETTLED_N / 2) as f32];
        rows
    }

    fn encode_publish(
        &self,
        device: &wgpu::Device,
        queue: &GpuQueue,
        p: &Pipelines,
        pass: &mut wgpu::ComputePass,
        layer: u32,
    ) {
        let settled = layer == LAYERS - 1;
        let (grid, n, every) = match settled {
            true => (&self.settled, SETTLED_N / 2, 2),
            false => (&self.grids[layer as usize], N, 1),
        };
        let uniform = &self.publish[layer as usize];
        let cell = (grid.cell * every as f32).to_bits() as i32;
        queue.write_buffer(
            uniform,
            0,
            bytemuck::cast_slice(&[layer as i32, n as i32, every, 0, cell, 0, 0, 0]),
        );
        let group = bind(
            device,
            &p.publish_layout,
            &[
                whole(0, uniform),
                whole(1, &grid.state[grid.s]),
                whole(2, &grid.foam[grid.f]),
                view(3, &p.draw.heights),
                view(4, &p.draw.looks),
                view(5, &p.draw.flows),
            ],
        );
        pass.set_pipeline(&p.publish);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(n / 8, n / 8, 1);
    }

    /// Copies what every grid holds to where it's kept, or back.
    fn keep(&mut self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, back: bool) {
        if let Some(foot) = &mut self.foot {
            foot.solver.keep(device, encoder, back);
        }
        for g in &mut self.grids {
            let like = |b: &wgpu::Buffer| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("weft-river-kept"),
                    size: b.size(),
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                })
            };
            let [a, b] = [&g.state[g.s], &g.foam[g.f]];
            let kept = g.kept.get_or_insert_with(|| [like(a), like(b)]);
            for (now, kept) in [a, b].into_iter().zip(kept.iter()) {
                let (from, to) = if back { (kept, now) } else { (now, kept) };
                encoder.copy_buffer_to_buffer(from, 0, to, 0, now.size());
            }
        }
    }
}

impl Rivers {
    /// Brings the scene's live water to `time` seconds into the sim, its
    /// last tick recorded into `encoder`, and readies its surface. `slow`
    /// for a device that's a CPU: it settles and catches up less.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn advance(
        &mut self,
        (device, queue): (&wgpu::Device, &GpuQueue),
        encoder: &mut wgpu::CommandEncoder,
        scene: &ExtractedScene,
        time: f64,
        slow: bool,
        terrains: &mut TerrainGeometries,
        store: &AssetStore,
        timer: &GpuTimer,
    ) -> Result<Option<(RiverDraw, Option<LiquidView>)>, RenderError> {
        let again = std::mem::take(&mut self.again);
        let Some(extracted) = &scene.live else {
            self.live = None;
            return Ok(None);
        };
        let p = self.pipelines.get_or_insert_with(|| Pipelines::new(device));
        if self
            .live
            .as_ref()
            .is_none_or(|l| l.source != extracted.source)
        {
            self.live = None;
            let live = Live::new(device, queue, p, &extracted.source, terrains, store)?;
            self.live = Some(live);
        }
        let live = self.live.as_mut().expect("just made");
        let gpu = (device, queue);
        let tick = (time * RATE).round() as i64;
        let forward = scene.view_proj.row(3).truncate();
        let ahead = forward.xz();
        let focus = scene.camera_pos.xz();

        // Settle it, once. An even number of steps leaves it in the buffer
        // the grids' bindings name.
        let first = !live.ready;
        if first {
            let settle = if slow { 40 } else { 2400 };
            let mut at = -settle;
            while at < 0 {
                let mut recorded = Recorded::default();
                let to = (at + BATCH * 4).min(0);
                for t in at..to {
                    live.step_grid(device, p, None, t, &mut recorded);
                }
                recorded.submit(gpu, &p.uniforms);
                at = to;
            }
            debug_assert_eq!(live.settled.s, 0);
            live.ready = true;
        }
        // Start over, when it's the first frame or the time jumped.
        let (before, most) = if slow { (4, 12) } else { (240, 900) };
        let jumped = first || tick < live.tick || tick > live.tick + 120;
        let mut recorded = Recorded::default();
        if jumped {
            live.tick = (-before).max(tick - most);
            live.follow(device, p, focus, ahead, true, &mut recorded);
        } else if tick > live.tick {
            live.tick = live.tick.max(tick - CATCH_UP);
            live.follow(device, p, focus, ahead, false, &mut recorded);
        }
        if let Some(foot) = &mut live.foot {
            foot.watch(scene.camera_pos, jumped);
            let uniform = foot.uniform();
            queue.write_buffer(&live.foot_uniform, 0, bytemuck::bytes_of(&uniform));
        }
        // With a box to step a tick is a good deal longer.
        let per_tick = if live.foot.is_some() { 2 } else { 7 };
        let ran = tick > live.tick;
        while live.tick < tick - 1 {
            live.step(device, p, live.tick, &mut recorded);
            live.tick += 1;
            if recorded.slots() > BATCH as usize * per_tick {
                std::mem::take(&mut recorded).submit(gpu, &p.uniforms);
            }
        }
        if jumped && !recorded.is_empty() {
            std::mem::take(&mut recorded).submit(gpu, &p.uniforms);
        }
        if jumped {
            live.keep(device, encoder, false);
        }
        if ran {
            live.step(device, p, live.tick, &mut recorded);
            live.tick = tick;
        } else if again && live.grids[0].kept.is_some() {
            live.keep(device, encoder, true);
            live.step(device, p, live.tick - 1, &mut recorded);
        }

        // Where it's drawn.
        let grids = live.layers();
        let surface = SurfaceUniform {
            grids,
            info: [
                time.rem_euclid(4096.0) as f32,
                live.source.level,
                live.grids.len() as f32,
                // Whether the eye may be under it.
                f32::from(u8::from(scene.camera_pos.y < live.source.level + 0.6)),
            ],
            lake: live.source.lake,
        };
        queue.write_buffer(&p.draw.uniform, 0, bytemuck::bytes_of(&surface));
        let tiles = TilesUniform {
            planes: frustum_planes(scene.view_proj).map(|q| q.to_array()),
            grids,
            eye: [focus.x, focus.y, 0.0, 0.0],
        };
        queue.write_buffer(&p.tiles, 0, bytemuck::bytes_of(&tiles));
        let args: Vec<[i32; 5]> = (0..LAYERS as i32).map(|k| [384, 0, 0, 81 * k, 0]).collect();
        queue.write_buffer(&p.draw.args, 0, bytemuck::cast_slice(&args));
        recorded.encode(queue, &p.uniforms, encoder, Some(timer));
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("weft-river-pass"),
            timestamp_writes: timer.compute_pass(Mark::WaterSim),
        });
        for layer in 0..live.grids.len() as u32 {
            live.encode_publish(device, queue, p, &mut pass, layer);
        }
        if first {
            live.encode_publish(device, queue, p, &mut pass, LAYERS - 1);
        }
        pass.set_pipeline(&p.pick);
        pass.set_bind_group(0, &p.pick_group, &[]);
        pass.dispatch_workgroups(N / 64, N / 64, LAYERS);
        drop(pass);
        let foot = live.foot.as_ref().map(|f| f.solver.view());
        Ok(Some((p.draw.clone(), foot)))
    }
}
