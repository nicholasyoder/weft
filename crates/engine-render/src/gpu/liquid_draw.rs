//! Draws liquids (liquid.rs, ADR-0117): their particles as one thick surface, found
//! on screen. Every particle is drawn as an ellipsoid into a depth and a
//! thickness, the lake's own surface is laid into the same depth, a
//! narrow-range filter smooths the two into one, and liquid.wgsl shades
//! that in the see-through pass.

use glam::{Mat4, Vec3};

use super::extract::ExtractedScene;
use super::liquid::{LiquidView, DRAWN};
use super::pipelines::{build_pipeline, Overrides};
use super::timing::{GpuTimer, Mark};
use super::water::WaterUniform;
use super::{GpuQueue, HDR_FORMAT};
use crate::drawables::MainPass;

/// `Splat` of liquid_splat.wgsl.
#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct SplatUniform {
    view_proj: [[f32; 4]; 4],
    eye: [f32; 4],
    forward: [f32; 4],
    right: [f32; 4],
    up: [f32; 4],
    low: [f32; 4],
    n: [i32; 4],
    look: [f32; 4],
    rect: [i32; 4],
}

/// What a liquid looks like, beside its `WaterUniform`.
pub(super) struct Look {
    pub(super) opacity: f32,
    /// Metres in which its own color shows; for a fall, its pool's level.
    pub(super) body: f32,
    pub(super) foam: f32,
}

const FRONT: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;
const BODY: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const THICKNESS: wgpu::TextureFormat = wgpu::TextureFormat::Rg16Float;
const SURFACE: wgpu::TextureFormat = wgpu::TextureFormat::Rg32Float;
const NEAREST: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// Targets of the frame's size.
struct Targets {
    size: (u32, u32),
    front: wgpu::TextureView,
    body: wgpu::TextureView,
    nearest: wgpu::TextureView,
    thickness: wgpu::TextureView,
    surfaces: [wgpu::TextureView; 2],
}

/// A liquid's own on the GPU.
struct Kept {
    splat: wgpu::Buffer,
    water: wgpu::Buffer,
    look: wgpu::Buffer,
    /// What draws its particles, out of the solver's counts.
    args: wgpu::Buffer,
}

/// A liquid ready to draw.
pub(super) struct LiquidDraw {
    view: LiquidView,
    splat: wgpu::BindGroup,
    particles: wgpu::BindGroup,
    merge: wgpu::BindGroup,
    filters: [wgpu::BindGroup; 2],
    shade: wgpu::BindGroup,
    pipeline: wgpu::RenderPipeline,
    sprays: Option<[wgpu::RenderPipeline; 2]>,
    args: wgpu::Buffer,
    rect: [u32; 4],
    size: (u32, u32),
}

pub(super) struct LiquidRenderer {
    splat_layout: wgpu::BindGroupLayout,
    particle_layout: wgpu::BindGroupLayout,
    /// Particles and parcels: the front, and the thickness.
    fronts: [wgpu::RenderPipeline; 2],
    thicknesses: [wgpu::RenderPipeline; 2],
    filter_layout: wgpu::BindGroupLayout,
    filters: [wgpu::ComputePipeline; 5],
    shade_layout: wgpu::BindGroupLayout,
    shade_pipeline_layout: wgpu::PipelineLayout,
    shader: wgpu::ShaderModule,
    shades: std::collections::HashMap<(u32, bool, bool), wgpu::RenderPipeline>,
    /// What draws drops by themselves: a fall's and a stream's, and its
    /// pool's.
    spray_pipeline_layout: wgpu::PipelineLayout,
    spray: wgpu::ShaderModule,
    sprays: std::collections::HashMap<(u32, bool, bool), [wgpu::RenderPipeline; 2]>,
    ripples: wgpu::TextureView,
    targets: Option<Targets>,
    kept: Vec<Kept>,
}

