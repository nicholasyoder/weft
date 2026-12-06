use std::collections::HashMap;

use super::uniforms::ParticleInstance;
use super::{RenderContext, DEPTH_FORMAT, HDR_FORMAT};
use crate::components::{AlphaMode, MeshKind};
use crate::drawables::Drawable;
use crate::mesh::{SkinnedVertex, Vertex};

/// The pipelines that draw into the main HDR pass, built for one MSAA
/// sample count — a pipeline's sample count must match its attachments'.
#[derive(Clone)]
pub(super) struct MainPipelines {
    static_mesh: wgpu::RenderPipeline,
    skinned: wgpu::RenderPipeline,
    /// The same two, for `alpha_mode = "mask"` and `"blend"` materials
    /// (ADR-0048): only the fragment entry point differs.
    static_mask: wgpu::RenderPipeline,
    skinned_mask: wgpu::RenderPipeline,
    static_blend: wgpu::RenderPipeline,
    skinned_blend: wgpu::RenderPipeline,
    /// Double-sided materials' pipelines (ADR-0049), keyed by alpha mode
    /// and skinning: the same as the six above with no culling. Built on
    /// first use, since most scenes have no double-sided material.
    two_sided: HashMap<(AlphaMode, bool), wgpu::RenderPipeline>,
    /// Levels of detail while they crossfade (ADR-0068), keyed by alpha
    /// mode and double-sidedness: the same pipelines with a dithered
    /// fragment entry point. Built on first use, for the scenes that have
    /// levels. Never skinned.
    pub(super) faded: HashMap<(AlphaMode, bool), wgpu::RenderPipeline>,
    /// Impostors (ADR-0069): a card facing the camera, coverage and
    /// crossfade as sample masks. Built on first use.
    pub(super) impostor: Option<wgpu::RenderPipeline>,
    /// Terrain chunks (ADR-0070), whole and crossfading. Built on first
    /// use.
    terrain: Option<wgpu::RenderPipeline>,
    pub(super) terrain_faded: Option<wgpu::RenderPipeline>,
    pub(super) sky: wgpu::RenderPipeline,
    /// Additive billboards (ADR-0039), drawn after the sky.
    pub(super) particles: wgpu::RenderPipeline,
}

pub(super) fn vertex_layout() -> wgpu::VertexBufferLayout<'static> {
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<Vertex>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &[
            wgpu::VertexAttribute {
                offset: 0,
                shader_location: 0,
                format: wgpu::VertexFormat::Float32x3,
            },
            wgpu::VertexAttribute {
                offset: std::mem::size_of::<[f32; 3]>() as wgpu::BufferAddress,
                shader_location: 1,
                format: wgpu::VertexFormat::Float32x3,
            },
            wgpu::VertexAttribute {
                offset: (std::mem::size_of::<[f32; 3]>() * 2) as wgpu::BufferAddress,
                shader_location: 2,
                format: wgpu::VertexFormat::Float32x2,
            },
            wgpu::VertexAttribute {
                offset: (std::mem::size_of::<[f32; 3]>() * 2 + std::mem::size_of::<[f32; 2]>())
                    as wgpu::BufferAddress,
                shader_location: 3,
                format: wgpu::VertexFormat::Float32x4,
            },
        ],
    }
}

/// `ParticleInstance`, stepped once per instance: the six vertices of a
/// particle's quad come from `vertex_index` (ADR-0039).
fn particle_instance_layout() -> wgpu::VertexBufferLayout<'static> {
    const ATTRIBUTES: [wgpu::VertexAttribute; 2] =
        wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4];
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<ParticleInstance>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &ATTRIBUTES,
    }
}

pub(super) fn skinned_vertex_layout() -> wgpu::VertexBufferLayout<'static> {
    const JOINTS_OFFSET: wgpu::BufferAddress = (std::mem::size_of::<[f32; 3]>() * 2
        + std::mem::size_of::<[f32; 2]>())
        as wgpu::BufferAddress;
    const TANGENT_OFFSET: wgpu::BufferAddress = JOINTS_OFFSET
        + std::mem::size_of::<[u32; 4]>() as wgpu::BufferAddress
        + std::mem::size_of::<[f32; 4]>() as wgpu::BufferAddress;
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<SkinnedVertex>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &[
            wgpu::VertexAttribute {
                offset: 0,
                shader_location: 0,
                format: wgpu::VertexFormat::Float32x3,
            },
            wgpu::VertexAttribute {
                offset: std::mem::size_of::<[f32; 3]>() as wgpu::BufferAddress,
                shader_location: 1,
                format: wgpu::VertexFormat::Float32x3,
            },
            wgpu::VertexAttribute {
                offset: (std::mem::size_of::<[f32; 3]>() * 2) as wgpu::BufferAddress,
                shader_location: 2,
                format: wgpu::VertexFormat::Float32x2,
            },
            wgpu::VertexAttribute {
                offset: JOINTS_OFFSET,
                shader_location: 3,
                format: wgpu::VertexFormat::Uint32x4,
            },
            wgpu::VertexAttribute {
                offset: JOINTS_OFFSET + std::mem::size_of::<[u32; 4]>() as wgpu::BufferAddress,
                shader_location: 4,
                format: wgpu::VertexFormat::Float32x4,
            },
            wgpu::VertexAttribute {
                offset: TANGENT_OFFSET,
                shader_location: 5,
                format: wgpu::VertexFormat::Float32x4,
            },
        ],
    }
}

