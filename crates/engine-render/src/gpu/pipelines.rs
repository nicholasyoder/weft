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
    /// The mesh pipelines (`MeshPipelineKey`). The six one-sided, unfaded
    /// ones are built with the rest; double-sided (ADR-0049) and
    /// crossfading (ADR-0068) ones on first use, since most scenes have
    /// neither.
    meshes: HashMap<MeshPipelineKey, wgpu::RenderPipeline>,
    /// Impostors (ADR-0069): a card facing the camera, coverage and
    /// crossfade as sample masks. Built on first use.
    impostor: Option<wgpu::RenderPipeline>,
    /// Terrain chunks (ADR-0070), whole and crossfading. Built on first
    /// use.
    terrain: Option<wgpu::RenderPipeline>,
    terrain_faded: Option<wgpu::RenderPipeline>,
    pub(super) sky: wgpu::RenderPipeline,
    /// Additive billboards (ADR-0039), drawn after the sky.
    pub(super) particles: wgpu::RenderPipeline,
}

/// Which main-pass mesh pipeline a draw takes. The pipelines differ only
/// in their fragment entry point, culling and, when skinned, their shader,
/// vertex layout and joint bind group (`skinned_shader.wgsl`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct MeshPipelineKey {
    /// Each alpha mode has its own fragment entry point (ADR-0048).
    alpha_mode: AlphaMode,
    skinned: bool,
    /// A double-sided material's (ADR-0049): no culling.
    two_sided: bool,
    /// A level of detail while it crossfades (ADR-0068): a dithered
    /// fragment entry point. Never skinned.
    faded: bool,
}

impl MeshPipelineKey {
    fn fragment_entry_point(self) -> &'static str {
        match (self.alpha_mode, self.faded) {
            (AlphaMode::Opaque, false) => "fs_main",
            (AlphaMode::Mask, false) => "fs_main_mask",
            (AlphaMode::Blend, false) => "fs_main_blend",
            (AlphaMode::Opaque, true) => "fs_main_faded",
            (AlphaMode::Mask, true) => "fs_main_mask_faded",
            (AlphaMode::Blend, true) => "fs_main_blend_faded",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self { faded: true, .. } => "weft-faded-pipeline",
            Self {
                two_sided: true, ..
            } => "weft-two-sided-pipeline",
            Self {
                alpha_mode,
                skinned,
                ..
            } => match (alpha_mode, skinned) {
                (AlphaMode::Opaque, false) => "weft-pipeline",
                (AlphaMode::Opaque, true) => "weft-skinned-pipeline",
                (AlphaMode::Mask, false) => "weft-mask-pipeline",
                (AlphaMode::Mask, true) => "weft-skinned-mask-pipeline",
                (AlphaMode::Blend, false) => "weft-blend-pipeline",
                (AlphaMode::Blend, true) => "weft-skinned-blend-pipeline",
            },
        }
    }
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

/// Shared by the main pass's mesh, impostor, terrain and particle
/// pipelines and the UI pipeline, whose `RenderPipelineDescriptor`s differ
/// only in the params below. `depth` is `Some((write_enabled, compare))` for a pass with
/// a depth attachment, `None` for one without (the UI pass, which runs
/// after tone mapping against the output target alone). `sample_count` is
/// the main pass's MSAA count for the 3D pipelines and 1 for the UI pass
/// (ADR-0032). The entry points are the shader's: `vs_main` for most,
/// `vs_impostor` for an impostor's card (ADR-0069), `vs_terrain` for
/// terrain (ADR-0070), and a fragment entry point per alpha mode for the
/// 3D pipelines (ADR-0048). Everything else (`write_mask`,
/// `topology`/`front_face`, `depth_stencil.format`, `stencil`/`bias`
/// defaults, `multiview_mask`/`cache`) is the same across every call
/// site, and `compilation_options` differ only by `haze`.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_pipeline(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    vertex_entry_point: &str,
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
            entry_point: Some(vertex_entry_point),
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

