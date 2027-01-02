use std::collections::HashMap;

use super::probes::build_capture_pipeline;
use super::resources::{live_skinned, SharedResources};
use super::timing::Section;
use super::uniforms::ParticleInstance;
use super::{DEPTH_FORMAT, HDR_FORMAT};
use crate::batch::{Classes, DrawKey, FrameDraws};
use crate::components::AlphaMode;
use crate::drawables::{Drawable, DrawableCache, MainPass, Prepared};
use crate::mesh::{SkinnedVertex, Vertex};
use crate::sway::sway_vertex_layout;
use crate::terrain::TerrainGpu;

/// The pipelines that draw into the main HDR pass, built for one MSAA
/// sample count — a pipeline's sample count must match its attachments'.
#[derive(Clone)]
pub(super) struct MainPipelines {
    /// The mesh pipelines (`MeshPipelineKey`). The four one-sided, unfaded
    /// ones are built with the rest; double-sided (ADR-0049) and
    /// crossfading (ADR-0068) ones on first use, since most scenes have
    /// neither.
    meshes: HashMap<MeshPipelineKey, wgpu::RenderPipeline>,
    /// Impostors (ADR-0069): a card facing the camera, coverage and
    /// crossfade as sample masks. Built on first use.
    impostor: Option<wgpu::RenderPipeline>,
    /// A swaying impostor's (ADR-0082): the card bent by the wind.
    impostor_sway: Option<wgpu::RenderPipeline>,
    /// Terrain chunks (ADR-0070), whole and crossfading. Built on first
    /// use.
    terrain: Option<wgpu::RenderPipeline>,
    terrain_faded: Option<wgpu::RenderPipeline>,
    pub(super) sky: wgpu::RenderPipeline,
    /// Additive billboards (ADR-0039), drawn after the sky.
    pub(super) particles: wgpu::RenderPipeline,
    /// The depth prepass (ADR-0085): for each cutout or crossfading mesh
    /// pipeline, its depth-only one and the one shading what it left in
    /// front (`MeshPipelineKey::depth_first`).
    depth_first: HashMap<wgpu::RenderPipeline, (wgpu::RenderPipeline, wgpu::RenderPipeline)>,
}

impl MainPipelines {
    /// What part of the main pass a draw through `pipeline` is, for its
    /// GPU time (ADR-0075).
    pub(super) fn section(&self, pipeline: &wgpu::RenderPipeline) -> Section {
        let is = |p: &Option<wgpu::RenderPipeline>| p.as_ref() == Some(pipeline);
        if is(&self.terrain) || is(&self.terrain_faded) {
            Section::Terrain
        } else if is(&self.impostor) || is(&self.impostor_sway) {
            Section::Impostors
        } else {
            Section::Meshes
        }
    }

    /// `pipeline`'s depth prepass pipeline and the one that then shades
    /// what it left in front, if it has them (ADR-0085).
    pub(super) fn depth_first(
        &self,
        pipeline: &wgpu::RenderPipeline,
    ) -> Option<&(wgpu::RenderPipeline, wgpu::RenderPipeline)> {
        self.depth_first.get(pipeline)
    }

    /// Maps every mesh/terrain/impostor pipeline in `self` to its counterpart
    /// in `other` (e.g. from the main pass to a PiP pass without AO/clusters).
    pub(super) fn remap_to(&self, other: &Self) -> PipelineRemap {
        let mut pairs = Vec::with_capacity(self.meshes.len() + 4);
        for (key, from) in &self.meshes {
            if let Some(to) = other.meshes.get(key) {
                pairs.push((from.clone(), to.clone()));
            }
        }
        for (from, to) in [
            (&self.impostor, &other.impostor),
            (&self.impostor_sway, &other.impostor_sway),
            (&self.terrain, &other.terrain),
            (&self.terrain_faded, &other.terrain_faded),
        ] {
            if let (Some(a), Some(b)) = (from, to) {
                pairs.push((a.clone(), b.clone()));
            }
        }
        PipelineRemap(pairs)
    }
}

/// Pairwise lookup from main-pass pipelines to secondary-pass equivalents.
pub(super) struct PipelineRemap(Vec<(wgpu::RenderPipeline, wgpu::RenderPipeline)>);

