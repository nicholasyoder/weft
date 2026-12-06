mod core;
mod extract;
mod frame;
mod lighting;
mod particles_gpu;
mod pipelines;
mod post;
mod probes;
mod resources;
mod shadows;
mod sky;
#[cfg(test)]
mod test_support;
mod ui;
mod uniforms;

use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::path::Path;

use lru::LruCache;

use self::core::supported_msaa_counts;
use self::extract::extract_scene;
use self::lighting::{build_lights_bind_group, IblSource, LightsBindings};
use self::pipelines::{build_shadow_pipeline, skinned_vertex_layout, vertex_layout, MainPipelines};
use self::post::FrameTargets;
use self::probes::probe_cube_array;
use self::resources::{
    create_white_texture_bind_group, read_back, upload_brdf_lut, upload_flat_normal_view,
    upload_mesh, upload_white_texture_view, MaterialTextures, MeshBuffers, SkinnedBuffers,
};
use self::shadows::{
    local_shadow_maps, shadow_map_array, ShadowLayer, ShadowLayerKey, SHADOW_CASCADES,
    SHADOW_MAP_SIZE,
};
use self::sky::{SkyKey, SKY_VIEW_CAPACITY};
use self::uniforms::{
    GpuLight, GpuProbe, GpuShadowView, LightingUniforms, ParticleFrameUniform, SkyParams,
    TonemapParams,
};
use crate::batch::{
    draw_bind_group_layout, DrawBuffers, MaterialUniform, RenderStats, ViewUniform,
};
use crate::components::AlphaMode;
use crate::drawables::DrawableCache;
use crate::error::RenderError;
use crate::ibl;
use crate::mesh;
use crate::terrain::TerrainGpu;
use crate::text::{self, GlyphAtlas};
use engine_core::EnvironmentSettings;

pub(crate) use self::core::GraphicsCore;
pub(crate) use self::lighting::MAX_LIGHTS;
pub use self::probes::MAX_LIGHT_PROBES;
pub use self::shadows::{LOCAL_SHADOW_SIZE, MAX_LOCAL_SHADOW_VIEWS, MAX_SINGLE_VIEW_CONE_DEGREES};

