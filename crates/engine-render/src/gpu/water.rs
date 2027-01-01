//! Bodies of water (ADR-0111): each `FluidVolume`'s waves, ripples and
//! optics as water.wgsl draws them, in the see-through pass, and the wet
//! band it leaves on what stands in it.

use std::sync::Arc;

use engine_core::{
    mouths_in, FluidProfile, FluidVolume, Mouth, Transform, WaterRipples, Wave, CHOP_COUNT,
    MAX_MOUTHS, WAVE_COUNT,
};
use glam::{Mat4, Vec3};

use super::extract::ExtractedScene;
use super::lighting::Lights;
use super::pipelines::{build_pipeline, Overrides};
use super::rivers::RiverDraw;
use super::streams::{ExtractedStream, StreamMesh, StreamVertex, VERTEX_ATTRIBUTES};
use super::timing::{GpuTimer, Mark};
use super::uniforms::GpuDecal;
use super::{GpuQueue, HDR_FORMAT};
use crate::batch::{frustum_planes, WorldBounds};
use crate::drawables::MainPass;

/// water.wgsl's `GRID`: cells from the middle of the mesh to its edge.
const GRID: u32 = 128;
const SIDE: u32 = 2 * GRID + 1;

/// `Water` of water_waves.wgsl.
#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct WaterUniform {
    view_proj: [[f32; 4]; 4],
    inverse_view_proj: [[f32; 4]; 4],
    eye: [f32; 4],
    center: [f32; 4],
    extent: [f32; 4],
    waves: [[f32; 4]; WAVE_COUNT],
    chops: [[f32; 4]; CHOP_COUNT],
    absorb: [f32; 4],
    scatter: [f32; 4],
    look: [f32; 4],
    more: [f32; 4],
    ripples: [f32; 4],
    sun: [f32; 4],
    flow: [f32; 4],
    phases: [f32; 4],
    mouths: [[f32; 4]; 2 * MAX_MOUTHS],
}

/// A volume in the frame.
pub(super) struct ExtractedWater {
    pub(super) entity: hecs::Entity,
    pub(super) volume: FluidVolume,
    pub(super) center: Vec3,
    pub(super) fluid: FluidProfile,
    pub(super) ripples: Option<WaterRipples>,
    /// Where streams run into it.
    pub(super) mouths: Vec<Mouth>,
    /// Seconds into the sim.
    pub(super) time: f64,
}

/// water_waves.wgsl's `FLOW_TURN`.
const FLOW_TURN: f64 = 2.4;

/// `Water::phases` at `time`: how far each phase is through its turn, and
/// which turn of 64 that is.
fn phases(time: f64) -> [f32; 4] {
    let [a, b] = [time / FLOW_TURN, time / FLOW_TURN + 0.5];
    let turn = |t: f64| t.floor().rem_euclid(64.0) as f32;
    [
        a.rem_euclid(1.0) as f32,
        b.rem_euclid(1.0) as f32,
        turn(a),
        turn(b),
    ]
}

/// `Water::mouths`.
fn mouth_rows(mouths: &[Mouth]) -> [[f32; 4]; 2 * MAX_MOUTHS] {
    let mut rows = [[0.0; 4]; 2 * MAX_MOUTHS];
    for (row, m) in rows.as_chunks_mut::<2>().0.iter_mut().zip(mouths) {
        row[0] = [m.at.x, m.at.y, m.way.x, m.way.y];
        row[1] = [m.speed, m.width, m.plunge, 0.0];
    }
    rows
}

impl ExtractedWater {
    /// What it covers, waves and ripples included.
    fn bounds(&self) -> WorldBounds {
        let [x, depth, z] = self.volume.size;
        let over = self.volume.waves.bound() + 0.3;
        let extents = Vec3::new(x, depth + over, z) * 0.5;
        let center = self.center + Vec3::Y * ((over - depth) * 0.5);
        WorldBounds {
            sphere: (center, extents.length()),
            center,
            extents,
        }
    }

    /// Whether any of it can be in a view.
    pub(super) fn in_view(&self, view_proj: Mat4) -> bool {
        self.bounds().in_frustum(&frustum_planes(view_proj))
    }

    /// Whether `p` is on the same side of its surface as `eye`: over it,
    /// or under. What isn't is drawn before it.
    pub(super) fn beside(&self, eye: Vec3, p: Vec3) -> bool {
        (eye.y >= self.center.y) == (p.y >= self.center.y)
    }