impl PipelineRemap {
    pub(super) fn get(&self, pipeline: &wgpu::RenderPipeline) -> Option<&wgpu::RenderPipeline> {
        self.0
            .iter()
            .find(|(from, _)| from == pipeline)
            .map(|(_, to)| to)
    }
}

/// Which main-pass mesh pipeline a draw takes. The pipelines differ only
/// in their fragment entry point, culling and, when skinned, their shader,
/// vertex layout and joint bind group (`skinned_shader.wgsl`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct MeshPipelineKey {
    /// Each alpha mode has its own fragment entry point (ADR-0048);
    /// `Blend` has none here, drawn by the see-through pass (ADR-0107).
    alpha_mode: AlphaMode,
    skinned: bool,
    /// A double-sided material's (ADR-0049): no culling.
    two_sided: bool,
    /// A level of detail while it crossfades (ADR-0068): a dithered
    /// fragment entry point.
    faded: bool,
    /// A `Sway`'s mesh while the scene has wind (ADR-0082): built with
    /// the shaders' `WIND` override. Never skinned.
    sway: bool,
}

/// The main pipelines drawables need beyond the plain ones: the
/// double-sided (ADR-0049), crossfading (ADR-0068) and swaying (ADR-0082)
/// mesh pipelines, and whether any is an impostor (ADR-0069), swaying or
/// not, or a terrain (ADR-0070).
#[derive(Debug, Default)]
pub(super) struct PipelineNeeds {
    meshes: Vec<MeshPipelineKey>,
    impostor: bool,
    impostor_sway: bool,
    terrain: bool,
}

impl PipelineNeeds {
    fn of(drawables: &[Drawable], wind: bool) -> Self {
        let mut needs = Self::default();
        drawables.iter().for_each(|d| needs.add(d, wind));
        needs
    }

    fn add(&mut self, drawable: &Drawable, wind: bool) {
        // Drawn by passes of their own.
        if drawable.is_see_through() || drawable.view_model {
            return;
        }
        let sway = drawable.sways(wind);
        let mut mesh = |key| {
            if !self.meshes.contains(&key) {
                self.meshes.push(key);
            }
        };
        // Skinned exactly when the draw takes the skinned path.
        let skinned = live_skinned(drawable);
        if drawable.double_sided {
            mesh(MeshPipelineKey {
                alpha_mode: drawable.alpha_mode,
                skinned,
                two_sided: true,
                faded: false,
                sway: false,
            });
        }
        let mesh_drawable = drawable.impostor.is_none() && drawable.terrain.is_none();
        // A swaying mesh's pipeline (ADR-0082), never skinned (refused).
        if sway && mesh_drawable {
            mesh(MeshPipelineKey {
                alpha_mode: drawable.alpha_mode,
                skinned: false,
                two_sided: drawable.double_sided,
                faded: false,
                sway: true,
            });
        }
        // The crossfade's dithered pipelines, for every alpha mode and
        // sidedness a level of detail needs, skinned ones too (ADR-0102).
        if drawable.lod.is_some() && mesh_drawable {
            mesh(MeshPipelineKey {
                alpha_mode: drawable.alpha_mode,
                skinned,
                two_sided: drawable.double_sided,
                faded: true,
                sway,
            });
        }
        self.impostor |= drawable.impostor.is_some() && !sway;
        self.impostor_sway |= drawable.impostor.is_some() && sway;
        self.terrain |= drawable.terrain.is_some();
    }
}

impl MeshPipelineKey {
    /// A depth prepass's fragment entry point and the main pass's after
    /// it (ADR-0085), for a pipeline whose fragments set their samples
    /// (a cutout, a crossfade) and so are depth-tested only after
    /// they're shaded. Not skinned meshes, whose vertex stage is another
    /// shader.
    fn depth_first(self) -> Option<(&'static str, &'static str)> {
        if self.skinned {
            return None;
        }
        match (self.alpha_mode, self.faded) {
            (AlphaMode::Mask, false) => Some(("fs_prepass_mask", "fs_main")),
            // A crossfade keeps its fade's samples in the main pass too:
            // its two levels' surfaces can meet at one depth.
            (AlphaMode::Mask, true) => Some(("fs_prepass_mask_faded", "fs_main_faded")),
            (_, true) => Some(("fs_prepass_faded", "fs_main_faded")),
            (_, false) => None,
        }
    }