/// The offscreen output format `render_scene` reads back. The 3D passes
/// never write it directly — see `HDR_FORMAT`.
const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// The main pass's color target: linear scene radiance, unclamped, so
/// values above 1.0 survive until the tone-map pass maps them into the
/// output format (rendering design doc, step 1). `Rgba16Float` is
/// renderable, blendable, and sampleable in WebGPU core, so it needs no
/// optional feature — lavapipe included.
const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// Fixed capacity for the mesh/texture/skin/font caches below — bounds
/// long-running `engine play`/`--watch` sessions with hot-reloaded assets
/// (previously unbounded `HashMap`s, a real leak risk). Revisit if a real
/// workload needs tuning; no fixture today approaches this many distinct
/// live assets, so eviction never triggers in tests.
const CACHE_CAPACITY: NonZeroUsize = NonZeroUsize::new(256).unwrap();
/// Everything device-dependent: shaders, bind group layouts, the 3D
/// pipelines (which always target `HDR_FORMAT`), UI/tone-map pipeline
/// caches (keyed by output format, since an offscreen render and a
/// windowed surface may use different formats), size-keyed frame targets,
/// and every mesh/texture/sampler resource — built once and reused across
/// frames. Persisting this (instead of rebuilding it on every call, as the
/// pre-Phase-8 code did) is what makes a real-time loop viable: mesh and
/// texture uploads stop happening every single frame.
pub struct RenderContext {
    // Rust drops struct fields in declaration order (top to bottom) — the
    // opposite of local-variable drop order (reverse declaration), which is
    // what the pre-Phase-8 single-function `render()` relied on implicitly
    // (device/instance declared first, so dropped last). `core` is
    // declared *last* here purely as a defensive precaution so every GPU
    // resource below (which depends on `core.device`) is still dropped
    // before it, matching that same safe ordering — not a confirmed fix for
    // any specific bug (the actual SIGSEGV root-caused during this phase
    // was the `set_object_name`/debug-labels issue fixed in
    // `make_instance`; see ADR-0010), just no reason to risk the opposite.
    // Group 0 of every mesh pipeline (ADR-0055, `draw_bindings.wgsl`): the
    // view and material uniforms at dynamic offsets `draw_stride` apart,
    // the frame's model matrices and visible lists. `main_draws` holds the
    // frame's, `capture_draws` the light probes' captures'; each grows and
    // is never shrunk. `stats` is what the last frame drew.
    draw_layout: wgpu::BindGroupLayout,
    draw_stride: usize,
    main_draws: Option<DrawBuffers>,
    capture_draws: Option<DrawBuffers>,
    stats: RenderStats,
    // What the last frames drew from, kept across frames (ADR-0058): the
    // drawables, their GPU state, the frame's tables and each view's
    // batches. Taken out of `self` while a frame draws from it.
    drawable_cache: DrawableCache,
    // Set by the mesh and texture caches when they evict an entry, which a
    // cached drawable may still hold (`prepare_cached`).
    assets_evicted: bool,
    // What each shadow map layer holds, by the frame that last drew it
    // (ADR-0058): a pass whose key matches would draw the same depth again,
    // so it's skipped. Cleared whenever anything else writes the layers (a
    // probe capture) or they're reallocated.
    shadow_layers: HashMap<ShadowLayer, ShadowLayerKey>,
    // How many of the last frame's shadow views were drawn, not kept.
    shadow_passes_drawn: u32,
    texture_bind_group_layout: wgpu::BindGroupLayout,
    // The 3D pipelines always target `HDR_FORMAT`, whatever the output
    // format, but their sample count follows `Camera.msaa` (ADR-0032), so
    // they're cached per sample count, and with or without haze, and built
    // on first use from these shaders and layouts. `main_pipelines` holds
    // the static, skinned, and sky pipelines for each pair seen; `msaa_supported` is what this
    // device can do, checked before any of them is built.
    shader: wgpu::ShaderModule,
    pipeline_layout: wgpu::PipelineLayout,
    skinned_shader: wgpu::ShaderModule,
    skinned_pipeline_layout: wgpu::PipelineLayout,
    sky_shader: wgpu::ShaderModule,
    sky_pipeline_layout: wgpu::PipelineLayout,
    main_pipelines: HashMap<(u32, bool), MainPipelines>,
    msaa_supported: Vec<u32>,
    sampler: wgpu::Sampler,
    // Shared 1x1 white view — the "no texture here" default for *any* of
    // the texture bind group's slots (base color, and since Phase 2,
    // metallic-roughness too): white is simultaneously a no-op color tint
    // and a no-op rough/metal multiplier, so one texture covers both.
    white_view: wgpu::TextureView,
    // Shared 1x1 flat-tangent-space-normal view `(128,128,255)` — decodes to
    // `(0,0,1)`, the "no perturbation" default for the normal-map slot
    // (Phase 3). Plain white would decode to an out-of-range direction, so
    // this can't reuse `white_view`.
    flat_normal_view: wgpu::TextureView,
    white_bind_group: wgpu::BindGroup,
    cube_buffers: MeshBuffers,
    /// An impostor's card (ADR-0069): four corners whose UVs place them on
    /// the card, at corners of the unit sphere's box, which bounds it.
    impostor_buffers: MeshBuffers,
    plane_buffers: MeshBuffers,
    sphere_buffers: MeshBuffers,
    // Keyed by (mesh_hash, tangent_hash) — Phase 3 lets a `MeshRef`
    // reference an independent tangent-data asset, so the bare mesh hash no
    // longer uniquely identifies the vertex buffer a drawable needs (same
    // reasoning `texture_cache`/`skin_cache` already apply).
    mesh_cache: LruCache<(String, Option<String>), MeshBuffers>,
    // Keyed by every texture slot a material can fill (`MaterialTextures`):
    // since Phase 2 a material references several independent textures, so
    // no one hash alone identifies the bind group a drawable needs.
    texture_cache: LruCache<MaterialTextures, wgpu::BindGroup>,
    // Skinned mesh pass — a second shader/pipeline (opaque, same depth
    // settings as the 3D pipeline; not alpha-blended like the UI pass
    // below) with a third bind group carrying a per-draw joint-matrix
    // storage buffer. See ADR-0015.
    joint_bind_group_layout: wgpu::BindGroupLayout,
    // Keyed by (mesh_hash, skin_hash) — a mesh could in principle be
    // referenced with different skins, though `engine import` never
    // produces that today.
    skin_cache: LruCache<(String, String, Option<String>), SkinnedBuffers>,
    // The skinned meshes' joint matrices, one buffer per entity (Phase 6),
    // updated in place each frame and evicted at the end of `draw()` once
    // its entity is gone. Shared by the main, shadow and capture passes,
    // which all fill it from the same `JointPalette` matrices.
    joint_pool: HashMap<hecs::Entity, (wgpu::Buffer, wgpu::BindGroup)>,
    // UI/text pass — a second shader/pipeline (alpha-blended, depth-always)
    // reusing `texture_bind_group_layout` above for its glyph atlas
    // textures, since an R8Unorm atlas fits that same layout shape. See
    // ADR-0014. It has its own `ui_sampler`: glyphs draw at 1:1 in screen
    // space, so the material sampler's anisotropic filtering (ADR-0026)
    // would only blur them, differently per driver.
    ui_sampler: wgpu::Sampler,
    ui_shader: wgpu::ShaderModule,
    ui_bind_group_layout: wgpu::BindGroupLayout,
    ui_pipeline_layout: wgpu::PipelineLayout,
    ui_pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    default_atlas: GlyphAtlas,
    font_cache: LruCache<String, GlyphAtlas>,
    // Lights (Phase 4) — one shared bind group carrying every light in the
    // scene. Shared by both the plain and skinned pipelines. Since Phase 5
    // this layout also carries the shadow map texture/sampler (bindings
    // 1/2) — adding a fourth bind group for them would exceed wgpu's
    // confirmed default `max_bind_groups` limit on the skinned pipeline,
    // already at 4. Built once here, not per `draw()` call (Phase 6) —
    // `shadow_map_view` was already stable across frames, and
    // `lights_buffer` now is too (updated via `queue.write_buffer` each
    // frame instead of recreated), so the bind group itself never needs to
    // change shape frame to frame.
    //
    // Since ADR-0030 the light list itself is a separate storage buffer
    // (binding 3), allocated once at `MAX_LIGHTS` capacity so the bind
    // group still never changes shape; `lights_buffer` holds the rest.
    lights_buffer: wgpu::Buffer,
    light_list_buffer: wgpu::Buffer,
    lights_bind_group: wgpu::BindGroup,
    // Kept to rebuild `lights_bind_group` when the local shadow maps grow
    // (ADR-0051), the one time its shape changes.
    lights_bind_group_layout: wgpu::BindGroupLayout,
    shadow_sampler: wgpu::Sampler,
    brdf_lut_view: wgpu::TextureView,
    ibl_sampler: wgpu::Sampler,
    // Local lights' shadow maps (ADR-0051): a depth texture array, one
    // `LOCAL_SHADOW_SIZE`² layer per view, allocated on first use and
    // grown (never shrunk) to the most views a frame has needed, rounded
    // up to a power of two. Until then binding 8 holds a 1x1 placeholder
    // no light reads. `local_shadow_layers` are the per-layer render
    // targets; `shadow_views_buffer` (binding 9) is allocated once at
    // `MAX_LOCAL_SHADOW_VIEWS`.
    local_shadow_layers: Vec<wgpu::TextureView>,
    local_shadow_array_view: wgpu::TextureView,
    shadow_views_buffer: wgpu::Buffer,
    // Shadow map render pass (Phase 5) — depth-only, fixed resolution
    // (`SHADOW_MAP_SIZE`): built once here, not per `draw()` call (the
    // shadow map's size never depends on the output surface's width/height
    // the way the main depth buffer does). The shader/pipeline-layouts that
    // build these pipelines aren't kept — nothing rebuilds a shadow
    // pipeline lazily, so once built there's no further use for them.
    //
    // Indexed `[two_sided][cutout][skinned]`. Cutouts (ADR-0048) have a
    // fragment stage that drops texels under the material's cutoff, so
    // they need the material textures too; every other drawable is
    // depth-only. Double-sided materials (ADR-0049) and meshes with
    // `MeshRef.two_sided_shadow` (ADR-0053) draw with no culling.
    shadow_pipelines: [[[wgpu::RenderPipeline; 2]; 2]; 2],
    /// Impostors' shadows (ADR-0069): their cards facing the light.
    impostor_shadow_pipeline: wgpu::RenderPipeline,
    // The sun's cascades (ADR-0052): the array view the lighting group
    // binds (binding 1) and one render target per cascade.
    shadow_map_view: wgpu::TextureView,
    cascade_layers: Vec<wgpu::TextureView>,
    // Tone-map pass (rendering design doc, step 1) — a fullscreen triangle
    // reading `FrameTargets::hdr_view` and writing the output format, so
    // its pipeline is cached per output format like the UI pipeline's.
    tonemap_shader: wgpu::ShaderModule,
    tonemap_bind_group_layout: wgpu::BindGroupLayout,
    tonemap_pipeline_layout: wgpu::PipelineLayout,
    tonemap_pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    tonemap_params_buffer: wgpu::Buffer,
    // Bloom (ADR-0038): fullscreen passes between the main pass and the
    // tone map, all writing `HDR_FORMAT`, so built once here. The chain's
    // textures and bind groups are per size, in `FrameTargets`.
    bloom_bind_group_layout: wgpu::BindGroupLayout,
    bloom_sampler: wgpu::Sampler,
    bloom_downsample_karis: wgpu::RenderPipeline,
    bloom_downsample: wgpu::RenderPipeline,
    bloom_upsample: wgpu::RenderPipeline,
    // Sky pass (ADR-0025) — a fullscreen triangle at the far plane, drawn
    // last in the main pass. Its bind group holds the environment map and
    // the crossfade's second map (ADR-0040; the first again when there's
    // none), so it's rebuilt only when either hash changes. Uploaded maps
    // are kept by hash, two at most, so changing one map of the pair
    // doesn't re-upload the other.
    sky_bind_group_layout: wgpu::BindGroupLayout,
    sky_sampler: wgpu::Sampler,
    sky_params_buffer: wgpu::Buffer,
    sky_views: LruCache<SkyKey, wgpu::TextureView>,
    sky_cache: Option<((SkyKey, Option<SkyKey>), wgpu::BindGroup)>,
    // Particles (ADR-0039): additive billboards drawn last in the main
    // pass. One bind group per sprite texture (`None` binds 1x1 white and
    // the shader draws a soft disc), sharing one per-frame uniform. The
    // instance buffer grows to the largest frame seen and is rewritten
    // each frame.
    particle_shader: wgpu::ShaderModule,
    particle_bind_group_layout: wgpu::BindGroupLayout,
    particle_pipeline_layout: wgpu::PipelineLayout,
    particle_sampler: wgpu::Sampler,
    particle_frame_buffer: wgpu::Buffer,
    particle_bind_groups: LruCache<Option<String>, wgpu::BindGroup>,
    particle_instances: Option<wgpu::Buffer>,
    // Image-based lighting (ADR-0031). The prefiltered specular cube is
    // allocated once at a fixed size and bound once in `lights_bind_group`
    // (bindings 4-6, with the BRDF LUT and sampler); a new environment
    // only rewrites its texels, so the bind group never changes shape.
    //
    // The crossfade (ADR-0040) has a second, identical cube for `map_b`
    // at binding 7, always allocated so the bind group keeps one shape.
    // Each slot is rebuilt only when its own source changes, so ramping
    // `map_blend` never prefilters anything.
    ibl_specular: wgpu::Texture,
    ibl_source: Option<IblSource>,
    ibl_irradiance_sh: [[f32; 4]; 9],
    /// The sky's irradiance on an upward plane (`ibl::Ibl::sky_up`), for
    /// the ground's radiance (ADR-0045).
    ibl_sky_up: [f32; 3],
    /// The sky's color for haze, in the map's frame (`ibl::Ibl::haze_sky`,
    /// ADR-0071).
    ibl_haze_sky: Vec<[f32; 3]>,
    ibl_specular_b: wgpu::Texture,
    ibl_source_b: Option<IblSource>,
    ibl_irradiance_sh_b: [[f32; 4]; 9],
    ibl_sky_up_b: [f32; 3],
    ibl_haze_sky_b: Vec<[f32; 3]>,
    // Light probes (ADR-0054). `probe_buffer` (binding 10) holds every
    // probe's box and SH, allocated once at `MAX_LIGHT_PROBES`;
    // `probe_cubes` (binding 11) is a cube array, two cubes per probe,
    // grown (never shrunk) to a power of two of probes, a 1x1 placeholder
    // until a scene has one, which rebuilds the lighting bind group.
    // `probe_key` is everything the last capture saw, byte for byte; a
    // frame whose probes would see anything else recaptures them, so a
    // reused context renders exactly what a fresh one would.
    probe_buffer: wgpu::Buffer,
    probe_cubes: wgpu::Texture,
    probe_capacity: usize,
    probe_key: Option<Vec<u8>>,
    // The capture's pipelines: the mesh shaders' `fs_capture*` entry
    // points into two `PROBE_FORMAT` targets, with group 0 the shadow
    // passes' dynamic-offset uniforms. Keyed by alpha mode, skinning and
    // double-sidedness, and built on first use.
    capture_pipeline_layout: wgpu::PipelineLayout,
    skinned_capture_pipeline_layout: wgpu::PipelineLayout,
    capture_pipelines: HashMap<(AlphaMode, bool, bool), wgpu::RenderPipeline>,
    // Heightmap terrain (ADR-0070): its layout, shader, textures, chunk
    // meshes and geometries.
    terrain: TerrainGpu,
    targets: Option<FrameTargets>,
    core: GraphicsCore,
}