    /// The band over its surface it keeps wet, and what's under it soaked:
    /// a decal of its own kind, `wet_by`'s first case in pbr_fragment.wgsl.
    pub(super) fn wet_band(&self) -> Option<GpuDecal> {
        let band = self.volume.wet_shore;
        if band <= 0.0 || self.fluid.wet_darken <= 0.0 {
            return None;
        }
        let [x, depth, z] = self.volume.size;
        let (top, bottom) = (self.center.y + band * 1.6, self.center.y - depth);
        let half = Vec3::new(x * 0.5, (top - bottom) * 0.5, z * 0.5);
        let center = Vec3::new(self.center.x, (top + bottom) * 0.5, self.center.z);
        let row = |axis: usize| {
            let mut row = [0.0; 4];
            row[axis] = 1.0 / half[axis];
            row[3] = -center[axis] / half[axis];
            row
        };
        let edge = (self.fluid.ior - 1.0) / (self.fluid.ior + 1.0);
        Some(GpuDecal {
            rows: [row(0), row(1), row(2)],
            sphere: center.extend(half.length()).to_array(),
            up: [0.0, 1.0, 0.0, half.x.min(half.z)],
            body: [0.0; 4],
            dry: [0.0; 4],
            film: [0.0, 0.0, 0.0, edge * edge],
            surface: [
                self.fluid.wet_roughness.max(0.045),
                self.fluid.wet_darken,
                1.0,
                0.0,
            ],
            shape: [0.0, 0.0, 0.0, WET_BAND],
            look: [self.center.y, band, self.fluid.wet_smoothing, 0.0],
        })
    }

    pub(super) fn uniform(&self, scene: &ExtractedScene, height: u32) -> WaterUniform {
        let volume = &self.volume;
        let surface = volume.surface(self.center, self.time);
        let eye = scene.camera_pos;
        // From the camera, so a point on its near plane is exact wherever
        // in the world it is.
        let relative = scene.view_proj.as_dmat4() * glam::DMat4::from_translation(eye.as_dvec3());
        let waves = surface.waves.map(row);
        let steepest: f32 = surface
            .waves
            .iter()
            .map(|w| w.k.length() * w.amplitude)
            .sum();
        let chops = volume.waves.chops(self.time).map(row);
        let drift = volume.waves.drift(self.time);
        let [r, g, b] = self.fluid.absorption();
        let (origin, cell, cells) = match &self.ripples {
            Some(r) => (r.origin.map(|o| o as f32 * r.cell), r.cell, r.cells as f32),
            None => ([0.0; 2], 1.0, 0.0),
        };
        let sun = sun(&scene.lights);
        WaterUniform {
            view_proj: scene.view_proj.to_cols_array_2d(),
            inverse_view_proj: relative.inverse().as_mat4().to_cols_array_2d(),
            eye: eye
                .extend(2.0 / (scene.lod_scale * height as f32))
                .to_array(),
            center: self.center.extend(surface.bottom).to_array(),
            extent: [
                surface.half.x,
                surface.half.y,
                // Seven to the shortest wave.
                (volume.waves.length * 0.16 / 7.0).clamp(0.04, 0.6),
                volume.waves.bound() + 0.02,
            ],
            waves,
            chops,
            absorb: [r, g, b, self.fluid.ior],
            scatter: Vec3::from(self.fluid.color)
                .extend(volume.turbidity)
                .to_array(),
            look: [
                volume.shore_foam * self.fluid.foam,
                volume.crest_foam * self.fluid.foam,
                volume.reflections,
                volume.caustics,
            ],
            more: [self.fluid.wet_roughness, steepest, drift.x, drift.y],
            ripples: [origin[0], origin[1], cell, cells],
            sun,
            flow: [
                volume.current[0],
                volume.current[1],
                self.mouths.len() as f32,
                f32::from(u8::from(
                    volume.current != [0.0; 2] || !self.mouths.is_empty(),
                )),
            ],
            phases: phases(self.time),
            mouths: mouth_rows(&self.mouths),
        }
    }
}

/// Metres a stream's patterns run before they start again.
const RUN_PERIOD: f64 = 8192.0;

/// What stream.wgsl reads of a stream, for a frame `height` pixels high.
fn stream_uniform(s: &ExtractedStream, scene: &ExtractedScene, height: u32) -> WaterUniform {
    let eye = scene.camera_pos;
    let relative = scene.view_proj.as_dmat4() * glam::DMat4::from_translation(eye.as_dvec3());
    let [r, g, b] = s.fluid.absorption();
    let stream = &s.stream;
    WaterUniform {
        view_proj: scene.view_proj.to_cols_array_2d(),
        inverse_view_proj: relative.inverse().as_mat4().to_cols_array_2d(),
        eye: eye
            .extend(2.0 / (scene.lod_scale * height as f32))
            .to_array(),
        // Everything on screen is over it, for what it reflects.
        center: [s.origin.x, -1e6, s.origin.z, -1e6],
        extent: [
            s.length(),
            stream.speed,
            (s.time * f64::from(stream.speed)).rem_euclid(RUN_PERIOD) as f32,
            stream.depth,
        ],
        absorb: [r, g, b, s.fluid.ior],
        scatter: Vec3::from(s.fluid.color)
            .extend(stream.turbidity)
            .to_array(),
        look: [
            stream.chop,
            stream.foam * s.fluid.foam,
            stream.reflections,
            0.0,
        ],
        more: [s.fluid.wet_roughness, s.runs_into.unwrap_or(-1e6), 0.0, 0.0],
        sun: sun(&scene.lights),
        phases: phases(s.time),
        ..bytemuck::Zeroable::zeroed()
    }
}