    fn fragment_entry_point(self) -> &'static str {
        match (self.alpha_mode, self.faded) {
            (AlphaMode::Mask, false) => "fs_main_mask",
            (AlphaMode::Mask, true) => "fs_main_mask_faded",
            (_, false) => "fs_main",
            (_, true) => "fs_main_faded",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self { sway: true, .. } => "weft-sway-pipeline",
            Self {
                faded: true,
                skinned: true,
                ..
            } => "weft-skinned-faded-pipeline",
            Self { faded: true, .. } => "weft-faded-pipeline",
            Self {
                two_sided: true, ..
            } => "weft-two-sided-pipeline",
            Self {
                alpha_mode,
                skinned,
                ..
            } => match (alpha_mode, skinned) {
                (AlphaMode::Mask, false) => "weft-mask-pipeline",
                (AlphaMode::Mask, true) => "weft-skinned-mask-pipeline",
                (_, false) => "weft-pipeline",
                (_, true) => "weft-skinned-pipeline",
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
/// site, and `compilation_options` differ only by the shaders' overrides
/// (`Overrides`).
#[allow(clippy::too_many_arguments)]
pub(super) fn build_pipeline(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    vertex_entry_point: &str,
    fragment_entry_point: &str,
    vertex_buffers: &[Option<wgpu::VertexBufferLayout>],
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
    cull_mode: Option<wgpu::Face>,
    depth: Option<(bool, wgpu::CompareFunction)>,
    sample_count: u32,
    overrides: Overrides,
) -> wgpu::RenderPipeline {
    let constants = overrides.constants();
    let options = || wgpu::PipelineCompilationOptions {
        constants: &constants,
        ..Default::default()
    };
    let targets = color_targets(format, blend, overrides.indirect);
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(vertex_entry_point),
            buffers: vertex_buffers,
            compilation_options: options(),
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(fragment_entry_point),
            targets: &targets,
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

/// The shaders' pipeline-overridable constants a pipeline sets: without
/// one, the shaders compile as if what it switches on didn't exist, so a
/// frame without it is byte-identical to one from before it did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Overrides {
    /// `HAZE` (ADR-0071): the main pass's pipelines when there's haze.
    pub haze: bool,
    /// `WIND` (ADR-0082): a `Sway`'s pipelines while there's wind.
    pub wind: bool,
    /// The main pass's second target, when there's ambient occlusion
    /// (ADR-0105). One that writes it is built with `AMBIENT_OCCLUSION`.
    pub indirect: IndirectTarget,
    /// `SEE_THROUGH` (ADR-0107): a see-through mesh's pipelines.
    pub see_through: bool,
    /// `CLUSTERED` (ADR-0109): lights and decals by cluster.
    pub clustered: bool,
    /// `DECALS` (ADR-0109): what's drawn is wet where a decal holds it.
    pub decals: bool,
}

/// What a pipeline does with the main pass's target for the environment's
/// light (ADR-0105).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum IndirectTarget {
    /// Its pass has none.
    #[default]
    None,
    /// Leaves it as it is.
    Kept,
    Written,
}

impl IndirectTarget {
    /// The target's state, `color`'s but for what it writes.
    fn state(self, color: &wgpu::ColorTargetState) -> Option<wgpu::ColorTargetState> {
        match self {
            Self::None => None,
            Self::Kept => Some(wgpu::ColorTargetState {
                blend: None,
                write_mask: wgpu::ColorWrites::empty(),
                ..color.clone()
            }),
            Self::Written => Some(color.clone()),
        }
    }
}

impl MainPass {
    /// `target` for a pipeline of this pass, if the pass has it.
    fn indirect(self, target: IndirectTarget) -> IndirectTarget {
        match self.ambient_occlusion {
            true => target,
            false => IndirectTarget::None,
        }
    }
}

impl Overrides {
    /// Those of a pipeline of `main_pass`, bent by the wind or not.
    fn main(main_pass: MainPass, wind: bool) -> Self {
        Self {
            haze: main_pass.haze,
            wind,
            indirect: main_pass.indirect(IndirectTarget::Written),
            see_through: false,
            clustered: main_pass.clustered,
            decals: main_pass.decals,
        }
    }

    fn constants(self) -> Vec<(&'static str, f64)> {
        let mut constants = Vec::new();
        if self.haze {
            constants.push(("HAZE", 1.0));
        }
        if self.wind {
            constants.push(("WIND", 1.0));
        }
        if self.indirect == IndirectTarget::Written {
            constants.push(("AMBIENT_OCCLUSION", 1.0));
        }
        if self.see_through {
            constants.push(("SEE_THROUGH", 1.0));
        }
        if self.clustered {
            constants.push(("CLUSTERED", 1.0));
        }
        if self.decals {
            constants.push(("DECALS", 1.0));
        }
        constants
    }
}

/// A pipeline's color targets: one of `format`, blended with `blend`, and
/// the main pass's second (ADR-0105).
fn color_targets(
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
    indirect: IndirectTarget,
) -> Vec<Option<wgpu::ColorTargetState>> {
    let color = wgpu::ColorTargetState {
        format,
        blend,
        write_mask: wgpu::ColorWrites::ALL,
    };
    let second = indirect.state(&color);
    std::iter::once(color).chain(second).map(Some).collect()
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
    indirect: IndirectTarget,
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
            targets: &color_targets(format, blend, indirect),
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
    vertex_buffers: &[Option<wgpu::VertexBufferLayout>],
    bias: wgpu::DepthBiasState,
    cull_mode: Option<wgpu::Face>,
    overrides: Overrides,
) -> wgpu::RenderPipeline {
    let constants = overrides.constants();
    let options = || wgpu::PipelineCompilationOptions {
        constants: &constants,
        ..Default::default()
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(entry_point),
            buffers: vertex_buffers,
            compilation_options: options(),
        },
        fragment: fragment_entry_point.map(|entry_point| wgpu::FragmentState {
            module: shader,
            entry_point: Some(entry_point),
            targets: &[],
            compilation_options: options(),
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
    // they're cached per `MainPass`,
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
    main: HashMap<MainPass, MainPipelines>,
    /// What the drawables need beyond the plain mesh pipelines, for the
    /// drawable list (`DrawableCache::list`) it was found for.
    needs: Option<(u64, bool, PipelineNeeds)>,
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
    /// What builds the swaying shadow pipelines (ADR-0082), kept for the
    /// first frame with wind.
    shadow_build: ShadowBuild,
    /// The shadow pipelines of a `Sway`'s mesh while there's wind
    /// (ADR-0082), built with `WIND` on the first frame that needs them:
    /// indexed `[two_sided][cutout]` (never skinned), then an impostor's.
    sway_shadow: Option<([[wgpu::RenderPipeline; 2]; 2], wgpu::RenderPipeline)>,
    // The light probe capture's pipelines (ADR-0054): the mesh shaders'
    // `fs_capture*` entry points into two `PROBE_FORMAT` targets, with
    // group 0 the main pass's (ADR-0055). Keyed by alpha mode, skinning and
    // double-sidedness, and built on first use. Terrain's is in
    // `TerrainGpu`.
    capture_pipeline_layout: wgpu::PipelineLayout,
    skinned_capture_pipeline_layout: wgpu::PipelineLayout,
    capture: HashMap<(AlphaMode, bool, bool), wgpu::RenderPipeline>,
    /// View models' (`view_model_pipeline`).
    view_models: HashMap<(MainPass, MeshPipelineKey), wgpu::RenderPipeline>,
}

/// The shadow passes' shaders and layouts that build the swaying shadow
/// pipelines (ADR-0082).
struct ShadowBuild {
    shader: wgpu::ShaderModule,
    layout: wgpu::PipelineLayout,
    cutout_shader: wgpu::ShaderModule,
    cutout_layout: wgpu::PipelineLayout,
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
                    include_str!("../skin.wgsl"),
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
                    include_str!("../shadow_shader.wgsl"),
                    include_str!("../skin.wgsl")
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
                    include_str!("../skin.wgsl"),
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
                        &[Some(vertex_layout)],
                        shadow_bias,
                        (!two_sided).then_some(wgpu::Face::Back),
                        Overrides::default(),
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
            &[Some(vertex_layout())],
            shadow_bias,
            None,
            Overrides::default(),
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
            shadow_build: ShadowBuild {
                shader: shadow_shader,
                layout: shadow_pipeline_layout,
                cutout_shader: shadow_cutout_shader,
                cutout_layout: shadow_cutout_pipeline_layout,
            },
            sway_shadow: None,
            capture_pipeline_layout,
            skinned_capture_pipeline_layout,
            capture: HashMap::new(),
            view_models: HashMap::new(),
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
        overrides: Overrides,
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
        // A swaying mesh's vertex stage reads its pieces from a second
        // buffer (ADR-0083).
        let sway = (vertex_entry_point == "vs_main_sway").then(sway_vertex_layout);
        build_pipeline(
            device,
            label,
            layout,
            shader,
            vertex_entry_point,
            fragment_entry_point,
            &[Some(vertex_layout), sway],
            HDR_FORMAT,
            None,
            cull_mode,
            Some((true, wgpu::CompareFunction::Less)),
            samples,
            Overrides {
                // Decals are painted where they lie, not on what passes
                // (ADR-0109).
                decals: overrides.decals && !skinned,
                ..overrides
            },
        )
    }

    /// The mesh pipeline for `key` (`MeshPipelineKey`).
    fn mesh_pipeline(
        &self,
        device: &wgpu::Device,
        key: MeshPipelineKey,
        main_pass: MainPass,
    ) -> wgpu::RenderPipeline {
        self.build_mesh_pipeline(
            device,
            key.label(),
            key.skinned,
            match key.sway {
                true => "vs_main_sway",
                false => "vs_main",
            },
            key.fragment_entry_point(),
            (!key.two_sided).then_some(wgpu::Face::Back),
            main_pass.samples,
            Overrides::main(main_pass, key.sway),
        )
    }

    /// Builds the mesh pipeline for `key` into `pipelines` unless it's
    /// there already. Returns whether it built one.
    fn ensure_mesh_pipeline(
        &self,
        device: &wgpu::Device,
        pipelines: &mut MainPipelines,
        key: MeshPipelineKey,
        main_pass: MainPass,
    ) -> bool {
        if pipelines.meshes.contains_key(&key) {
            return false;
        }
        let pipeline = self.mesh_pipeline(device, key, main_pass);
        self.add_depth_first(device, pipelines, key, &pipeline, main_pass);
        pipelines.meshes.insert(key, pipeline);
        true
    }

    /// `key`'s depth prepass pipelines (`MeshPipelineKey::depth_first`)
    /// into `pipelines`, under `main`, its pipeline.
    fn add_depth_first(
        &self,
        device: &wgpu::Device,
        pipelines: &mut MainPipelines,
        key: MeshPipelineKey,
        main: &wgpu::RenderPipeline,
        main_pass: MainPass,
    ) {
        let Some((prepass, shade)) = key.depth_first() else {
            return;
        };
        let vertex = match key.sway {
            true => "vs_main_sway",
            false => "vs_main",
        };
        let overrides = Overrides::main(main_pass, key.sway);
        let constants = overrides.constants();
        let options = || wgpu::PipelineCompilationOptions {
            constants: &constants,
            ..Default::default()
        };
        let buffers = [Some(vertex_layout()), key.sway.then(sway_vertex_layout)];
        let cull_mode = (!key.two_sided).then_some(wgpu::Face::Back);
        // Depth only: the color targets are there (they're the main pass's)
        // and written nothing.
        let mut targets = color_targets(HDR_FORMAT, None, main_pass.indirect(IndirectTarget::Kept));
        for target in targets.iter_mut().flatten() {
            target.write_mask = wgpu::ColorWrites::empty();
        }
        let depth = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("weft-prepass-pipeline"),
            layout: Some(&self.pipeline_layout),
            vertex: wgpu::VertexState {
                module: &self.shader,
                entry_point: Some(vertex),
                buffers: &buffers,
                compilation_options: options(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &self.shader,
                entry_point: Some(prepass),
                targets: &targets,
                compilation_options: options(),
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
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: main_pass.samples,
                ..Default::default()
            },
            multiview_mask: None,
            cache: None,
        });
        let equal = build_pipeline(
            device,
            "weft-prepassed-pipeline",
            &self.pipeline_layout,
            &self.shader,
            vertex,
            shade,
            &buffers,
            HDR_FORMAT,
            None,
            cull_mode,
            Some((false, wgpu::CompareFunction::Equal)),
            main_pass.samples,
            overrides,
        );
        pipelines.depth_first.insert(main.clone(), (depth, equal));
    }

    /// A view model's pipeline (ADR-0122), built on first use and kept:
    /// the main pass's own for its material, in a pass without ambient
    /// occlusion, decals or clusters.
    pub(super) fn view_model_pipeline(
        &mut self,
        device: &wgpu::Device,
        main_pass: MainPass,
        drawable: &Drawable,
        skinned: bool,
    ) -> wgpu::RenderPipeline {
        let pass = MainPass {
            samples: main_pass.samples,
            haze: main_pass.haze,
            // They're drawn after it, and it's of the world's depth.
            ambient_occlusion: false,
            // A cluster is found by where a fragment is on screen, which
            // with another field of view isn't where it is in the world.
            clustered: false,
            decals: false,
        };
        let key = MeshPipelineKey {
            alpha_mode: drawable.alpha_mode,
            skinned,
            two_sided: drawable.double_sided,
            faded: false,
            sway: false,
        };
        if let Some(pipeline) = self.view_models.get(&(pass, key)) {
            return pipeline.clone();
        }
        let pipeline = if key.alpha_mode == AlphaMode::Blend {
            let (layout, shader, vlayout) = if key.skinned {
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
                "weft-view-model-blend-pipeline",
                layout,
                shader,
                "vs_main",
                "fs_main_blend",
                &[Some(vlayout), None],
                HDR_FORMAT,
                Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                (!key.two_sided).then_some(wgpu::Face::Back),
                Some((false, wgpu::CompareFunction::LessEqual)),
                pass.samples,
                Overrides::main(pass, false),
            )
        } else {
            self.mesh_pipeline(device, key, pass)
        };
        self.view_models.insert((pass, key), pipeline.clone());
        pipeline
    }

    /// The main pass's pipelines for `main_pass`, with
    /// every double-sided (ADR-0049), crossfading (ADR-0068), impostor
    /// (ADR-0069), terrain (ADR-0070) and, with `wind`, swaying (ADR-0082)
    /// pipeline `cache`'s drawables need. Each is built on first use and
    /// kept; terrain's from `terrain`'s shader. What the drawables need is
    /// kept with the list it's for, and follows only the drawables the
    /// last sync rebuilt (ADR-0077).
    pub(super) fn main_pipelines_for_drawables(
        &mut self,
        device: &wgpu::Device,
        terrain: &mut TerrainGpu,
        main_pass: MainPass,
        wind: bool,
        cache: &DrawableCache,
    ) -> MainPipelines {
        let needs = match self.needs.take() {
            Some((list, kept_wind, needs)) if list == cache.list && kept_wind == wind => needs,
            Some((list, kept_wind, mut needs))
                if list == cache.changed.since && kept_wind == wind =>
            {
                match &cache.changed.rebuilt {
                    // A pipeline is never dropped once built, so what the
                    // drawables needed before may stay in.
                    Some(rebuilt) => {
                        for &(i, _) in rebuilt {
                            needs.add(&cache.drawables[i as usize], wind);
                        }
                        needs
                    }
                    None => PipelineNeeds::of(&cache.drawables, wind),
                }
            }
            _ => PipelineNeeds::of(&cache.drawables, wind),
        };
        if wind && self.sway_shadow.is_none() {
            self.sway_shadow = Some(self.build_sway_shadows(device));
        }
        let mut pipelines = self.main_pipelines_for(device, main_pass);
        let mut built = false;
        for &key in &needs.meshes {
            built |= self.ensure_mesh_pipeline(device, &mut pipelines, key, main_pass);
        }
        for (sway, need, label) in [
            (false, needs.impostor, "weft-impostor-pipeline"),
            (true, needs.impostor_sway, "weft-impostor-sway-pipeline"),
        ] {
            let built_already = match sway {
                false => pipelines.impostor.is_some(),
                true => pipelines.impostor_sway.is_some(),
            };
            if built_already || !need {
                continue;
            }
            let pipeline = self.build_mesh_pipeline(
                device,
                label,
                false,
                // An impostor's card (ADR-0069) has its own vertex stage.
                "vs_impostor",
                "fs_impostor",
                None,
                main_pass.samples,
                Overrides::main(main_pass, sway),
            );
            match sway {
                false => pipelines.impostor = Some(pipeline),
                true => pipelines.impostor_sway = Some(pipeline),
            }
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
                    &[Some(vertex_layout())],
                    HDR_FORMAT,
                    None,
                    Some(wgpu::Face::Back),
                    Some((true, wgpu::CompareFunction::Less)),
                    main_pass.samples,
                    Overrides::main(main_pass, false),
                )
            };
            pipelines.terrain = Some(build("weft-terrain-pipeline", "fs_terrain"));
            pipelines.terrain_faded =
                Some(build("weft-terrain-faded-pipeline", "fs_terrain_faded"));
            built = true;
        }
        if built {
            self.main.insert(main_pass, pipelines.clone());
        }
        self.needs = Some((cache.list, wind, needs));
        pipelines
    }