impl RenderContext {
    pub fn new_headless(backends: wgpu::Backends) -> Result<Self, RenderError> {
        Self::from_core(GraphicsCore::new_headless(backends)?)
    }

    pub(crate) fn from_core(core: GraphicsCore) -> Result<Self, RenderError> {
        let device = &core.device;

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

        // Group 0 of every mesh pipeline (ADR-0055).
        let draw_layout = draw_bind_group_layout(device);
        let draw_stride = std::mem::size_of::<ViewUniform>()
            .max(std::mem::size_of::<MaterialUniform>())
            .next_multiple_of(device.limits().min_uniform_buffer_offset_alignment as usize);

        let texture_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("weft-texture-layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                    // Metallic-roughness texture (Phase 2) — reuses the
                    // same sampler at binding 1, glTF's own base-color and
                    // metallic-roughness textures are required to be
                    // sampler-compatible, and this engine already has
                    // exactly one shared sampler.
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    // Normal map (Phase 3) — reuses the same shared sampler
                    // too, same reasoning as binding 2 above.
                    wgpu::BindGroupLayoutEntry {
                        binding: 3,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    // Emissive texture (ADR-0037) — a slot in this group,
                    // not a new group: the skinned pipeline is already at
                    // wgpu's default 4. Same shared sampler.
                    wgpu::BindGroupLayoutEntry {
                        binding: 4,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    // Occlusion map (ADR-0043), R channel, linear. Often
                    // the same texture as binding 2 (an ORM/ARM map), in
                    // which case it's the same view, not a second upload.
                    wgpu::BindGroupLayoutEntry {
                        binding: 5,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                ],
            });

        // The lighting group, fragment-only (no vertex-stage light math).
        // Shared by the plain and skinned pipelines; the skinned pipeline
        // lands at exactly 4 bind groups with this added, wgpu's default
        // `max_bind_groups`, so new per-frame lighting resources go in here
        // as more bindings rather than as a 5th group (ADR-0030):
        //   0  `LightingUniforms` (cascades, light count, ambient)
        //   1  the sun's cascades (depth array, ADR-0052)
        //   2  shadow comparison sampler
        //   3  light list (read-only storage, `array<GpuLight>`)
        //   4  prefiltered specular cube   5  BRDF LUT
        //   6  IBL filtering sampler (ADR-0031; irradiance is SH in 0)
        //   7  `map_b`'s specular cube (ADR-0040)
        //   8  local shadow maps (depth array)   9  their views (ADR-0051)
        //  10  light probes (storage)  11  their cubes (cube array, ADR-0054)
        let lights_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("weft-lights-layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Depth,
                            view_dimension: wgpu::TextureViewDimension::D2Array,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 3,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: wgpu::BufferSize::new(
                                std::mem::size_of::<GpuLight>() as u64,
                            ),
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 4,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::Cube,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 5,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 6,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 7,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::Cube,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 8,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Depth,
                            view_dimension: wgpu::TextureViewDimension::D2Array,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 9,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: wgpu::BufferSize::new(
                                std::mem::size_of::<GpuShadowView>() as u64,
                            ),
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 10,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: wgpu::BufferSize::new(
                                std::mem::size_of::<GpuProbe>() as u64,
                            ),
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 11,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::CubeArray,
                            multisampled: false,
                        },
                        count: None,
                    },
                ],
            });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("weft-pipeline-layout"),
            bind_group_layouts: &[
                Some(&draw_layout),
                Some(&texture_bind_group_layout),
                Some(&lights_bind_group_layout),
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

        let joint_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("weft-joint-layout"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                }],
            });

        let skinned_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-skinned-pipeline-layout"),
                bind_group_layouts: &[
                    Some(&draw_layout),
                    Some(&texture_bind_group_layout),
                    Some(&joint_bind_group_layout),
                    Some(&lights_bind_group_layout),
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
                bind_group_layouts: &[Some(&draw_layout)],
                immediate_size: 0,
            });
        let skinned_shadow_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-skinned-shadow-pipeline-layout"),
                bind_group_layouts: &[Some(&draw_layout), Some(&joint_bind_group_layout)],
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
                bind_group_layouts: &[Some(&draw_layout), Some(&texture_bind_group_layout)],
                immediate_size: 0,
            });
        let skinned_shadow_cutout_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-skinned-shadow-cutout-pipeline-layout"),
                bind_group_layouts: &[
                    Some(&draw_layout),
                    Some(&texture_bind_group_layout),
                    Some(&joint_bind_group_layout),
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
        // The sun's cascades (ADR-0052), one layer each.
        let (shadow_map_view, cascade_layers) = shadow_map_array(
            device,
            "weft-shadow-cascades",
            SHADOW_MAP_SIZE,
            SHADOW_CASCADES as u32,
        );
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("weft-shadow-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });

        let cube_buffers = upload_mesh(device, &mesh::cube());
        let impostor_buffers = upload_mesh(device, &mesh::impostor_card());
        let plane_buffers = upload_mesh(device, &mesh::plane());
        let sphere_buffers = upload_mesh(device, &mesh::sphere());

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("weft-sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            address_mode_w: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            // Trilinear, plus 16x anisotropic for surfaces seen at grazing
            // angles (floors, roads). wgpu quietly drops this to 1x on
            // adapters without anisotropic filtering.
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 16,
            ..Default::default()
        });
        // Untextured drawables sample a shared 1x1 white texture rather than
        // branching in the shader — white * color reproduces the flat-color
        // look exactly, and white as a rough/metal multiplier is likewise a
        // no-op, so one shader code path covers both cases.
        let white_view = upload_white_texture_view(device, &core.queue);
        let flat_normal_view = upload_flat_normal_view(device, &core.queue);
        let white_bind_group = create_white_texture_bind_group(
            device,
            &texture_bind_group_layout,
            &sampler,
            &white_view,
            &flat_normal_view,
        );

        let ui_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("weft-ui-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../ui_shader.wgsl").into()),
        });

        let ui_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("weft-ui-uniform-layout"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                }],
            });

        let ui_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("weft-ui-pipeline-layout"),
            bind_group_layouts: &[
                Some(&ui_bind_group_layout),
                Some(&texture_bind_group_layout),
            ],
            immediate_size: 0,
        });

        let ui_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("weft-ui-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let default_atlas = GlyphAtlas::build(
            device,
            &core.queue,
            &texture_bind_group_layout,
            &ui_sampler,
            text::DEFAULT_FONT_BYTES,
        )?;

        // Built once, not per `draw()` call (Phase 6) — sized for the
        // `LightingUniforms` struct up front and filled via
        // `queue.write_buffer` every frame from here on, same as every other
        // per-frame GPU resource this phase pools. The light list is sized
        // for `MAX_LIGHTS` (64 KiB) so it never has to grow and force a
        // bind-group rebuild (ADR-0030).
        let lights_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-lights-uniforms"),
            size: std::mem::size_of::<LightingUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let light_list_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-light-list"),
            size: (MAX_LIGHTS * std::mem::size_of::<GpuLight>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // IBL (ADR-0031): the specular cube starts empty (black) and is
        // filled by `draw()` for whatever environment the scene has; the
        // BRDF LUT never changes. Clamp-to-edge so the LUT's n·v = 1 and
        // roughness = 1 edges don't wrap; cube sampling is seamless anyway.
        let specular_cube = |label| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: ibl::SPECULAR_SIZE,
                    height: ibl::SPECULAR_SIZE,
                    depth_or_array_layers: 6,
                },
                mip_level_count: ibl::SPECULAR_LEVELS,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgb9e5Ufloat,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };
        let ibl_specular = specular_cube("weft-ibl-specular");
        // The crossfade's second environment (ADR-0040): the same shape,
        // left black until a scene sets `map_b`.
        let ibl_specular_b = specular_cube("weft-ibl-specular-b");
        let brdf_lut_view = upload_brdf_lut(device, &core.queue);
        let ibl_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("weft-ibl-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let (local_shadow_array_view, local_shadow_layers) = local_shadow_maps(device, 0);
        let shadow_views_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-shadow-views"),
            size: (MAX_LOCAL_SHADOW_VIEWS * std::mem::size_of::<GpuShadowView>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let probe_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-light-probes"),
            size: (MAX_LIGHT_PROBES * std::mem::size_of::<GpuProbe>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let probe_cubes = probe_cube_array(device, 0);
        let lights_bind_group = build_lights_bind_group(
            device,
            &lights_bind_group_layout,
            &LightsBindings {
                lights_buffer: &lights_buffer,
                shadow_map_view: &shadow_map_view,
                shadow_sampler: &shadow_sampler,
                light_list_buffer: &light_list_buffer,
                ibl_specular: &ibl_specular,
                brdf_lut_view: &brdf_lut_view,
                ibl_sampler: &ibl_sampler,
                ibl_specular_b: &ibl_specular_b,
                local_shadow_maps: &local_shadow_array_view,
                shadow_views_buffer: &shadow_views_buffer,
                probe_buffer: &probe_buffer,
                probe_cubes: &probe_cubes,
            },
        );
        // A probe's capture (ADR-0054) draws with the mesh shaders and the
        // same group 0 (ADR-0055), into its own draw buffers: six faces of
        // every probe draw the scene.
        let capture_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-capture-pipeline-layout"),
                bind_group_layouts: &[
                    Some(&draw_layout),
                    Some(&texture_bind_group_layout),
                    Some(&lights_bind_group_layout),
                ],
                immediate_size: 0,
            });
        let terrain = TerrainGpu::new(device, &draw_layout, &lights_bind_group_layout);
        let skinned_capture_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-skinned-capture-pipeline-layout"),
                bind_group_layouts: &[
                    Some(&draw_layout),
                    Some(&texture_bind_group_layout),
                    Some(&joint_bind_group_layout),
                    Some(&lights_bind_group_layout),
                ],
                immediate_size: 0,
            });

        let tonemap_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("weft-tonemap-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../tonemap_shader.wgsl").into()),
        });
        let tonemap_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("weft-tonemap-layout"),
                entries: &[
                    // Read with `textureLoad` (one HDR texel per output
                    // pixel, same size), so no sampler and no filtering.
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: false },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    // The bloom chain's level 0, sampled bilinearly.
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 3,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });
        let tonemap_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-tonemap-pipeline-layout"),
                bind_group_layouts: &[Some(&tonemap_bind_group_layout)],
                immediate_size: 0,
            });
        let tonemap_params_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-tonemap-params"),
            size: std::mem::size_of::<TonemapParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let bloom_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("weft-bloom-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../bloom_shader.wgsl").into()),
        });
        let bloom_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("weft-bloom-layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });
        let bloom_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-bloom-pipeline-layout"),
                bind_group_layouts: &[Some(&bloom_bind_group_layout)],
                immediate_size: 0,
            });
        // Bilinear and clamped, so the 13-tap and tent filters' taps
        // between texels are hardware-averaged and the frame's edges
        // repeat rather than wrap or darken.
        let bloom_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("weft-bloom-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let bloom_pipeline = |label, entry_point, blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&bloom_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &bloom_shader,
                    entry_point: Some("vs_main"),
                    buffers: &[],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &bloom_shader,
                    entry_point: Some(entry_point),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: HDR_FORMAT,
                        blend,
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
        };
        let bloom_downsample_karis = bloom_pipeline(
            "weft-bloom-downsample-karis-pipeline",
            "fs_downsample_karis",
            None,
        );
        let bloom_downsample =
            bloom_pipeline("weft-bloom-downsample-pipeline", "fs_downsample", None);
        // Additive: each upsample lands on top of the level's own
        // downsample, which the pass loads rather than clears.
        let additive = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let bloom_upsample = bloom_pipeline(
            "weft-bloom-upsample-pipeline",
            "fs_upsample",
            Some(wgpu::BlendState {
                color: additive,
                alpha: additive,
            }),
        );

        let sky_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("weft-sky-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../sky_shader.wgsl").into()),
        });
        let sky_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("weft-sky-layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                    // The crossfade's second map (ADR-0040).
                    wgpu::BindGroupLayoutEntry {
                        binding: 3,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                ],
            });
        let sky_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("weft-sky-pipeline-layout"),
            bind_group_layouts: &[Some(&sky_bind_group_layout)],
            immediate_size: 0,
        });
        // Horizontal wrap across the equirect's u = 0/1 seam; clamp at the
        // poles.
        let sky_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("weft-sky-sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let sky_params_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-sky-params"),
            size: std::mem::size_of::<SkyParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let particle_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("weft-particle-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../particle_shader.wgsl").into()),
        });
        let particle_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("weft-particle-layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::VERTEX,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });
        let particle_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-particle-pipeline-layout"),
                bind_group_layouts: &[Some(&particle_bind_group_layout)],
                immediate_size: 0,
            });
        // A sprite is one image across the quad: clamp, so its edge texels
        // don't wrap around.
        let particle_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("weft-particle-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let particle_frame_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-particle-frame"),
            size: std::mem::size_of::<ParticleFrameUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let msaa_supported = supported_msaa_counts(&core.adapter, device);

        Ok(Self {
            draw_layout,
            draw_stride,
            main_draws: None,
            capture_draws: None,
            stats: RenderStats::default(),
            drawable_cache: DrawableCache::default(),
            assets_evicted: false,
            shadow_layers: HashMap::new(),
            shadow_passes_drawn: 0,
            texture_bind_group_layout,
            shader,
            pipeline_layout,
            skinned_shader,
            skinned_pipeline_layout,
            sky_shader,
            sky_pipeline_layout,
            main_pipelines: HashMap::new(),
            msaa_supported,
            sampler,
            ui_sampler,
            white_view,
            flat_normal_view,
            white_bind_group,
            cube_buffers,
            impostor_buffers,
            plane_buffers,
            sphere_buffers,
            mesh_cache: LruCache::new(CACHE_CAPACITY),
            texture_cache: LruCache::new(CACHE_CAPACITY),
            joint_bind_group_layout,
            skin_cache: LruCache::new(CACHE_CAPACITY),
            joint_pool: HashMap::new(),
            ui_shader,
            ui_bind_group_layout,
            ui_pipeline_layout,
            ui_pipelines: HashMap::new(),
            default_atlas,
            font_cache: LruCache::new(CACHE_CAPACITY),
            lights_buffer,
            light_list_buffer,
            lights_bind_group,
            lights_bind_group_layout,
            shadow_sampler,
            brdf_lut_view,
            ibl_sampler,
            local_shadow_layers,
            local_shadow_array_view,
            shadow_views_buffer,
            shadow_pipelines,
            impostor_shadow_pipeline,
            shadow_map_view,
            cascade_layers,
            tonemap_shader,
            tonemap_bind_group_layout,
            tonemap_pipeline_layout,
            tonemap_pipelines: HashMap::new(),
            tonemap_params_buffer,
            bloom_bind_group_layout,
            bloom_sampler,
            bloom_downsample_karis,
            bloom_downsample,
            bloom_upsample,
            sky_bind_group_layout,
            sky_sampler,
            sky_params_buffer,
            sky_views: LruCache::new(SKY_VIEW_CAPACITY),
            sky_cache: None,
            particle_shader,
            particle_bind_group_layout,
            particle_pipeline_layout,
            particle_sampler,
            particle_frame_buffer,
            particle_bind_groups: LruCache::new(CACHE_CAPACITY),
            particle_instances: None,
            ibl_specular,
            ibl_source: None,
            ibl_irradiance_sh: [[0.0; 4]; 9],
            ibl_sky_up: [0.0; 3],
            ibl_specular_b,
            ibl_source_b: None,
            ibl_irradiance_sh_b: [[0.0; 4]; 9],
            ibl_sky_up_b: [0.0; 3],
            ibl_haze_sky: Vec::new(),
            ibl_haze_sky_b: Vec::new(),
            probe_buffer,
            probe_cubes,
            probe_capacity: 0,
            probe_key: None,
            capture_pipeline_layout,
            skinned_capture_pipeline_layout,
            capture_pipelines: HashMap::new(),
            terrain,
            targets: None,
            core,
        })
    }

    /// The `Camera.msaa` sample counts this context's adapter can render
    /// the main pass at (ADR-0032). Always includes 1 and 4.
    pub fn supported_msaa(&self) -> &[u32] {
        &self.msaa_supported
    }

    /// What the last frame drew (ADR-0055): mesh draw calls, instances and
    /// culled drawables, per kind of pass.
    pub fn last_stats(&self) -> RenderStats {
        self.stats
    }

    pub(crate) fn device(&self) -> &wgpu::Device {
        &self.core.device
    }

    pub(crate) fn queue(&self) -> &wgpu::Queue {
        &self.core.queue
    }
}

