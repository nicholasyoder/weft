use std::collections::HashMap;

use super::probes::build_capture_pipeline;
use super::resources::SharedResources;
use super::timing::Section;
use super::uniforms::ParticleInstance;
use super::{DEPTH_FORMAT, HDR_FORMAT};
use crate::batch::{Classes, DrawKey, FrameDraws};
use crate::components::{AlphaMode, MeshKind};
use crate::drawables::{Drawable, DrawableCache, Prepared};
use crate::mesh::{SkinnedVertex, Vertex};
use crate::terrain::TerrainGpu;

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

impl MainPipelines {
    /// What part of the main pass a draw through `pipeline` is, for its
    /// GPU time (ADR-0075).
    pub(super) fn section(&self, pipeline: &wgpu::RenderPipeline) -> Section {
        let is = |p: &Option<wgpu::RenderPipeline>| p.as_ref() == Some(pipeline);
        if is(&self.terrain) || is(&self.terrain_faded) {
            Section::Terrain
        } else if is(&self.impostor) {
            Section::Impostors
        } else {
            Section::Meshes
        }
    }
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

/// The main pipelines drawables need beyond the plain ones: the
/// double-sided (ADR-0049) and crossfading (ADR-0068) mesh pipelines,
/// and whether any is an impostor (ADR-0069) or a terrain (ADR-0070).
#[derive(Debug, Default)]
pub(super) struct PipelineNeeds {
    meshes: Vec<MeshPipelineKey>,
    impostor: bool,
    terrain: bool,
}

impl PipelineNeeds {
    fn of(drawables: &[Drawable]) -> Self {
        let mut needs = Self::default();
        drawables.iter().for_each(|d| needs.add(d));
        needs
    }