    /// The swaying shadow pipelines (ADR-0082): every sidedness and cutout
    /// of a mesh, and an impostor's, built with `WIND`.
    fn build_sway_shadows(
        &self,
        device: &wgpu::Device,
    ) -> ([[wgpu::RenderPipeline; 2]; 2], wgpu::RenderPipeline) {
        let b = &self.shadow_build;
        let wind = Overrides {
            wind: true,
            ..Overrides::default()
        };
        let meshes = [false, true].map(|two_sided| {
            [false, true].map(|cutout| {
                let (layout, shader, fragment) = match cutout {
                    false => (&b.layout, &b.shader, None),
                    true => (&b.cutout_layout, &b.cutout_shader, Some("fs_cutout")),
                };
                build_shadow_pipeline(
                    device,
                    "weft-sway-shadow-pipeline",
                    layout,
                    shader,
                    // A swaying mesh's pieces in its second buffer
                    // (ADR-0083).
                    "vs_main_sway",
                    fragment,
                    &[Some(vertex_layout()), Some(sway_vertex_layout())],
                    wgpu::DepthBiasState::default(),
                    (!two_sided).then_some(wgpu::Face::Back),
                    wind,
                )
            })
        });
        let impostor = build_shadow_pipeline(
            device,
            "weft-impostor-sway-shadow-pipeline",
            &b.cutout_layout,
            &b.cutout_shader,
            "vs_impostor_shadow",
            Some("fs_impostor_shadow"),
            &[Some(vertex_layout())],
            wgpu::DepthBiasState::default(),
            None,
            wind,
        );
        (meshes, impostor)
    }