/// What liquid.wgsl reads of a fluid by itself, for a frame `height`
/// pixels high.
pub(super) fn fluid_uniform(
    fluid: &FluidProfile,
    scene: &ExtractedScene,
    height: u32,
) -> WaterUniform {
    let eye = scene.camera_pos;
    let relative = scene.view_proj.as_dmat4() * glam::DMat4::from_translation(eye.as_dvec3());
    let [r, g, b] = fluid.absorption();
    WaterUniform {
        view_proj: scene.view_proj.to_cols_array_2d(),
        inverse_view_proj: relative.inverse().as_mat4().to_cols_array_2d(),
        eye: eye
            .extend(2.0 / (scene.lod_scale * height as f32))
            .to_array(),
        absorb: [r, g, b, fluid.ior],
        scatter: Vec3::from(fluid.color).extend(0.0).to_array(),
        more: [fluid.wet_roughness, 0.0, 0.0, 0.0],
        sun: sun(&scene.lights),
        ..bytemuck::Zeroable::zeroed()
    }
}

/// `GpuDecal::shape`'s `w` for [`ExtractedWater::wet_band`].
const WET_BAND: f32 = -2.0;

/// Toward the sun that casts shadows, and its index; -1 for none.
fn sun(lights: &Lights) -> [f32; 4] {
    let index = lights.uniforms.shadow_caster_index;
    match usize::try_from(index).ok().and_then(|i| lights.list.get(i)) {
        Some(light) => (-Vec3::from_slice(&light.pos_or_dir[..3]))
            .normalize_or(Vec3::Y)
            .extend(index as f32)
            .to_array(),
        None => [0.0, 1.0, 0.0, -1.0],
    }
}

/// A volume's own on the GPU.
struct Kept {
    uniform: wgpu::Buffer,
    texture: wgpu::Texture,
    group: wgpu::BindGroup,
    /// The ripples the texture holds: kept, so its address is theirs alone.
    holds: Option<Arc<[f32]>>,
}

/// A stream's own on the GPU.
struct KeptStream {
    kept: Kept,
    mesh: StreamMesh,
}

/// A stream ready to draw.
#[derive(Clone)]
pub(super) struct StreamDraw {
    group: wgpu::BindGroup,
    pipeline: wgpu::RenderPipeline,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    count: u32,
}

/// A volume ready to draw.
#[derive(Clone)]
pub(super) struct WaterDraw {
    group: wgpu::BindGroup,
    surface: wgpu::RenderPipeline,
    /// The water in front of a camera that may be in it.
    within: Option<wgpu::RenderPipeline>,
    /// Live water's tiles, drawn instead of the volume's own surface.
    river: Option<wgpu::Buffer>,
}

/// What draws live water, made when there is any.
struct RiverPipelines {
    layout: wgpu::BindGroupLayout,
    shader: wgpu::ShaderModule,
    pipeline_layout: wgpu::PipelineLayout,
    pipelines: std::collections::HashMap<(u32, bool, bool), [wgpu::RenderPipeline; 2]>,
    indices: wgpu::Buffer,
}

pub(super) struct WaterRenderer {
    layout: wgpu::BindGroupLayout,
    lights_layout: wgpu::BindGroupLayout,
    shader: wgpu::ShaderModule,
    pipeline_layout: wgpu::PipelineLayout,
    /// By samples, haze and clusters: the surface's, and the underwater
    /// view's.
    pipelines: std::collections::HashMap<(u32, bool, bool), [wgpu::RenderPipeline; 2]>,
    indices: wgpu::Buffer,
    kept: Vec<Kept>,
    stream_pipelines: std::collections::HashMap<(u32, bool, bool), wgpu::RenderPipeline>,
    streams: Vec<KeptStream>,
    river: Option<RiverPipelines>,
}

/// A wave as the shader has it.
fn row(w: Wave) -> [f32; 4] {
    [w.k.x, w.k.y, w.amplitude, w.phase]
}

fn layout_entries() -> [wgpu::BindGroupLayoutEntry; 2] {
    [
        uniform_entry(4),
        texture_entry(5, wgpu::TextureViewDimension::D2, false),
    ]
}