/// Renders `world` at `width`x`height` and returns the pixels. Builds a
/// fresh, one-shot `RenderContext` every call — the right tradeoff for a
/// single PNG export, but not for a real-time loop (see
/// `render_scene_with_context` / `WindowRenderer` for the persisted-context
/// path a live loop should use instead).
pub fn render_scene(
    world: &hecs::World,
    width: u32,
    height: u32,
    assets_dir: &Path,
    environment: EnvironmentSettings,
) -> Result<image::RgbaImage, RenderError> {
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN)?;
    render_scene_with_context(&mut ctx, world, width, height, assets_dir, environment)
}

/// Like `render_scene`, but reuses an existing `RenderContext` (device,
/// pipelines, mesh/texture caches) instead of building a new one — the path
/// a caller rendering many frames (a live loop, a batch of scenes) should
/// use. Not itself called by `WindowRenderer` — windowed presentation has
/// no CPU pixel readback at all (see `WindowRenderer::render`), which is
/// the actual perf-relevant difference; this fn's `read_back` stall is fine
/// once per `engine render` invocation, not fine per frame.
pub fn render_scene_with_context(
    ctx: &mut RenderContext,
    world: &hecs::World,
    width: u32,
    height: u32,
    assets_dir: &Path,
    environment: EnvironmentSettings,
) -> Result<image::RgbaImage, RenderError> {
    check_size(&ctx.core.device, width, height)?;
    let scene = extract_scene(
        world,
        width,
        height,
        environment,
        &mut ctx.drawable_cache,
        &mut ctx.terrain.geometries,
        Some(assets_dir),
    )?;

    let color_texture = ctx.core.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("weft-color-target"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: COLOR_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let color_view = color_texture.create_view(&wgpu::TextureViewDescriptor::default());

    let mut encoder = ctx
        .core
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("weft-render-encoder"),
        });
    ctx.draw(
        &mut encoder,
        &scene,
        &color_view,
        COLOR_FORMAT,
        width,
        height,
        assets_dir,
    )?;
    read_back(
        &ctx.core.device,
        &ctx.core.queue,
        encoder,
        &color_texture,
        width,
        height,
    )
}

