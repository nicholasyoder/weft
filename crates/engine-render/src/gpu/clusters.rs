//! Lights and decals by the part of the view they reach (ADR-0109): the
//! compute pass that fills the clusters the main and see-through passes'
//! fragments walk.

use glam::{Mat4, Vec3};

use super::cull::Grown;
use super::timing::{GpuTimer, Mark};
use super::uniforms::{GpuDecal, GpuLight, LightingUniforms, LIGHT_DIRECTIONAL};
use super::GpuQueue;

/// Clusters across, down and deep. Tiles are 40 pixels at 1280 by 720:
/// small enough that a splash of drops spreads over several.
pub(super) const GRID: [u32; 3] = [32, 18, 24];

/// Invocations in a workgroup, one a cluster.
const GROUP: u32 = 64;

/// The farthest slice's start over the nearest's end: 22 slices between,
/// each a third deeper than the last.
const DEPTH_RATIO: f32 = 512.0;

/// The camera a frame's clusters are cut from.
#[derive(Debug, Clone, Copy)]
pub(super) struct ClusterView {
    /// The world into the camera's space, looking down -z.
    pub(super) view: Mat4,
    pub(super) eye: Vec3,
    pub(super) near: f32,
    /// Half the view's width and height over its depth.
    pub(super) tan_half: [f32; 2],
}

/// `Params` in clusters.wgsl.
#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    eye: [f32; 4],
    right: [f32; 4],
    up: [f32; 4],
    forward: [f32; 4],
    grid: [u32; 4],
    counts: [u32; 4],
    slices: [f32; 4],
}

/// Whether a frame has anything to gain by clusters: a light with a place,
/// or a decal. The sun alone reaches everything.
pub(super) fn wanted(lights: &[GpuLight], decals: &[GpuDecal]) -> bool {
    !decals.is_empty() || lights.iter().any(|l| l.pos_or_dir[3] != LIGHT_DIRECTIONAL)
}

/// Lays out a frame's clusters: writes into `uniforms` how a fragment
/// finds its own, and returns what the compute pass reads.
fn lay_out(
    view: &ClusterView,
    (width, height): (u32, u32),
    lights: &[GpuLight],
    decals: &[GpuDecal],
    uniforms: &mut LightingUniforms,
) -> Params {
    let row = |i: usize| view.view.row(i).truncate();
    let (right, up, forward) = (row(0), row(1), -row(2));
    // How deep into the view anything reaches: past it there's only the
    // sun, so the slices end there.
    let depth =
        |p: [f32; 4], radius: f32| (Vec3::from_slice(&p[..3]) - view.eye).dot(forward) + radius;
    let placed = lights
        .iter()
        .filter(|l| l.pos_or_dir[3] != LIGHT_DIRECTIONAL);
    let reach = placed
        .map(|l| depth(l.pos_or_dir, l.range[0]))
        .chain(decals.iter().map(|d| depth(d.sphere, d.sphere[3])))
        .fold(0.0, f32::max);
    let first = view.near.max(reach / DEPTH_RATIO).max(1e-3);
    let last = reach.max(first * 2.0) * 1.001;
    // Slice 0 ends at `first`, and the last starts at `last`.
    let scale = (GRID[2] - 2) as f32 / (last / first).log2();
    let bias = 1.0 - first.log2() * scale;

    let words = |n: usize| (n as u32).div_ceil(32);
    let light_words = words(lights.len());
    let grid = [
        GRID[0],
        GRID[1],
        GRID[2],
        1 + light_words + words(decals.len()),
    ];
    uniforms.cluster_grid = grid;
    uniforms.cluster_scale = [
        GRID[0] as f32 / width as f32,
        GRID[1] as f32 / height as f32,
        scale,
        bias,
    ];
    uniforms.decal_count = [decals.len() as u32, light_words, 0, 0];
    let [half_width, half_height] = view.tan_half;
    Params {
        eye: view.eye.extend(half_width).to_array(),
        right: right.extend(half_height).to_array(),
        up: up.extend(0.0).to_array(),
        forward: forward.extend(0.0).to_array(),
        grid,
        counts: [lights.len() as u32, decals.len() as u32, light_words, 0],
        slices: [scale, bias, last, 0.0],
    }
}

/// The clusters, the decals they name and the pass that fills them.
pub(super) struct Clusters {
    /// Built on the first frame with something to put in them.
    pipeline: Option<wgpu::ComputePipeline>,
    params: wgpu::Buffer,
    /// Bindings 14 and 15 of the lighting group.
    pub(super) clusters: Grown,
    pub(super) decals: Grown,
}

impl Clusters {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let storage = wgpu::BufferUsages::STORAGE;
        Self {
            pipeline: None,
            params: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("weft-cluster-params"),
                size: std::mem::size_of::<Params>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            clusters: Grown::new(device, "weft-clusters", storage),
            decals: Grown::new(device, "weft-decals", storage),
        }
    }

    /// Writes a frame's decals, and with `by_cluster` lays its clusters out
    /// (`encode` fills them); without, its fragments loop over every light
    /// and decal. Returns whether a buffer was replaced, so the groups that
    /// bind it must be too.
    pub(super) fn write(
        &mut self,
        (device, queue): (&wgpu::Device, &GpuQueue),
        view: &ClusterView,
        size: (u32, u32),
        (lights, decals): (&[GpuLight], &[GpuDecal]),
        by_cluster: bool,
        uniforms: &mut LightingUniforms,
    ) -> bool {
        uniforms.decal_count = [decals.len() as u32, 0, 0, 0];
        let bytes: &[u8] = bytemuck::cast_slice(decals);
        let mut replaced = self.decals.fit(device, bytes.len() as u64);
        if !decals.is_empty() {
            queue.write_buffer(&self.decals.buffer, 0, bytes);
        }
        if by_cluster {
            let params = lay_out(view, size, lights, decals, uniforms);
            let words: u32 = params.grid.iter().product();
            replaced |= self.clusters.fit(device, u64::from(words) * 4);
            queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&params));
        }
        replaced
    }

    /// Fills the clusters `write` laid out.
    pub(super) fn encode(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        lights: &wgpu::Buffer,
        timer: &GpuTimer,
    ) {
        let pipeline = self.pipeline.get_or_insert_with(|| {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("weft-clusters"),
                source: wgpu::ShaderSource::Wgsl(include_str!("../clusters.wgsl").into()),
            });
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("weft-clusters"),
                layout: None,
                module: &module,
                entry_point: Some("fill"),
                compilation_options: Default::default(),
                cache: None,
            })
        });
        let buffers = [
            &self.params,
            lights,
            &self.decals.buffer,
            &self.clusters.buffer,
        ];
        let entries: Vec<_> = (0..)
            .zip(buffers)
            .map(|(binding, buffer)| wgpu::BindGroupEntry {
                binding,
                resource: buffer.as_entire_binding(),
            })
            .collect();
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("weft-clusters"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &entries,
        });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("weft-clusters"),
            timestamp_writes: timer.compute_pass(Mark::Clusters),
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(GRID.iter().product::<u32>().div_ceil(GROUP), 1, 1);
    }
}