fn uniform_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn texture_entry(
    binding: u32,
    view_dimension: wgpu::TextureViewDimension,
    filterable: bool,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable },
            view_dimension,
            multisampled: false,
        },
        count: None,
    }
}

/// The shader of lakes and streams.
pub(super) fn water_source() -> String {
    [
        include_str!("../draw_bindings.wgsl"),
        include_str!("../shader.wgsl"),
        include_str!("../pbr_fragment.wgsl"),
        &include_str!("../see_through.wgsl").replace("@group(LIGHTS_GROUP)", "@group(2)"),
        WAVES_WGSL,
        include_str!("../water.wgsl"),
        include_str!("../stream.wgsl"),
    ]
    .concat()
}

/// The same with live water's surface (ADR-0116): its foam is carried by what the
/// water does, and its eye is under that.
fn river_source() -> String {
    let swap = |source: String, from: &str, to: &str| {
        assert!(source.contains(from), "water.wgsl has no `{from}`");
        source.replace(from, to)
    };
    let source = swap(
        water_source(),
        "carried_lace(world.xz, pixel)",
        "live_lace(world.xz, pixel)",
    );
    let source = swap(
        source,
        "ripples_at(p.xz).x - p.y",
        "ripples_at(p.xz).x + live_rise(p.xz) - p.y",
    );
    let source = swap(
        source,
        "mix(0.85, 0.97, shape.churn) * smoothstep(1.0 - amount, 1.3 - amount, pattern) * smoothstep(0.0, 0.25, amount)",
        "live_foam(amount, pattern)",
    );
    let source = swap(
        source,
        "let white = vec3<f32>(0.8);",
        "let white = vec3<f32>((0.40 + 0.46 * foam) * (0.62 + 0.55 * live_grain));",
    );
    let source = swap(source, "shallow)) * film;", "shallow)) * film * live_line;");
    // What it mirrors isn't looked for where it hardly mirrors: from
    // above, most of a stream.
    let source = swap(
        source,
        "fresnel > 0.015) {\n        mirrored = march(world + up * 0.01, r, true);",
        "fresnel > 0.03) {\n        mirrored = march(world + up * 0.01, r, true);\n        mirrored.a *= smoothstep(0.03, 0.06, fresnel);",
    );
    let source = swap(
        source,
        "const MARCH_STEPS: i32 = 36;",
        "const MARCH_STEPS: i32 = 18;",
    );
    source + include_str!("../river.wgsl")
}

impl RiverPipelines {
    fn new(
        (device, queue): (&wgpu::Device, &GpuQueue),
        lights_layout: &wgpu::BindGroupLayout,
    ) -> Self {
        let layers = wgpu::TextureViewDimension::D2Array;
        let mut entries = layout_entries().to_vec();
        entries.extend([
            uniform_entry(6),
            texture_entry(7, layers, false),
            texture_entry(8, layers, true),
            texture_entry(9, layers, true),
            wgpu::BindGroupLayoutEntry {
                binding: 10,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
        ]);
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("weft-river-surface-layout"),
            entries: &entries,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("weft-river-surface-shader"),
            source: wgpu::ShaderSource::Wgsl(river_source().into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("weft-river-surface-pipeline-layout"),
            bind_group_layouts: &[Some(&layout), None, Some(lights_layout)],
            immediate_size: 0,
        });
        let mut indices = Vec::with_capacity(384);
        for z in 0..8u32 {
            for x in 0..8 {
                let a = z * 9 + x;
                indices.extend([a, a + 9, a + 1, a + 1, a + 9, a + 10]);
            }
        }
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-river-indices"),
            size: 384 * 4,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&buffer, 0, bytemuck::cast_slice(&indices));
        Self {
            layout,
            shader,
            pipeline_layout,
            pipelines: Default::default(),
            indices: buffer,
        }
    }

    fn group(
        &self,
        device: &wgpu::Device,
        uniform: &wgpu::Buffer,
        ripples: &wgpu::Texture,
        draw: &RiverDraw,
    ) -> wgpu::BindGroup {
        let ripples = ripples.create_view(&wgpu::TextureViewDescriptor::default());
        let view = |binding, view| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(view),
        };
        let whole = |binding, buffer: &'_ wgpu::Buffer| (binding, buffer.clone());
        let buffers = [
            whole(4, uniform),
            whole(6, &draw.uniform),
            whole(10, &draw.list),
        ];
        let mut entries: Vec<_> = buffers
            .iter()
            .map(|(binding, buffer)| wgpu::BindGroupEntry {
                binding: *binding,
                resource: buffer.as_entire_binding(),
            })
            .collect();
        entries.extend([
            view(5, &ripples),
            view(7, &draw.heights),
            view(8, &draw.looks),
            view(9, &draw.flows),
        ]);
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("weft-river-surface-bind-group"),
            layout: &self.layout,
            entries: &entries,
        })
    }

    fn pipelines(&mut self, device: &wgpu::Device, pass: MainPass) -> [wgpu::RenderPipeline; 2] {
        let (layout, shader) = (&self.pipeline_layout, &self.shader);
        self.pipelines
            .entry((pass.samples, pass.haze, pass.clustered))
            .or_insert_with(|| {
                surface_pipelines(device, layout, shader, "vs_river", "fs_river", pass)
            })
            .clone()
    }
}