/// Shared by the static, skinned, and UI pipelines — those three
/// `RenderPipelineDescriptor`s are ~95% identical, differing only in the
/// params below. `depth` is `Some((write_enabled, compare))` for a pass with
/// a depth attachment, `None` for one without (the UI pass, which runs
/// after tone mapping against the output target alone). `sample_count` is
/// the main pass's MSAA count for the 3D pipelines and 1 for the UI pass
/// (ADR-0032). `fragment_entry_point` picks the alpha mode's entry point
/// for the 3D pipelines (ADR-0048). Everything else (the vertex entry point, `compilation_options`,
/// `write_mask`, `topology`/`front_face`, `depth_stencil.format`,
/// `stencil`/`bias` defaults, `multiview_mask`/`cache`) is the same across
/// all three call sites.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_pipeline(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    fragment_entry_point: &str,
    vertex_buffer_layout: wgpu::VertexBufferLayout,
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
    cull_mode: Option<wgpu::Face>,
    depth: Option<(bool, wgpu::CompareFunction)>,
    sample_count: u32,
    haze: bool,
) -> wgpu::RenderPipeline {
    // A main-pass pipeline that draws haze (ADR-0071) sets the shaders'
    // `HAZE` override; without it they compile as if haze didn't exist.
    let constants: &[(&str, f64)] = if haze { &[("HAZE", 1.0)] } else { &[] };
    let options = || wgpu::PipelineCompilationOptions {
        constants,
        ..Default::default()
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            // An impostor's card (ADR-0069) has its own vertex stage.
            entry_point: Some(match fragment_entry_point {
                "fs_impostor" => "vs_impostor",
                "fs_terrain" | "fs_terrain_faded" | "fs_capture_terrain" => "vs_terrain",
                _ => "vs_main",
            }),
            buffers: &[Some(vertex_buffer_layout)],
            compilation_options: options(),
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(fragment_entry_point),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: options(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode,
            ..Default::default()
        },
        depth_stencil: depth.map(|(write_enabled, compare)| wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(write_enabled),
            depth_compare: Some(compare),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState {
            count: sample_count,
            ..Default::default()
        },
        multiview_mask: None,
        cache: None,
    })
}