/// A fullscreen pass's pipeline (the sky, tone map and bloom): one
/// triangle from `vertex_index` (the shader's `vs_main`, no vertex
/// buffer), the fragment entry point writing one `format` target with
/// `blend`. `depth` is the depth test for a pass with a depth attachment,
/// which it never writes, and `None` for one without. `sample_count` is
/// the pass's MSAA count (ADR-0032).
#[allow(clippy::too_many_arguments)]
pub(super) fn fullscreen_pipeline(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    fragment_entry_point: &str,
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
    depth: Option<wgpu::CompareFunction>,
    sample_count: u32,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(fragment_entry_point),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: depth.map(|compare| wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(false),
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
    /// One main-pass pipeline drawing meshes (ADR-0048): static or skinned,
    /// with the given entry points and culling.
    #[allow(clippy::too_many_arguments)]
    fn build_mesh_pipeline(
        &self,
        label: &str,
        skinned: bool,
        vertex_entry_point: &str,
        fragment_entry_point: &str,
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
            vertex_entry_point,
            fragment_entry_point,
            vertex_layout,
            HDR_FORMAT,
            None,
            cull_mode,
            Some((true, wgpu::CompareFunction::Less)),
            samples,
            haze,
        )
    }

    /// The mesh pipeline for `key` (`MeshPipelineKey`).
    fn mesh_pipeline(
        &self,
        key: MeshPipelineKey,
        samples: u32,
        haze: bool,
    ) -> wgpu::RenderPipeline {
        self.build_mesh_pipeline(
            key.label(),
            key.skinned,
            "vs_main",
            key.fragment_entry_point(),
            (!key.two_sided).then_some(wgpu::Face::Back),
            samples,
            haze,
        )
    }

    /// Builds the mesh pipeline for `key` into `pipelines` unless it's
    /// there already. Returns whether it built one.
    fn ensure_mesh_pipeline(
        &self,
        pipelines: &mut MainPipelines,
        key: MeshPipelineKey,
        samples: u32,
        haze: bool,
    ) -> bool {
        if pipelines.meshes.contains_key(&key) {
            return false;
        }
        let pipeline = self.mesh_pipeline(key, samples, haze);
        pipelines.meshes.insert(key, pipeline);
        true
    }

    /// The main pass's pipelines for `samples` samples per pixel, with
    /// every double-sided (ADR-0049), crossfading (ADR-0068), impostor
    /// (ADR-0069) and terrain (ADR-0070) pipeline `drawables` need. Each
    /// is built on first use and kept.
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
            let key = MeshPipelineKey {
                alpha_mode: drawable.alpha_mode,
                skinned,
                two_sided: true,
                faded: false,
            };
            built |= self.ensure_mesh_pipeline(&mut pipelines, key, samples, haze);
        }
        // The crossfade's dithered pipelines (ADR-0068), for every alpha
        // mode and sidedness a level of detail needs.
        for drawable in drawables
            .iter()
            .filter(|d| d.lod.is_some() && d.impostor.is_none() && d.terrain.is_none())
        {
            let key = MeshPipelineKey {
                alpha_mode: drawable.alpha_mode,
                skinned: false,
                two_sided: drawable.double_sided,
                faded: true,
            };
            built |= self.ensure_mesh_pipeline(&mut pipelines, key, samples, haze);
        }
        if pipelines.impostor.is_none() && drawables.iter().any(|d| d.impostor.is_some()) {
            pipelines.impostor = Some(self.build_mesh_pipeline(
                "weft-impostor-pipeline",
                false,
                // An impostor's card (ADR-0069) has its own vertex stage.
                "vs_impostor",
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
                    "vs_terrain",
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

    /// The mesh, sky, and particle pipelines for a main pass with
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
        let mut meshes = HashMap::new();
        for alpha_mode in [AlphaMode::Opaque, AlphaMode::Mask, AlphaMode::Blend] {
            for skinned in [false, true] {
                let key = MeshPipelineKey {
                    alpha_mode,
                    skinned,
                    two_sided: false,
                    faded: false,
                };
                meshes.insert(key, self.mesh_pipeline(key, samples, haze));
            }
        }
        // Far-plane triangle: passes only where the cleared depth (1.0)
        // was never overwritten by geometry — per sample, so the sky
        // fills exactly the samples a silhouette edge left uncovered.
        let sky = fullscreen_pipeline(
            device,
            "weft-sky-pipeline",
            &self.sky_pipeline_layout,
            &self.sky_shader,
            "fs_main",
            HDR_FORMAT,
            None,
            Some(wgpu::CompareFunction::LessEqual),
            samples,
        );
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
            "vs_main",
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
            meshes,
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
                fullscreen_pipeline(
                    device,
                    "weft-tonemap-pipeline",
                    layout,
                    shader,
                    "fs_main",
                    format,
                    None,
                    None,
                    1,
                )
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
    let key = MeshPipelineKey {
        alpha_mode: drawable.alpha_mode,
        skinned,
        two_sided: false,
        faded: false,
    };
    let two_sided = MeshPipelineKey {
        two_sided: true,
        ..key
    };
    match drawable.double_sided {
        true if pipelines.meshes.contains_key(&two_sided) => &pipelines.meshes[&two_sided],
        _ => &pipelines.meshes[&key],
    }
}

/// A drawable's pipeline while its level of detail crossfades (ADR-0068),
/// which `main_pipelines_for_drawables` built: an impostor's one pipeline
/// (it crossfades too), terrain's faded one, else the dithered mesh
/// pipeline for its alpha mode and sidedness.
pub(super) fn faded_pipeline<'p>(
    pipelines: &'p MainPipelines,
    drawable: &Drawable,
) -> &'p wgpu::RenderPipeline {
    if drawable.impostor.is_some() {
        return pipelines.impostor.as_ref().expect("built for impostors");
    }
    if drawable.terrain.is_some() {
        return pipelines.terrain_faded.as_ref().expect("built for terrain");
    }
    &pipelines.meshes[&MeshPipelineKey {
        alpha_mode: drawable.alpha_mode,
        skinned: false,
        two_sided: drawable.double_sided,
        faded: true,
    }]
}