/// A surface's pipeline, and the underwater view's.
fn surface_pipelines(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    vertex: &str,
    fragment: &str,
    pass: MainPass,
) -> [wgpu::RenderPipeline; 2] {
    let build = |vertex, fragment, depth| {
        build_pipeline(
            device,
            "weft-water-pipeline",
            layout,
            shader,
            vertex,
            fragment,
            &[],
            HDR_FORMAT,
            None,
            None,
            Some(depth),
            pass.samples,
            Overrides {
                haze: pass.haze,
                see_through: true,
                clustered: pass.clustered,
                ..Overrides::default()
            },
        )
    };
    [
        build(vertex, fragment, (true, wgpu::CompareFunction::Less)),
        build(
            "vs_underwater",
            "fs_underwater",
            (false, wgpu::CompareFunction::Always),
        ),
    ]
}

const WAVES_WGSL: &str = include_str!("../water_waves.wgsl");

impl WaterRenderer {
    /// `lights_layout` is the see-through pass's.
    pub(super) fn new(
        device: &wgpu::Device,
        queue: &GpuQueue,
        lights_layout: &wgpu::BindGroupLayout,
    ) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("weft-water-layout"),
            entries: &layout_entries(),
        });
        let source = water_source();
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("weft-water-shader"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("weft-water-pipeline-layout"),
            bind_group_layouts: &[Some(&layout), None, Some(lights_layout)],
            immediate_size: 0,
        });
        let indices = grid_indices();
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-water-indices"),
            size: std::mem::size_of_val(&indices[..]) as u64,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&buffer, 0, bytemuck::cast_slice(&indices));
        Self {
            layout,
            lights_layout: lights_layout.clone(),
            shader,
            pipeline_layout,
            pipelines: Default::default(),
            indices: buffer,
            kept: Vec::new(),
            stream_pipelines: Default::default(),
            streams: Vec::new(),
            river: None,
        }
    }

    fn stream_pipeline(&mut self, device: &wgpu::Device, pass: MainPass) -> wgpu::RenderPipeline {
        self.stream_pipelines
            .entry((pass.samples, pass.haze, pass.clustered))
            .or_insert_with(|| {
                build_pipeline(
                    device,
                    "weft-stream-pipeline",
                    &self.pipeline_layout,
                    &self.shader,
                    "vs_stream",
                    "fs_stream",
                    &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<StreamVertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &VERTEX_ATTRIBUTES,
                    })],
                    HDR_FORMAT,
                    None,
                    None,
                    Some((true, wgpu::CompareFunction::Less)),
                    pass.samples,
                    Overrides {
                        haze: pass.haze,
                        see_through: true,
                        clustered: pass.clustered,
                        ..Overrides::default()
                    },
                )
            })
            .clone()
    }

    /// Readies stream `i` of `scene`'s for a frame `height` pixels high.
    pub(super) fn prepare_stream(
        &mut self,
        (device, queue): (&wgpu::Device, &GpuQueue),
        scene: &ExtractedScene,
        i: usize,
        pass: MainPass,
        height: u32,
    ) -> StreamDraw {
        // Those out of view before this one are made too: they're few.
        for stream in &scene.streams[self.streams.len().min(i)..=i] {
            if self.streams.len() > i {
                break;
            }
            let new = KeptStream {
                kept: self.keep(device, 1),
                mesh: StreamMesh::new(device, stream),
            };
            self.streams.push(new);
        }
        let stream = &scene.streams[i];
        if !self.streams[i].mesh.is_of(stream) {
            self.streams[i].mesh = StreamMesh::new(device, stream);
        }
        let uniform = stream_uniform(stream, scene, height);
        let pipeline = self.stream_pipeline(device, pass);
        let KeptStream { kept, mesh } = &self.streams[i];
        queue.write_buffer(&kept.uniform, 0, bytemuck::bytes_of(&uniform));
        StreamDraw {
            group: kept.group.clone(),
            pipeline,
            vertices: mesh.vertices.clone(),
            indices: mesh.indices.clone(),
            count: mesh.count,
        }
    }

    pub(super) fn encode_stream(
        pass: &mut wgpu::RenderPass,
        draw: &StreamDraw,
        lights: &wgpu::BindGroup,
    ) {
        pass.set_pipeline(&draw.pipeline);
        pass.set_bind_group(0, &draw.group, &[]);
        pass.set_bind_group(2, lights, &[]);
        pass.set_vertex_buffer(0, draw.vertices.slice(..));
        pass.set_index_buffer(draw.indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..draw.count, 0, 0..1);
    }

    fn pipelines(&mut self, device: &wgpu::Device, pass: MainPass) -> [wgpu::RenderPipeline; 2] {
        let (layout, shader) = (&self.pipeline_layout, &self.shader);
        self.pipelines
            .entry((pass.samples, pass.haze, pass.clustered))
            .or_insert_with(|| {
                surface_pipelines(device, layout, shader, "vs_water", "fs_water", pass)
            })
            .clone()
    }

    /// Readies volume `i` of `scene`'s for a frame `height` pixels high.
    pub(super) fn prepare(
        &mut self,
        (device, queue): (&wgpu::Device, &GpuQueue),
        scene: &ExtractedScene,
        i: usize,
        pass: MainPass,
        height: u32,
        river: Option<&RiverDraw>,
    ) -> WaterDraw {
        let water = &scene.waters[i];
        let cells = water.ripples.as_ref().map_or(1, |r| r.cells);
        if self.kept.len() <= i || self.kept[i].texture.width() != cells {
            let new = self.keep(device, cells);
            match self.kept.get_mut(i) {
                Some(kept) => *kept = new,
                // Volumes out of view before this one aren't drawn, and are
                // made when they are.
                None => {
                    while self.kept.len() < i {
                        let blank = self.keep(device, 1);
                        self.kept.push(blank);
                    }
                    self.kept.push(new);
                }
            }
        }
        let uniform = water.uniform(scene, height);
        let kept = &mut self.kept[i];
        queue.write_buffer(&kept.uniform, 0, bytemuck::bytes_of(&uniform));
        if let Some(ripples) = &water.ripples {
            let held = kept.holds.as_ref();
            if !held.is_some_and(|h| Arc::ptr_eq(h, &ripples.heights)) {
                let texels = ripple_texels(ripples);
                queue.write_texture(
                    kept.texture.as_image_copy(),
                    bytemuck::cast_slice(&texels),
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(cells * 16),
                        rows_per_image: None,
                    },
                    kept.texture.size(),
                );
                kept.holds = Some(ripples.heights.clone());
            }
        }
        let (group, [surface, within]) = match river {
            None => (kept.group.clone(), self.pipelines(device, pass)),
            Some(draw) => {
                let (uniform, texture) = (kept.uniform.clone(), kept.texture.clone());
                let river = self.river.get_or_insert_with(|| {
                    RiverPipelines::new((device, queue), &self.lights_layout)
                });
                (
                    river.group(device, &uniform, &texture, draw),
                    river.pipelines(device, pass),
                )
            }
        };
        // The near plane's corners are the farthest of it from the eye.
        let reach = scene.near_far[0] * 4.0;
        let bounds = water.bounds();
        let off = (scene.camera_pos - bounds.center).abs() - bounds.extents;
        WaterDraw {
            group,
            surface,
            within: (off.max_element() < reach).then_some(within),
            river: river.map(|r| r.args.clone()),
        }
    }

    fn keep(&self, device: &wgpu::Device, cells: u32) -> Kept {
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-water-uniform"),
            size: std::mem::size_of::<WaterUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("weft-water-ripples"),
            size: wgpu::Extent3d {
                width: cells,
                height: cells,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("weft-water-bind-group"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(
                        &texture.create_view(&wgpu::TextureViewDescriptor::default()),
                    ),
                },
            ],
        });
        Kept {
            uniform,
            texture,
            group,
            holds: None,
        }
    }

    /// Draws one: the water before the camera, if it's in it, then the
    /// surface.
    pub(super) fn encode(
        &self,
        pass: &mut wgpu::RenderPass,
        draw: &WaterDraw,
        lights: &wgpu::BindGroup,
        timer: &GpuTimer,
    ) {
        pass.set_bind_group(0, &draw.group, &[]);
        pass.set_bind_group(2, lights, &[]);
        if let Some(within) = &draw.within {
            pass.set_pipeline(within);
            pass.draw(0..3, 0..1);
        }
        pass.set_pipeline(&draw.surface);
        if let Some(args) = &draw.river {
            let river = self.river.as_ref().expect("made with it");
            pass.set_index_buffer(river.indices.slice(..), wgpu::IndexFormat::Uint32);
            timer.span(pass, Mark::WaterSurface, |pass| {
                // The finest grid's first: it's the nearest.
                for k in 0..args.size() / 20 {
                    pass.draw_indexed_indirect(args, k * 20);
                }
            });
            return;
        }
        pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..6 * (SIDE - 1) * (SIDE - 1), 0, 0..1);
    }
}