fn texture(
    binding: u32,
    visibility: wgpu::ShaderStages,
    filterable: bool,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn buffer(
    binding: u32,
    visibility: wgpu::ShaderStages,
    ty: wgpu::BufferBindingType,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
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

impl LiquidRenderer {
    pub(super) fn new(device: &wgpu::Device, lights_layout: &wgpu::BindGroupLayout) -> Self {
        use wgpu::ShaderStages as Stages;
        let uniform = wgpu::BufferBindingType::Uniform;
        let read = wgpu::BufferBindingType::Storage { read_only: true };
        let layout_of = |entries: &[wgpu::BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("weft-liquid-draw-layout"),
                entries,
            })
        };
        let pipeline_layout = |groups: &[Option<&wgpu::BindGroupLayout>]| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-liquid-draw-pipeline-layout"),
                bind_group_layouts: groups,
                immediate_size: 0,
            })
        };
        let module = |source: String| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("weft-liquid-draw-shader"),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            })
        };
        let splat_layout = layout_of(&[buffer(0, Stages::VERTEX_FRAGMENT, uniform)]);
        let particle_layout = layout_of(&[
            buffer(0, Stages::VERTEX, read),
            buffer(1, Stages::VERTEX, read),
            buffer(2, Stages::VERTEX, read),
            buffer(3, Stages::VERTEX, read),
            texture(4, Stages::FRAGMENT, false),
        ]);
        let splats = module(include_str!("../liquid_splat.wgsl").to_string());
        let splat_pipeline_layout = pipeline_layout(&[Some(&splat_layout), Some(&particle_layout)]);
        let splat = |vertex: &str, front: bool| {
            let add = wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            };
            let target = |format, blend| {
                Some(wgpu::ColorTargetState {
                    format,
                    blend,
                    write_mask: wgpu::ColorWrites::ALL,
                })
            };
            let fronts = [target(FRONT, None), target(BODY, None)];
            let blend = wgpu::BlendState {
                color: add,
                alpha: add,
            };
            let thickness = [target(THICKNESS, Some(blend))];
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("weft-liquid-splat-pipeline"),
                layout: Some(&splat_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &splats,
                    entry_point: Some(vertex),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: front.then_some(wgpu::DepthStencilState {
                    format: NEAREST,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Less),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &splats,
                    entry_point: Some(if front { "fs_front" } else { "fs_thickness" }),
                    compilation_options: Default::default(),
                    targets: if front { &fronts } else { &thickness },
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let filter_layout = layout_of(&[
            buffer(0, Stages::COMPUTE, uniform),
            texture(1, Stages::COMPUTE, false),
            texture(2, Stages::COMPUTE, false),
            texture(3, Stages::COMPUTE, false),
            texture(4, Stages::COMPUTE, false),
            texture(5, Stages::COMPUTE, false),
            wgpu::BindGroupLayoutEntry {
                binding: 6,
                visibility: Stages::COMPUTE,
                ty: wgpu::BindingType::StorageTexture {
                    access: wgpu::StorageTextureAccess::WriteOnly,
                    format: SURFACE,
                    view_dimension: wgpu::TextureViewDimension::D2,
                },
                count: None,
            },
        ]);
        let filter = module(include_str!("../liquid_filter.wgsl").to_string());
        let filter_pipeline_layout = pipeline_layout(&[Some(&filter_layout)]);
        let filters = [
            ("merge", 1.0),
            ("across", 3.0),
            ("down", 3.0),
            ("across", 1.0),
            ("down", 1.0),
        ];
        let filters = filters.map(|(entry, stride)| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("weft-liquid-filter-pipeline"),
                layout: Some(&filter_pipeline_layout),
                module: &filter,
                entry_point: Some(entry),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &[("STRIDE", stride)],
                    ..Default::default()
                },
                cache: None,
            })
        });
        let shade_layout = layout_of(&[
            buffer(4, Stages::VERTEX_FRAGMENT, uniform),
            texture(5, Stages::VERTEX_FRAGMENT, false),
            texture(16, Stages::FRAGMENT, false),
            texture(17, Stages::FRAGMENT, false),
            texture(18, Stages::FRAGMENT, true),
            texture(20, Stages::FRAGMENT, false),
            buffer(19, Stages::FRAGMENT, uniform),
            buffer(21, Stages::VERTEX_FRAGMENT, uniform),
        ]);
        let shader = module(super::water::water_source() + include_str!("../liquid.wgsl"));
        let spray = module(super::water::water_source() + include_str!("../liquid_spray.wgsl"));
        Self {
            fronts: [splat("vs_particle", true), splat("vs_parcel", true)],
            thicknesses: [splat("vs_particle", false), splat("vs_parcel", false)],
            splat_layout,
            filter_layout,
            filters,
            shade_pipeline_layout: pipeline_layout(&[
                Some(&shade_layout),
                None,
                Some(lights_layout),
            ]),
            spray_pipeline_layout: pipeline_layout(&[
                Some(&shade_layout),
                Some(&particle_layout),
                Some(lights_layout),
            ]),
            particle_layout,
            shade_layout,
            shader,
            spray,
            shades: Default::default(),
            sprays: Default::default(),
            ripples: target(
                device,
                (1, 1),
                wgpu::TextureFormat::Rgba32Float,
                wgpu::TextureUsages::empty(),
            ),
            targets: None,
            kept: Vec::new(),
        }
    }

    fn ensure_targets(&mut self, device: &wgpu::Device, size: (u32, u32)) {
        if self.targets.as_ref().is_some_and(|t| t.size == size) {
            return;
        }
        let drawn = wgpu::TextureUsages::RENDER_ATTACHMENT;
        let make = |format, usage| target(device, size, format, usage);
        let half = (size.0.div_ceil(2), size.1.div_ceil(2));
        self.targets = Some(Targets {
            size,
            front: make(FRONT, drawn),
            body: make(BODY, drawn),
            nearest: make(NEAREST, drawn),
            thickness: target(device, half, THICKNESS, drawn),
            surfaces: [(); 2].map(|()| make(SURFACE, wgpu::TextureUsages::STORAGE_BINDING)),
        });
    }

    fn shade_pipeline(&mut self, device: &wgpu::Device, pass: MainPass) -> wgpu::RenderPipeline {
        let (layout, shader) = (&self.shade_pipeline_layout, &self.shader);
        self.shades
            .entry((pass.samples, pass.haze, pass.clustered))
            .or_insert_with(|| {
                build_pipeline(
                    device,
                    "weft-liquid-pipeline",
                    layout,
                    shader,
                    "vs_underwater",
                    "fs_liquid",
                    &[],
                    HDR_FORMAT,
                    Some(super::see_through::OVER),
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

    fn spray_pipelines(
        &mut self,
        device: &wgpu::Device,
        pass: MainPass,
    ) -> [wgpu::RenderPipeline; 2] {
        let (layout, shader) = (&self.spray_pipeline_layout, &self.spray);
        self.sprays
            .entry((pass.samples, pass.haze, pass.clustered))
            .or_insert_with(|| {
                ["vs_spray", "vs_spray_particle"].map(|vertex| {
                    build_pipeline(
                        device,
                        "weft-liquid-spray-pipeline",
                        layout,
                        shader,
                        vertex,
                        "fs_spray",
                        &[],
                        HDR_FORMAT,
                        Some(super::see_through::OVER),
                        None,
                        Some((false, wgpu::CompareFunction::Less)),
                        pass.samples,
                        Overrides {
                            haze: pass.haze,
                            see_through: true,
                            clustered: pass.clustered,
                            ..Overrides::default()
                        },
                    )
                })
            })
            .clone()
    }

    /// Readies liquid `i` of the frame's. `behind` is the scene's depth
    /// with the lake's surface in it, `opaque` without.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare(
        &mut self,
        (device, queue): (&wgpu::Device, &GpuQueue),
        scene: &ExtractedScene,
        (i, liquid): (usize, &LiquidView),
        water: &WaterUniform,
        look: &Look,
        size: (u32, u32),
        pass: MainPass,
        [behind, opaque]: [&wgpu::TextureView; 2],
    ) -> LiquidDraw {
        self.ensure_targets(device, size);
        while self.kept.len() <= i {
            let uniform = |size: usize| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("weft-liquid-draw-uniform"),
                    size: size as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            };
            self.kept.push(Kept {
                splat: uniform(std::mem::size_of::<SplatUniform>()),
                water: uniform(std::mem::size_of::<WaterUniform>()),
                look: uniform(16),
                args: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("weft-liquid-draw-args"),
                    size: 16,
                    usage: wgpu::BufferUsages::INDIRECT | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
            });
        }
        let pipeline = self.shade_pipeline(device, pass);
        let sprays = (liquid.mode > 0).then(|| self.spray_pipelines(device, pass));
        let t = self.targets.as_ref().expect("ensured");
        let kept = &self.kept[i];
        let forward = Vec3::from_slice(&scene.lights.uniforms.shadow_forward[..3]);
        // Rows of the view's projection are the camera's own axes, scaled.
        let right = scene.view_proj.row(0).truncate().normalize();
        let up = scene.view_proj.row(1).truncate().normalize();
        let rect = rect(scene.view_proj, liquid, size);
        let substeps = if liquid.mode > 0 { 2.0 } else { 4.0 };
        let splat = SplatUniform {
            view_proj: scene.view_proj.to_cols_array_2d(),
            eye: scene.camera_pos.extend(scene.near_far[1]).to_array(),
            forward: forward
                .extend(0.5 * size.1 as f32 * scene.view_proj.row(1).truncate().length())
                .to_array(),
            right: right.extend(0.0).to_array(),
            // w: seconds a substep.
            up: up.extend(1.0 / (60.0 * substeps)).to_array(),
            low: liquid.low.extend(liquid.cell).to_array(),
            n: [liquid.n.x, liquid.n.y, liquid.n.z, liquid.mode],
            look: [
                liquid.spacing,
                if liquid.mode > 0 { 0.016 } else { 0.006 },
                // A box's are a quarter wider than they're apart.
                if liquid.mode > 0 { 1.0 } else { 0.122 },
                f32::from(u8::from(liquid.films)),
            ],
            rect: rect.map(|v| v as i32),
        };
        queue.write_buffer(&kept.splat, 0, bytemuck::bytes_of(&splat));
        queue.write_buffer(&kept.water, 0, bytemuck::bytes_of(water));
        let row = [look.opacity, look.body, look.foam, liquid.mode as f32];
        queue.write_buffer(&kept.look, 0, bytemuck::cast_slice(&row));
        let bind = |layout, entries: &[wgpu::BindGroupEntry]| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("weft-liquid-draw-bind-group"),
                layout,
                entries,
            })
        };
        let filter = |from: usize| {
            bind(
                &self.filter_layout,
                &[
                    whole(0, &kept.splat),
                    view(1, &t.front),
                    view(2, &t.body),
                    view(3, behind),
                    view(4, opaque),
                    view(5, &t.surfaces[from]),
                    view(6, &t.surfaces[1 - from]),
                ],
            )
        };
        LiquidDraw {
            splat: bind(&self.splat_layout, &[whole(0, &kept.splat)]),
            particles: bind(
                &self.particle_layout,
                &[
                    whole(0, &liquid.parts),
                    whole(1, &liquid.parcels),
                    whole(2, &liquid.ctl),
                    whole(3, &liquid.ex),
                    view(4, behind),
                ],
            ),
            merge: filter(1),
            filters: [filter(0), filter(1)],
            shade: bind(
                &self.shade_layout,
                &[
                    whole(4, &kept.water),
                    view(5, &self.ripples),
                    // Across and down leave it where they found it.
                    view(16, &t.surfaces[0]),
                    view(17, &t.front),
                    view(18, &t.thickness),
                    whole(19, &kept.look),
                    view(20, behind),
                    whole(21, &kept.splat),
                ],
            ),
            view: liquid.clone(),
            args: kept.args.clone(),
            pipeline,
            sprays,
            rect,
            size,
        }
    }

    /// Finds `draw`'s surface, before the pass it's shaded in.
    pub(super) fn find(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        draw: &LiquidDraw,
        timer: &GpuTimer,
    ) {
        let t = self.targets.as_ref().expect("prepared");
        let [x0, y0, x1, y1] = draw.rect;
        encoder.copy_buffer_to_buffer(&draw.view.ctl, DRAWN, &draw.args, 0, 16);
        let clear = wgpu::Operations {
            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
            store: wgpu::StoreOp::Store,
        };
        let attach = |view| {
            Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                depth_slice: None,
                ops: clear,
            })
        };
        for front in [true, false] {
            let colors = match front {
                true => vec![attach(&t.front), attach(&t.body)],
                false => vec![attach(&t.thickness)],
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("weft-liquid-splat-pass"),
                color_attachments: &colors,
                depth_stencil_attachment: front.then_some(wgpu::RenderPassDepthStencilAttachment {
                    view: &t.nearest,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: timer.pass(Mark::LiquidSurface),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            let pipelines = if front {
                &self.fronts
            } else {
                &self.thicknesses
            };
            pass.set_bind_group(0, &draw.splat, &[]);
            pass.set_bind_group(1, &draw.particles, &[]);
            if draw.view.mode == 0 {
                // As many as there are. (A pool's surface is the lake's own,
                // foam and all, and what's thrown up over it is spray.)
                pass.set_pipeline(&pipelines[0]);
                pass.draw_indirect(&draw.args, 0);
            } else {
                pass.set_pipeline(&pipelines[1]);
                pass.draw(0..6, 0..draw.view.falling);
            }
        }
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("weft-liquid-filter-pass"),
            timestamp_writes: timer.compute_pass(Mark::LiquidSurface),
        });
        let (x, y) = ((x1 - x0).div_ceil(8), (y1 - y0).div_ceil(8));
        let mut run = |pipeline: &wgpu::ComputePipeline, group| {
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.dispatch_workgroups(x, y, 1);
        };
        run(&self.filters[0], &draw.merge);
        for round in self.filters[1..].chunks(2) {
            run(&round[0], &draw.filters[0]);
            run(&round[1], &draw.filters[1]);
        }
    }

    pub(super) fn shade(pass: &mut wgpu::RenderPass, draw: &LiquidDraw, lights: &wgpu::BindGroup) {
        let [x0, y0, x1, y1] = draw.rect;
        let (width, height) = draw.size;
        pass.set_bind_group(0, &draw.shade, &[]);
        pass.set_bind_group(2, lights, &[]);
        if x1 > x0 && y1 > y0 {
            pass.set_scissor_rect(x0, y0, x1 - x0, y1 - y0);
            pass.set_pipeline(&draw.pipeline);
            pass.draw(0..3, 0..1);
            pass.set_scissor_rect(0, 0, width, height);
        }
        if let Some([parcels, particles]) = &draw.sprays {
            pass.set_bind_group(1, &draw.particles, &[]);
            pass.set_pipeline(parcels);
            pass.draw(0..6, 0..draw.view.parceled);
            if draw.view.mode == 2 {
                pass.set_pipeline(particles);
                pass.draw_indirect(&draw.args, 0);
            }
        }
    }
}