/// `RENDER_INVALID_SIZE` unless each side is from 1 to the device's
/// largest 2D texture: a zero side has no aspect ratio, and a target past
/// the limit can't be created.
pub(crate) fn check_size(
    device: &wgpu::Device,
    width: u32,
    height: u32,
) -> Result<(), RenderError> {
    let max = device.limits().max_texture_dimension_2d;
    if (1..=max).contains(&width) && (1..=max).contains(&height) {
        Ok(())
    } else {
        Err(RenderError::InvalidSize { width, height, max })
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_to_surface(
    ctx: &mut RenderContext,
    world: &hecs::World,
    color_view: &wgpu::TextureView,
    color_format: wgpu::TextureFormat,
    width: u32,
    height: u32,
    assets_dir: &Path,
    environment: EnvironmentSettings,
) -> Result<wgpu::CommandBuffer, RenderError> {
    let scene = extract_scene(
        world,
        width,
        height,
        environment,
        &mut ctx.drawable_cache,
        &mut ctx.terrain.geometries,
        Some(assets_dir),
    )?;
    let mut encoder = ctx
        .core
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("weft-window-render-encoder"),
        });
    ctx.draw(
        &mut encoder,
        &scene,
        color_view,
        color_format,
        width,
        height,
        assets_dir,
    )?;
    Ok(encoder.finish())
}