fn grid_indices() -> Vec<u32> {
    let mut indices = Vec::with_capacity((6 * (SIDE - 1) * (SIDE - 1)) as usize);
    for z in 0..SIDE - 1 {
        for x in 0..SIDE - 1 {
            let a = z * SIDE + x;
            let (b, c, d) = (a + 1, a + SIDE, a + SIDE + 1);
            indices.extend([a, c, b, b, c, d]);
        }
    }
    indices
}

/// Each cell's height, and its slopes from its neighbours'.
fn ripple_texels(ripples: &WaterRipples) -> Vec<[f32; 4]> {
    let n = ripples.cells as usize;
    let h = &ripples.heights;
    let across = 0.5 / ripples.cell;
    let mut texels = Vec::with_capacity(n * n);
    for z in 0..n {
        for x in 0..n {
            let at = |x: usize, z: usize| h[z * n + x];
            let (left, right) = (at(x.saturating_sub(1), z), at((x + 1).min(n - 1), z));
            let (back, front) = (at(x, z.saturating_sub(1)), at(x, (z + 1).min(n - 1)));
            texels.push([
                at(x, z),
                (right - left) * across,
                (front - back) * across,
                0.0,
            ]);
        }
    }
    texels
}

/// The scene's volumes to draw, by entity, checked.
pub(super) fn extract(
    world: &hecs::World,
    fluids: &engine_core::Fluids,
    streams: &[ExtractedStream],
    time: f64,
) -> Result<Vec<ExtractedWater>, crate::error::RenderError> {
    use crate::error::RenderError;
    let mut found: Vec<_> = world
        .query::<(&FluidVolume, &Transform, Option<&WaterRipples>)>()
        .iter()
        .map(|(e, (v, t, r))| (e, v.clone(), *t, r.cloned()))
        .collect();
    found.sort_by_key(|(e, ..)| e.to_bits());
    let mut waters = Vec::new();
    for (entity, volume, transform, ripples) in found {
        let fluid = super::fluids::profile(fluids, entity, &volume.fluid)?.clone();
        volume
            .validate()
            .and_then(|()| FluidVolume::validate_transform(&transform))
            .map_err(|reason| RenderError::InvalidWater {
                entity: format!("{entity:?}"),
                reason,
            })?;
        if volume.visible {
            let half = glam::Vec2::new(volume.size[0], volume.size[2]) * 0.5;
            let courses = streams.iter().map(|s| &s.course);
            waters.push(ExtractedWater {
                entity,
                mouths: mouths_in(courses, transform.position, half),
                center: transform.position,
                // Loaded from a dump, a summary: nothing to draw.
                ripples: ripples.filter(|_| volume.ripples.strength > 0.0),
                volume,
                fluid,
                time,
            });
        }
    }
    Ok(waters)
}