/// Depth-only twin of `build_pipeline` (Phase 5): no fragment stage at all
/// (`fragment: None` — valid per `RenderPipelineDescriptor`, confirmed for a
/// pass with no color attachments), so it can't share `build_pipeline`
/// itself without several dead parameters (format/blend/cull_mode all stop
/// applying to a shadow pass).
///
/// `fragment_entry_point` is `None` for every drawable but a cutout, whose
/// shadow pipeline has a fragment stage that discards texels under the
/// material's cutoff (ADR-0048).
#[allow(clippy::too_many_arguments)]
pub(super) fn build_shadow_pipeline(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    entry_point: &str,
    fragment_entry_point: Option<&str>,
    vertex_buffer_layout: wgpu::VertexBufferLayout,
    bias: wgpu::DepthBiasState,
    cull_mode: Option<wgpu::Face>,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(entry_point),
            buffers: &[Some(vertex_buffer_layout)],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: fragment_entry_point.map(|entry_point| wgpu::FragmentState {
            module: shader,
            entry_point: Some(entry_point),
            targets: &[],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Less),
            stencil: wgpu::StencilState::default(),
            bias,
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

impl RenderContext {
    /// One main-pass mesh pipeline (ADR-0048): static or skinned, with the
    /// alpha mode's fragment entry point and the material's culling.
    fn build_mesh_pipeline(
        &self,
        label: &str,
        skinned: bool,
        entry_point: &str,
        cull_mode: Option<wgpu::Face>,
        samples: u32,
        haze: bool,
    ) -> wgpu::RenderPipeline {
        let (layout, shader, vertex_layout) = if skinned {
            (
                &self.skinned_pipeline_layout,
                &self.skinned_shader,
                skinned_vertex_layout(),
            )
        } else {
            (&self.pipeline_layout, &self.shader, vertex_layout())
        };
        build_pipeline(
            &self.core.device,
            label,
            layout,
            shader,
            entry_point,
            vertex_layout,
            HDR_FORMAT,
            None,
            cull_mode,
            Some((true, wgpu::CompareFunction::Less)),
            samples,
            haze,
        )
    }

    /// The main pass's pipelines for `samples` samples per pixel, with a
    /// double-sided pipeline (ADR-0049) for every alpha mode and skinning
    /// `drawables` need. Each is built on first use and kept.
    pub(super) fn main_pipelines_for_drawables(
        &mut self,
        samples: u32,
        haze: bool,
        drawables: &[Drawable],
    ) -> MainPipelines {
        let mut pipelines = self.main_pipelines_for(samples, haze);
        let mut built = false;
        for drawable in drawables.iter().filter(|d| d.double_sided) {
            // Skinned exactly when the draw below takes the skinned path.
            let skinned = matches!(
                (&drawable.mesh, &drawable.skin, &drawable.joint_matrices),
                (MeshKind::Asset(_), Some(_), Some(_))
            );
            let key = (drawable.alpha_mode, skinned);
            if pipelines.two_sided.contains_key(&key) {
                continue;
            }
            let entry_point = match drawable.alpha_mode {
                AlphaMode::Opaque => "fs_main",
                AlphaMode::Mask => "fs_main_mask",
                AlphaMode::Blend => "fs_main_blend",
            };
            let pipeline = self.build_mesh_pipeline(
                "weft-two-sided-pipeline",
                skinned,
                entry_point,
                None,
                samples,
                haze,
            );
            pipelines.two_sided.insert(key, pipeline);
            built = true;
        }
        // The crossfade's dithered pipelines (ADR-0068), for every alpha
        // mode and sidedness a level of detail needs.
        for drawable in drawables
            .iter()
            .filter(|d| d.lod.is_some() && d.impostor.is_none() && d.terrain.is_none())
        {
            let key = (drawable.alpha_mode, drawable.double_sided);
            if pipelines.faded.contains_key(&key) {
                continue;
            }
            let entry_point = match drawable.alpha_mode {
                AlphaMode::Opaque => "fs_main_faded",
                AlphaMode::Mask => "fs_main_mask_faded",
                AlphaMode::Blend => "fs_main_blend_faded",
            };
            let cull = (!drawable.double_sided).then_some(wgpu::Face::Back);
            let pipeline = self.build_mesh_pipeline(
                "weft-faded-pipeline",
                false,
                entry_point,
                cull,
                samples,
                haze,
            );
            pipelines.faded.insert(key, pipeline);
            built = true;
        }
        if pipelines.impostor.is_none() && drawables.iter().any(|d| d.impostor.is_some()) {
            pipelines.impostor = Some(self.build_mesh_pipeline(
                "weft-impostor-pipeline",
                false,
                "fs_impostor",
                None,
                samples,
                haze,
            ));
            built = true;
        }
        if pipelines.terrain.is_none() && drawables.iter().any(|d| d.terrain.is_some()) {
            let device = &self.core.device;
            let shader = self.terrain.shader(device).clone();
            let layout = &self.terrain.pipeline_layout;
            let build = |label, entry_point| {
                build_pipeline(
                    device,
                    label,
                    layout,
                    &shader,
                    entry_point,
                    vertex_layout(),
                    HDR_FORMAT,
                    None,
                    Some(wgpu::Face::Back),
                    Some((true, wgpu::CompareFunction::Less)),
                    samples,
                    haze,
                )
            };
            pipelines.terrain = Some(build("weft-terrain-pipeline", "fs_terrain"));
            pipelines.terrain_faded =
                Some(build("weft-terrain-faded-pipeline", "fs_terrain_faded"));
            built = true;
        }
        if built {
            self.main_pipelines
                .insert((samples, haze), pipelines.clone());
        }
        pipelines
    }

    /// The static, skinned, and sky pipelines for a main pass with
    /// `samples` samples per pixel, built on first use (ADR-0032), with or
    /// without haze (ADR-0071).
    fn main_pipelines_for(&mut self, samples: u32, haze: bool) -> MainPipelines {
        let device = &self.core.device;
        if let Some(pipelines) = self.main_pipelines.get(&(samples, haze)) {
            return pipelines.clone();
        }
        // One opaque, depth-tested static and skinned pipeline per alpha
        // mode (ADR-0048), differing only in the fragment entry point: the
        // skinned ones use their own shader, vertex layout, and a third
        // (joint-matrix storage buffer) bind group — see
        // `skinned_shader.wgsl`. A mask's uncovered samples write nothing
        // (its sample mask), and the blend stand-in is opaque, so none of
        // them blends.
        let mesh_pipeline = |label, skinned: bool, entry_point| {
            self.build_mesh_pipeline(
                label,
                skinned,
                entry_point,
                Some(wgpu::Face::Back),
                samples,
                haze,
            )
        };
        let static_mesh = mesh_pipeline("weft-pipeline", false, "fs_main");
        let skinned = mesh_pipeline("weft-skinned-pipeline", true, "fs_main");
        let static_mask = mesh_pipeline("weft-mask-pipeline", false, "fs_main_mask");
        let skinned_mask = mesh_pipeline("weft-skinned-mask-pipeline", true, "fs_main_mask");
        let static_blend = mesh_pipeline("weft-blend-pipeline", false, "fs_main_blend");
        let skinned_blend = mesh_pipeline("weft-skinned-blend-pipeline", true, "fs_main_blend");
        let sky = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("weft-sky-pipeline"),
            layout: Some(&self.sky_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &self.sky_shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &self.sky_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: HDR_FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            // Far-plane triangle: passes only where the cleared depth (1.0)
            // was never overwritten by geometry — per sample, so the sky
            // fills exactly the samples a silhouette edge left uncovered.
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: samples,
                ..Default::default()
            },
            multiview_mask: None,
            cache: None,
        });
        // Additive billboards (ADR-0039): one instance per particle, no
        // culling (a quad faces the camera anyway), depth-tested against
        // the scene but never writing depth, so particles don't hide each
        // other and need no sorting. Color adds `One + One`; alpha keeps
        // the target's.
        let additive = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let keep = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::Zero,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let particles = build_pipeline(
            device,
            "weft-particle-pipeline",
            &self.particle_pipeline_layout,
            &self.particle_shader,
            "fs_main",
            particle_instance_layout(),
            HDR_FORMAT,
            Some(wgpu::BlendState {
                color: additive,
                alpha: keep,
            }),
            None,
            Some((false, wgpu::CompareFunction::Less)),
            samples,
            haze,
        );
        let pipelines = MainPipelines {
            static_mesh,
            skinned,
            static_mask,
            skinned_mask,
            static_blend,
            skinned_blend,
            two_sided: HashMap::new(),
            faded: HashMap::new(),
            impostor: None,
            terrain: None,
            terrain_faded: None,
            sky,
            particles,
        };
        self.main_pipelines
            .insert((samples, haze), pipelines.clone());
        pipelines
    }

    /// The fullscreen tone-map pipeline for an output `format`: no vertex
    /// buffer (the triangle comes from `vertex_index`), no depth, no blend.
    pub(super) fn tonemap_pipeline_for(
        &mut self,
        format: wgpu::TextureFormat,
    ) -> wgpu::RenderPipeline {
        let device = &self.core.device;
        let shader = &self.tonemap_shader;
        let layout = &self.tonemap_pipeline_layout;
        self.tonemap_pipelines
            .entry(format)
            .or_insert_with(|| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("weft-tonemap-pipeline"),
                    layout: Some(layout),
                    vertex: wgpu::VertexState {
                        module: shader,
                        entry_point: Some("vs_main"),
                        buffers: &[],
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: shader,
                        entry_point: Some("fs_main"),
                        targets: &[Some(wgpu::ColorTargetState {
                            format,
                            blend: None,
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                    }),
                    primitive: wgpu::PrimitiveState::default(),
                    depth_stencil: None,
                    multisample: wgpu::MultisampleState::default(),
                    multiview_mask: None,
                    cache: None,
                })
            })
            .clone()
    }
}