    fn add(&mut self, drawable: &Drawable) {
        let mut mesh = |key| {
            if !self.meshes.contains(&key) {
                self.meshes.push(key);
            }
        };
        if drawable.double_sided {
            // Skinned exactly when the draw takes the skinned path.
            let skinned = matches!(
                (&drawable.mesh, &drawable.skin, &drawable.joint_matrices),
                (MeshKind::Asset(_), Some(_), Some(_))
            );
            mesh(MeshPipelineKey {
                alpha_mode: drawable.alpha_mode,
                skinned,
                two_sided: true,
                faded: false,
            });
        }
        // The crossfade's dithered pipelines, for every alpha mode and
        // sidedness a level of detail needs.
        if drawable.lod.is_some() && drawable.impostor.is_none() && drawable.terrain.is_none() {
            mesh(MeshPipelineKey {
                alpha_mode: drawable.alpha_mode,
                skinned: false,
                two_sided: drawable.double_sided,
                faded: true,
            });
        }
        self.impostor |= drawable.impostor.is_some();
        self.terrain |= drawable.terrain.is_some();
    }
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

/// Every pipeline that draws meshes, and the shaders and layouts that
/// build those made on first use: the main pass's, the shadow passes' and
/// the light probe captures'.
pub(super) struct PipelineCache {
    // The 3D pipelines always target `HDR_FORMAT`, whatever the output
    // format, but their sample count follows `Camera.msaa` (ADR-0032), so
    // they're cached per sample count, and with or without haze (ADR-0071),
    // and built on first use from these shaders and layouts. `main` holds
    // the mesh, sky and particle pipelines for each pair seen.
    shader: wgpu::ShaderModule,
    pipeline_layout: wgpu::PipelineLayout,
    skinned_shader: wgpu::ShaderModule,
    skinned_pipeline_layout: wgpu::PipelineLayout,
    sky_shader: wgpu::ShaderModule,
    sky_pipeline_layout: wgpu::PipelineLayout,
    particle_shader: wgpu::ShaderModule,
    particle_pipeline_layout: wgpu::PipelineLayout,
    main: HashMap<(u32, bool), MainPipelines>,
    /// What the drawables need beyond the plain mesh pipelines, for the
    /// drawable list (`DrawableCache::list`) it was found for.
    needs: Option<(u64, PipelineNeeds)>,
    // The shadow passes' pipelines (Phase 5): depth-only, built once here.
    // The shaders and layouts that build them aren't kept — nothing
    // rebuilds a shadow pipeline lazily, so once built there's no further
    // use for them.
    //
    // Indexed `[two_sided][cutout][skinned]`. Cutouts (ADR-0048) have a
    // fragment stage that drops texels under the material's cutoff, so
    // they need the material textures too; every other drawable is
    // depth-only. Double-sided materials (ADR-0049) and meshes with
    // `MeshRef.two_sided_shadow` (ADR-0053) draw with no culling.
    shadow: [[[wgpu::RenderPipeline; 2]; 2]; 2],
    /// Impostors' shadows (ADR-0069): their cards facing the light.
    impostor_shadow: wgpu::RenderPipeline,
    // The light probe capture's pipelines (ADR-0054): the mesh shaders'
    // `fs_capture*` entry points into two `PROBE_FORMAT` targets, with
    // group 0 the main pass's (ADR-0055). Keyed by alpha mode, skinning and
    // double-sidedness, and built on first use. Terrain's is in
    // `TerrainGpu`.
    capture_pipeline_layout: wgpu::PipelineLayout,
    skinned_capture_pipeline_layout: wgpu::PipelineLayout,
    capture: HashMap<(AlphaMode, bool, bool), wgpu::RenderPipeline>,
}

impl PipelineCache {
    /// Builds the shaders and layouts, and the pipelines built up front:
    /// the shadow passes'. Group 0 of every one is `shared`'s draw layout,
    /// and the main and capture pipelines bind `lights_layout`'s lighting
    /// group; the sky and particle pipelines bind `sky_layout` and
    /// `particle_layout`.
    pub(super) fn new(
        device: &wgpu::Device,
        shared: &SharedResources,
        lights_layout: &wgpu::BindGroupLayout,
        sky_layout: &wgpu::BindGroupLayout,
        particle_layout: &wgpu::BindGroupLayout,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("weft-shader"),
            // The fragment stage is shared with the skinned shader, which
            // declares the same bindings (ADR-0031).
            source: wgpu::ShaderSource::Wgsl(
                concat!(
                    include_str!("../draw_bindings.wgsl"),
                    include_str!("../shader.wgsl"),
                    include_str!("../pbr_fragment.wgsl"),
                    include_str!("../impostor_common.wgsl"),
                    include_str!("../impostor.wgsl")
                )
                .into(),
            ),
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("weft-pipeline-layout"),
            bind_group_layouts: &[
                Some(&shared.draw_layout),
                Some(&shared.texture_layout),
                Some(lights_layout),
            ],
            immediate_size: 0,
        });