#[cfg(test)]
mod tests {
    use super::super::RenderContext;
    use super::*;
    use engine_core::{WaterSurface, Waves};
    use glam::Vec2;
    use wgpu::util::DeviceExt;

    /// The GPU's `wave_height` at `points`, of `surface`'s waves, all of
    /// them carried.
    fn on_the_gpu(surface: &WaterSurface, points: &[Vec2]) -> Vec<f32> {
        let uniform = WaterUniform {
            waves: surface.waves.map(row),
            ..bytemuck::Zeroable::zeroed()
        };
        let heights = worked_out(&uniform, "vec2<f32>(wave_height(p, 0.0), 0.0)", points);
        heights.iter().map(|h| h.x).collect()
    }

    /// The GPU's `expression` of each `p` of `points`, with `uniform` the
    /// water.
    fn worked_out(uniform: &WaterUniform, expression: &str, points: &[Vec2]) -> Vec<Vec2> {
        worked_out_on(&context(), uniform, expression, points)
    }

    fn context() -> RenderContext {
        RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap()
    }

    fn worked_out_on(
        ctx: &RenderContext,
        uniform: &WaterUniform,
        expression: &str,
        points: &[Vec2],
    ) -> Vec<Vec2> {
        let (device, queue) = (ctx.device(), ctx.queue());
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(
                format!(
                    "{WAVES_WGSL}
                    @group(0) @binding(0) var<storage, read_write> points: array<vec2<f32>>;
                    @compute @workgroup_size(64)
                    fn main(@builtin(global_invocation_id) id: vec3<u32>) {{
                        if (id.x < arrayLength(&points)) {{
                            let p = points[id.x];
                            points[id.x] = {expression};
                        }}
                    }}"
                )
                .into(),
            ),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let water = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::bytes_of(uniform),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let flat: Vec<[f32; 2]> = points.iter().map(|p| p.to_array()).collect();
        let held = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(&flat),
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        });
        let back = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: held.size(),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: held.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: water.as_entire_binding(),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bind, &[]);
            pass.dispatch_workgroups(points.len().div_ceil(64) as u32, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&held, 0, &back, 0, held.size());
        queue.submit([encoder.finish()]);
        back.slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let view = back.slice(..).get_mapped_range().unwrap();
        let rows: &[[f32; 2]] = bytemuck::cast_slice(&view);
        rows.iter().copied().map(Vec2::from).collect()
    }

    #[test]
    fn the_waves_drawn_are_the_ones_bodies_float_on() {
        let mut volume = FluidVolume::new("water", [200.0, 5.0, 200.0]);
        volume.waves = Waves {
            height: 0.6,
            length: 7.0,
            ..Waves::default()
        };
        let points: Vec<Vec2> = (0..1000)
            .map(|i| Vec2::new((i % 37) as f32 * 4.7 - 85.0, (i / 37) as f32 * 6.1 - 80.0))
            .collect();
        // Right away, and after a day of it: the phase never loses its
        // place.
        for time in [0.0, 12.35, 86_400.0] {
            let surface = volume.surface(Vec3::new(0.0, 1.5, 0.0), time);
            let drawn = on_the_gpu(&surface, &points);
            let mut highest = 0.0f32;
            for (p, h) in points.iter().zip(drawn) {
                let here = surface.at(p.x, p.y).height - 1.5;
                assert!((here - h).abs() < 1e-3, "at {p} {time} s: {here} {h}");
                highest = highest.max(here);
            }
            assert!(highest > 0.1, "{highest}");
        }
    }

    #[test]
    fn the_current_drawn_is_the_one_things_drift_in() {
        let mouths = [
            Mouth {
                at: Vec2::new(3.0, -8.0),
                height: 0.0,
                way: Vec2::new(0.6, 0.8),
                speed: 2.4,
                width: 3.0,
                plunge: 0.9,
            },
            Mouth {
                at: Vec2::new(-6.0, 2.0),
                height: 0.0,
                way: Vec2::new(1.0, 0.0),
                speed: 1.0,
                width: 1.5,
                plunge: 0.0,
            },
        ];
        let current = Vec2::new(0.3, -0.1);
        let uniform = WaterUniform {
            flow: [current.x, current.y, 2.0, 1.0],
            mouths: mouth_rows(&mouths),
            ..bytemuck::Zeroable::zeroed()
        };
        let points: Vec<Vec2> = (0..600)
            .map(|i| Vec2::new((i % 30) as f32 - 14.5, (i / 30) as f32 * 1.3 - 12.0))
            .collect();
        let mut fastest = 0.0f32;
        for (p, drawn) in points
            .iter()
            .zip(worked_out(&uniform, "water_flow(p)", &points))
        {
            let goes = mouths.iter().fold(current, |sum, m| sum + m.flow(*p));
            assert!((goes - drawn).length() < 1e-4, "at {p}: {goes} {drawn}");
            fastest = fastest.max(goes.length());
        }
        assert!(fastest > 1.5, "{fastest}");
    }

    /// Two phases, one always showing: each slides at the flow's own speed,
    /// never by more than half a turn's flow, and starts again only where
    /// it isn't seen.
    #[test]
    fn a_carried_pattern_never_jumps_or_is_drawn_out() {
        let flow = Vec2::new(1.5, 0.0);
        let ctx = context();
        let at = |time: f64| {
            let uniform = WaterUniform {
                phases: phases(time),
                ..bytemuck::Zeroable::zeroed()
            };
            // p.x is the phase asked of; answers how far it has slid and
            // how much of it shows.
            let expression = "flow_phase(i32(p.x), vec2<f32>(1.5, 0.0)).xw";
            let rows = worked_out_on(&ctx, &uniform, expression, &[Vec2::ZERO, Vec2::X]);
            [rows[0], rows[1]]
        };
        let step = 1.0 / 20.0;
        for start in [0.0, 86_400.0] {
            let mut before = at(start);
            for tick in 1..=60 {
                let now = at(start + f64::from(tick) * step);
                let shown: f32 = now.iter().map(|p| p.y).sum();
                assert!((shown - 1.0).abs() < 1e-3, "{shown}");
                for (b, n) in before.iter().zip(now) {
                    assert!(n.x.abs() <= flow.x * FLOW_TURN as f32 * 0.5 + 1e-3);
                    let slid = n.x - b.x;
                    let as_it_flows = (slid - flow.x * step as f32).abs() < 2e-2;
                    let unseen = b.y.max(n.y) < 0.06;
                    assert!(as_it_flows || unseen, "{b} {n}");
                    assert!((n.y - b.y).abs() < 0.06, "{b} {n}");
                }
                before = now;
            }
        }
    }
}