fn target(
    device: &wgpu::Device,
    (width, height): (u32, u32),
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("weft-liquid-target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | usage,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

/// The part of a frame of `size` a liquid can be in: low x, y, high x, y.
fn rect(view_proj: Mat4, liquid: &LiquidView, (width, height): (u32, u32)) -> [u32; 4] {
    let low = liquid.low;
    let high = low + liquid.n.as_vec3() * liquid.cell;
    let (mut from, mut to) = (glam::Vec2::MAX, glam::Vec2::MIN);
    for corner in 0..8 {
        let side = |bit: u32, a: f32, b: f32| if corner >> bit & 1 == 1 { b } else { a };
        let p = Vec3::new(
            side(0, low.x, high.x),
            side(1, low.y, liquid.top),
            side(2, low.z, high.z),
        );
        let clip = view_proj * p.extend(1.0);
        if clip.w < 0.05 {
            return [0, 0, width, height];
        }
        let at = glam::Vec2::new(clip.x / clip.w * 0.5 + 0.5, 0.5 - clip.y / clip.w * 0.5);
        from = from.min(at);
        to = to.max(at);
    }
    let size = glam::Vec2::new(width as f32, height as f32);
    let from = (from * size - 8.0).clamp(glam::Vec2::ZERO, size);
    let to = (to * size + 8.0).clamp(glam::Vec2::ZERO, size);
    [from.x as u32, from.y as u32, to.x as u32, to.y as u32]
}