        let skinned_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("weft-skinned-shader"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(
                    include_str!("../draw_bindings.wgsl"),
                    include_str!("../skinned_shader.wgsl"),
                    include_str!("../pbr_fragment.wgsl")
                )
                .into(),
            ),
        });

        let skinned_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-skinned-pipeline-layout"),
                bind_group_layouts: &[
                    Some(&shared.draw_layout),
                    Some(&shared.texture_layout),
                    Some(&shared.joint_layout),
                    Some(lights_layout),
                ],
                immediate_size: 0,
            });

        // Shadow map render pass (Phase 5). Group 0 is the main pass's
        // (ADR-0055), with a shadow view's matrix in place of the camera's.
        let shadow_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("weft-shadow-shader"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(
                    include_str!("../draw_bindings.wgsl"),
                    include_str!("../shadow_shader.wgsl")
                )
                .into(),
            ),
        });
        let shadow_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-shadow-pipeline-layout"),
                bind_group_layouts: &[Some(&shared.draw_layout)],
                immediate_size: 0,
            });
        let skinned_shadow_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-skinned-shadow-pipeline-layout"),
                bind_group_layouts: &[Some(&shared.draw_layout), Some(&shared.joint_layout)],
                immediate_size: 0,
            });
        // No rasterization-level depth bias here — deliberately. A
        // shadow-pass `DepthBiasState` shifts every occluder's *stored*
        // depth uniformly (in NDC units, translated to a comparatively huge
        // world-space offset by a shadow view's wide depth range), which
        // erodes genuinely-shadowed regions where a grazing light ray only
        // clips a shallow depth of the occluder (confirmed empirically: even
        // wgpu's small default-scale bias values washed out most of a test
        // shadow's silhouette). The receiver's own biases, in texels of its
        // view, applied once in the fragment stage (ADR-0033, ADR-0051,
        // ADR-0052), are the only bias needed against acne here.
        let shadow_bias = wgpu::DepthBiasState::default();
        // Cutouts (ADR-0048): their own module, with the material textures
        // as group 1 and (skinned) the joint matrices as group 2.
        let shadow_cutout_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("weft-shadow-cutout-shader"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(
                    include_str!("../draw_bindings.wgsl"),
                    include_str!("../shadow_cutout_shader.wgsl"),
                    include_str!("../impostor_common.wgsl")
                )
                .into(),
            ),
        });
        let shadow_cutout_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-shadow-cutout-pipeline-layout"),
                bind_group_layouts: &[Some(&shared.draw_layout), Some(&shared.texture_layout)],
                immediate_size: 0,
            });
        let skinned_shadow_cutout_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-skinned-shadow-cutout-pipeline-layout"),
                bind_group_layouts: &[
                    Some(&shared.draw_layout),
                    Some(&shared.texture_layout),
                    Some(&shared.joint_layout),
                ],
                immediate_size: 0,
            });
        // Every combination of sidedness, cutout and skinning, indexed
        // `[two_sided][cutout][skinned]`: a single-sided drawable culls
        // back faces, as before ADR-0049, a double-sided one (ADR-0049) or
        // one with `MeshRef.two_sided_shadow` (ADR-0053) nothing.
        let shadow_pipelines = [false, true].map(|two_sided| {
            [false, true].map(|cutout| {
                [false, true].map(|skinned| {
                    let (layout, shader, fragment) = match (cutout, skinned) {
                        (false, false) => (&shadow_pipeline_layout, &shadow_shader, None),
                        (false, true) => (&skinned_shadow_pipeline_layout, &shadow_shader, None),
                        (true, false) => (
                            &shadow_cutout_pipeline_layout,
                            &shadow_cutout_shader,
                            Some("fs_cutout"),
                        ),
                        (true, true) => (
                            &skinned_shadow_cutout_pipeline_layout,
                            &shadow_cutout_shader,
                            Some("fs_cutout"),
                        ),
                    };
                    let (entry_point, vertex_layout) = match skinned {
                        false => ("vs_main", vertex_layout()),
                        true => ("vs_main_skinned", skinned_vertex_layout()),
                    };
                    build_shadow_pipeline(
                        device,
                        "weft-shadow-pipeline",
                        layout,
                        shader,
                        entry_point,
                        fragment,
                        vertex_layout,
                        shadow_bias,
                        (!two_sided).then_some(wgpu::Face::Back),
                    )
                })
            })
        });
        let impostor_shadow_pipeline = build_shadow_pipeline(
            device,
            "weft-impostor-shadow-pipeline",
            &shadow_cutout_pipeline_layout,
            &shadow_cutout_shader,
            "vs_impostor_shadow",
            Some("fs_impostor_shadow"),
            vertex_layout(),
            shadow_bias,
            None,
        );

        // A probe's capture (ADR-0054) draws with the mesh shaders and the
        // same group 0 (ADR-0055), into its own draw buffers: six faces of
        // every probe draw the scene.
        let capture_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-capture-pipeline-layout"),
                bind_group_layouts: &[
                    Some(&shared.draw_layout),
                    Some(&shared.texture_layout),
                    Some(lights_layout),
                ],
                immediate_size: 0,
            });
        let skinned_capture_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-skinned-capture-pipeline-layout"),
                bind_group_layouts: &[
                    Some(&shared.draw_layout),
                    Some(&shared.texture_layout),
                    Some(&shared.joint_layout),
                    Some(lights_layout),
                ],
                immediate_size: 0,
            });

        let sky_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("weft-sky-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../sky_shader.wgsl").into()),
        });
        let sky_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("weft-sky-pipeline-layout"),
            bind_group_layouts: &[Some(sky_layout)],
            immediate_size: 0,
        });

        let particle_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("weft-particle-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../particle_shader.wgsl").into()),
        });
        let particle_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-particle-pipeline-layout"),
                bind_group_layouts: &[Some(particle_layout)],
                immediate_size: 0,
            });
        Self {
            shader,
            pipeline_layout,
            skinned_shader,
            skinned_pipeline_layout,
            sky_shader,
            sky_pipeline_layout,
            particle_shader,
            particle_pipeline_layout,
            main: HashMap::new(),
            needs: None,
            shadow: shadow_pipelines,
            impostor_shadow: impostor_shadow_pipeline,
            capture_pipeline_layout,
            skinned_capture_pipeline_layout,
            capture: HashMap::new(),
        }
    }

    /// One main-pass pipeline drawing meshes (ADR-0048): static or skinned,
    /// with the given entry points and culling.
    #[allow(clippy::too_many_arguments)]
    fn build_mesh_pipeline(
        &self,
        device: &wgpu::Device,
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
            device,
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
        device: &wgpu::Device,
        key: MeshPipelineKey,
        samples: u32,
        haze: bool,
    ) -> wgpu::RenderPipeline {
        self.build_mesh_pipeline(
            device,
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
        device: &wgpu::Device,
        pipelines: &mut MainPipelines,
        key: MeshPipelineKey,
        samples: u32,
        haze: bool,
    ) -> bool {
        if pipelines.meshes.contains_key(&key) {
            return false;
        }
        let pipeline = self.mesh_pipeline(device, key, samples, haze);
        pipelines.meshes.insert(key, pipeline);
        true
    }

    /// The main pass's pipelines for `samples` samples per pixel, with
    /// every double-sided (ADR-0049), crossfading (ADR-0068), impostor
    /// (ADR-0069) and terrain (ADR-0070) pipeline `cache`'s drawables
    /// need. Each is built on first use and kept; terrain's from
    /// `terrain`'s shader. What the drawables need is kept with the list
    /// it's for, and follows only the drawables the last sync rebuilt
    /// (ADR-0077).
    pub(super) fn main_pipelines_for_drawables(
        &mut self,
        device: &wgpu::Device,
        terrain: &mut TerrainGpu,
        samples: u32,
        haze: bool,
        cache: &DrawableCache,
    ) -> MainPipelines {
        let needs = match self.needs.take() {
            Some((list, needs)) if list == cache.list => needs,
            Some((list, mut needs)) if list == cache.changed.since => {
                match &cache.changed.rebuilt {
                    // A pipeline is never dropped once built, so what the
                    // drawables needed before may stay in.
                    Some(rebuilt) => {
                        for &(i, _) in rebuilt {
                            needs.add(&cache.drawables[i as usize]);
                        }
                        needs
                    }
                    None => PipelineNeeds::of(&cache.drawables),
                }
            }
            _ => PipelineNeeds::of(&cache.drawables),
        };
        let mut pipelines = self.main_pipelines_for(device, samples, haze);
        let mut built = false;
        for &key in &needs.meshes {
            built |= self.ensure_mesh_pipeline(device, &mut pipelines, key, samples, haze);
        }
        if pipelines.impostor.is_none() && needs.impostor {
            pipelines.impostor = Some(self.build_mesh_pipeline(
                device,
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
        if pipelines.terrain.is_none() && needs.terrain {
            let shader = terrain.shader(device).clone();
            let layout = &terrain.pipeline_layout;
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
            self.main.insert((samples, haze), pipelines.clone());
        }
        self.needs = Some((cache.list, needs));
        pipelines
    }

    /// The mesh, sky, and particle pipelines for a main pass with
    /// `samples` samples per pixel, built on first use (ADR-0032), with or
    /// without haze (ADR-0071).
    fn main_pipelines_for(
        &mut self,
        device: &wgpu::Device,
        samples: u32,
        haze: bool,
    ) -> MainPipelines {
        if let Some(pipelines) = self.main.get(&(samples, haze)) {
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
                meshes.insert(key, self.mesh_pipeline(device, key, samples, haze));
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
        self.main.insert((samples, haze), pipelines.clone());
        pipelines
    }

    /// Each prepared drawable's class in the shadow views (ADR-0051,
    /// ADR-0055), `None` for one that casts no shadow (`shadow_key`).
    pub(super) fn shadow_classes<'p>(
        &self,
        prepared: impl Iterator<Item = (&'p Drawable, &'p Prepared)>,
        frame: &mut FrameDraws,
        classes: &mut Classes,
    ) -> Vec<Option<u32>> {
        prepared
            .map(|(d, p)| {
                let material = frame.material(d.material_uniform());
                Some(classes.id(self.shadow_key(d, p, material, 0)?))
            })
            .collect()
    }

    /// A drawable's draw key in the shadow views (ADR-0051, ADR-0055),
    /// `None` for one that casts no shadow: depth only (`depth_only` for
    /// its material), so every caster of a mesh is one class whatever its
    /// material, or a cutout's alpha test with its textures and `material`
    /// (ADR-0048); unculled when two-sided (ADR-0049, ADR-0053).
    pub(super) fn shadow_key(
        &self,
        d: &Drawable,
        p: &Prepared,
        material: u32,
        depth_only: u32,
    ) -> Option<DrawKey> {
        if !d.casts_shadow {
            return None;
        }
        let cutout = d.alpha_mode == AlphaMode::Mask;
        let two_sided = d.double_sided || d.two_sided_shadow;
        let sided = &self.shadow[two_sided as usize];
        let pipeline = match d.impostor {
            Some(_) => &self.impostor_shadow,
            None => &sided[cutout as usize][p.joints.is_some() as usize],
        };
        Some(DrawKey {
            pipeline: pipeline.clone(),
            vertex: p.vertex.clone(),
            index: p.index.clone(),
            count: p.count,
            textures: cutout.then(|| p.textures.clone()),
            joints: p.joints.clone(),
            material: if cutout { material } else { depth_only },
        })
    }

    /// The capture pipeline (ADR-0054) for an alpha mode, skinned or not,
    /// double-sided or not, built on first use.
    pub(super) fn capture_pipeline(
        &mut self,
        device: &wgpu::Device,
        key: (AlphaMode, bool, bool),
    ) -> wgpu::RenderPipeline {
        if let Some(pipeline) = self.capture.get(&key) {
            return pipeline.clone();
        }
        let (alpha_mode, skinned, two_sided) = key;
        let entry_point = match alpha_mode {
            AlphaMode::Opaque => "fs_capture",
            AlphaMode::Mask => "fs_capture_mask",
            AlphaMode::Blend => "fs_capture_blend",
        };
        let (layout, shader, vertex_layout) = if skinned {
            (
                &self.skinned_capture_pipeline_layout,
                &self.skinned_shader,
                skinned_vertex_layout(),
            )
        } else {
            (&self.capture_pipeline_layout, &self.shader, vertex_layout())
        };
        let pipeline = build_capture_pipeline(
            device,
            "weft-capture-pipeline",
            layout,
            shader,
            vertex_layout,
            ("vs_main", entry_point),
            (!two_sided).then_some(wgpu::Face::Back),
        );
        self.capture.insert(key, pipeline.clone());
        pipeline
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