/// Each prepared drawable's main-pass pipeline: its alpha mode's
/// (ADR-0048), skinned or not, unculled for a double-sided material
/// (ADR-0049), which `main_pipelines_for_drawables` built.
pub(super) fn main_pipeline<'p>(
    pipelines: &'p MainPipelines,
    drawable: &Drawable,
    skinned: bool,
) -> &'p wgpu::RenderPipeline {
    if drawable.impostor.is_some() {
        return pipelines.impostor.as_ref().expect("built for impostors");
    }
    if drawable.terrain.is_some() {
        return pipelines.terrain.as_ref().expect("built for terrain");
    }
    let (static_pipeline, skinned_pipeline) = match drawable.alpha_mode {
        AlphaMode::Opaque => (&pipelines.static_mesh, &pipelines.skinned),
        AlphaMode::Mask => (&pipelines.static_mask, &pipelines.skinned_mask),
        AlphaMode::Blend => (&pipelines.static_blend, &pipelines.skinned_blend),
    };
    let pipeline = if skinned {
        skinned_pipeline
    } else {
        static_pipeline
    };
    match drawable.double_sided {
        false => pipeline,
        true => pipelines
            .two_sided
            .get(&(drawable.alpha_mode, skinned))
            .unwrap_or(pipeline),
    }
}