    /// The mesh, sky, and particle pipelines for a main pass with
    /// `main_pass`, built on first use.
    fn main_pipelines_for(&mut self, device: &wgpu::Device, main_pass: MainPass) -> MainPipelines {
        if let Some(pipelines) = self.main.get(&main_pass) {
            return pipelines.clone();
        }
        // One opaque, depth-tested static and skinned pipeline per alpha
        // mode (ADR-0048), differing only in the fragment entry point: the
        // skinned ones use their own shader, vertex layout, and a third
        // (joint-matrix storage buffer) bind group — see
        // `skinned_shader.wgsl`. A mask's uncovered samples write nothing
        // (its sample mask), so neither blends.
        let mut meshes = HashMap::new();
        for alpha_mode in [AlphaMode::Opaque, AlphaMode::Mask] {
            for skinned in [false, true] {
                let key = MeshPipelineKey {
                    alpha_mode,
                    skinned,
                    two_sided: false,
                    faded: false,
                    sway: false,
                };
                meshes.insert(key, self.mesh_pipeline(device, key, main_pass));
            }
        }
        let built: Vec<(MeshPipelineKey, wgpu::RenderPipeline)> =
            meshes.iter().map(|(k, p)| (*k, p.clone())).collect();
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
            main_pass.samples,
            main_pass.indirect(IndirectTarget::Kept),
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
            &[Some(particle_instance_layout())],
            HDR_FORMAT,
            Some(wgpu::BlendState {
                color: additive,
                alpha: keep,
            }),
            None,
            Some((false, wgpu::CompareFunction::Less)),
            main_pass.samples,
            Overrides {
                // Particles aren't lit by the environment.
                indirect: main_pass.indirect(IndirectTarget::Kept),
                clustered: false,
                decals: false,
                ..Overrides::main(main_pass, false)
            },
        );
        let mut pipelines = MainPipelines {
            meshes,
            impostor: None,
            impostor_sway: None,
            terrain: None,
            terrain_faded: None,
            sky,
            particles,
            depth_first: HashMap::new(),
        };
        for (key, main) in &built {
            self.add_depth_first(device, &mut pipelines, *key, main, main_pass);
        }
        self.main.insert(main_pass, pipelines.clone());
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
                // Light probes see the world still (ADR-0082).
                let material = frame.material(d.material_uniform(false));
                Some(classes.id(self.shadow_key(d, p, material, 0, false)?))
            })
            .collect()
    }

    /// A drawable's draw key in the shadow views (ADR-0051, ADR-0055),
    /// `None` for one that casts no shadow: depth only (`depth_only` for
    /// its material), so every caster of a mesh is one class whatever its
    /// material, or a cutout's alpha test with its textures and `material`
    /// (ADR-0048); unculled when two-sided (ADR-0049, ADR-0053). With
    /// `wind`, a `Sway`'s mesh bends (ADR-0082), through the swaying
    /// pipelines, which read its material for the sway, so it's never
    /// depth only.
    pub(super) fn shadow_key(
        &self,
        d: &Drawable,
        p: &Prepared,
        material: u32,
        depth_only: u32,
        wind: bool,
    ) -> Option<DrawKey> {
        if !d.casts_shadow {
            return None;
        }
        let cutout = d.alpha_mode == AlphaMode::Mask;
        let two_sided = d.double_sided || d.two_sided_shadow;
        let sway = d.sways(wind);
        let pipeline = match (d.impostor, sway, &self.sway_shadow) {
            (Some(_), true, Some((_, impostor))) => impostor,
            (Some(_), _, _) => &self.impostor_shadow,
            (None, true, Some((meshes, _))) => &meshes[two_sided as usize][cutout as usize],
            (None, _, _) => {
                &self.shadow[two_sided as usize][cutout as usize][p.joints.is_some() as usize]
            }
        };
        Some(DrawKey {
            pipeline: pipeline.clone(),
            vertex: p.vertex.clone(),
            index: p.index.clone(),
            count: p.count,
            textures: cutout.then(|| p.textures.clone()),
            joints: p.joints.clone(),
            material: if cutout || sway { material } else { depth_only },
            // A swaying mesh's pieces (ADR-0083); an impostor's card has
            // none.
            sway: p
                .sway
                .as_ref()
                .filter(|_| sway && d.impostor.is_none())
                .cloned(),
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
/// (ADR-0049), bent by the wind for a `Sway` while there's `wind`
/// (ADR-0082), which `main_pipelines_for_drawables` built.
pub(super) fn main_pipeline<'p>(
    pipelines: &'p MainPipelines,
    drawable: &Drawable,
    skinned: bool,
    wind: bool,
) -> &'p wgpu::RenderPipeline {
    let sway = drawable.sways(wind);
    if drawable.impostor.is_some() {
        return impostor_pipeline(pipelines, sway);
    }
    if drawable.terrain.is_some() {
        return pipelines.terrain.as_ref().expect("built for terrain");
    }
    if sway {
        return &pipelines.meshes[&MeshPipelineKey {
            alpha_mode: drawable.alpha_mode,
            skinned: false,
            two_sided: drawable.double_sided,
            faded: false,
            sway: true,
        }];
    }
    let key = MeshPipelineKey {
        alpha_mode: drawable.alpha_mode,
        skinned,
        two_sided: false,
        faded: false,
        sway: false,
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
/// pipeline for its alpha mode and sidedness, `skinned` or not.
pub(super) fn faded_pipeline<'p>(
    pipelines: &'p MainPipelines,
    drawable: &Drawable,
    skinned: bool,
    wind: bool,
) -> &'p wgpu::RenderPipeline {
    let sway = drawable.sways(wind);
    if drawable.impostor.is_some() {
        return impostor_pipeline(pipelines, sway);
    }
    if drawable.terrain.is_some() {
        return pipelines.terrain_faded.as_ref().expect("built for terrain");
    }
    &pipelines.meshes[&MeshPipelineKey {
        alpha_mode: drawable.alpha_mode,
        skinned,
        two_sided: drawable.double_sided,
        faded: true,
        sway,
    }]
}

/// An impostor's pipeline (ADR-0069), its card bent by the wind when it
/// sways (ADR-0082).
fn impostor_pipeline(pipelines: &MainPipelines, sway: bool) -> &wgpu::RenderPipeline {
    let pipeline = match sway {
        true => &pipelines.impostor_sway,
        false => &pipelines.impostor,
    };
    pipeline.as_ref().expect("built for impostors")
}
