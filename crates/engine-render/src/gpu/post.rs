use crate::gpu::GpuQueue;
use std::collections::HashMap;

use super::ambient_occlusion::{OcclusionPipelines, OcclusionSettings, OcclusionTargets};
use super::frame::color_pass;
use super::pipelines::{fullscreen_pipeline, IndirectTarget};
use super::see_through::SceneReads;
use super::timing::{GpuTimer, Mark};
use super::uniforms::TonemapParams;
use super::{DEPTH_FORMAT, HDR_FORMAT};
use crate::components::Tonemap;

/// The scene camera's tone-mapping inputs, extracted from `Camera`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct TonemapSettings {
    /// Stops (EV); the shader multiplies radiance by `2^exposure`.
    pub(super) exposure: f32,
    pub(super) operator: Tonemap,
    /// `Camera.bloom`, validated to `[0, 1]`; `0` skips the bloom passes.
    pub(super) bloom: f32,
}

/// The most levels a bloom chain has (ADR-0038). Only very large frames
/// reach it: `bloom_level_count` stops the chain when its smallest level's
/// short side is 4–7 texels, which takes 8 levels at 1024 px and up.
const MAX_BLOOM_LEVELS: u32 = 8;

/// How many levels the bloom chain has for a `width`x`height` frame. Level
/// `i` is the frame halved `i + 1` times (`bloom_level_size`). The chain
/// stops two halvings short of 1 texel on the short side, so its last level
/// is 4–7 texels across: the glow's reach is then a fixed fraction of the
/// frame, whatever its resolution. Never 0, so a 1x1 or 3x2 frame still
/// gets a valid (if pointless) one-level chain rather than a panic.
fn bloom_level_count(width: u32, height: u32) -> u32 {
    width
        .min(height)
        .max(1)
        .ilog2()
        .saturating_sub(2)
        .clamp(1, MAX_BLOOM_LEVELS)
}

/// The size of bloom level `level`: the frame halved `level + 1` times,
/// rounding down, but never below 1 texel on either axis.
fn bloom_level_size(width: u32, height: u32, level: u32) -> (u32, u32) {
    (
        (width >> (level + 1)).max(1),
        (height >> (level + 1)).max(1),
    )
}

/// The per-size render targets one frame needs: a depth buffer and the HDR
/// color target, plus the tone-map bind group that samples the latter.
/// With MSAA (ADR-0032) the main pass draws into `msaa_view` and resolves
/// into `hdr_view`, and the depth buffer has the same sample count.
/// Cached in `PostResources::targets` and rebuilt only when the output size
/// or sample count changes, so a live window doesn't allocate full-size
/// textures every frame.
pub(super) struct FrameTargets {
    width: u32,
    height: u32,
    samples: u32,
    /// What the see-through pass may read of them (ADR-0107).
    reads: SceneReads,
    pub(super) depth_view: wgpu::TextureView,
    /// The multisampled HDR color target; `None` when `samples == 1`, in
    /// which case the main pass draws straight into `hdr_view`.
    pub(super) msaa_view: Option<wgpu::TextureView>,
    pub(super) hdr_view: wgpu::TextureView,
    /// The main pass's second target, for the environment's light, and
    /// what ambient occlusion makes of it (ADR-0105); `None` when it's off.
    pub(super) indirect: Option<OcclusionTargets>,
    tonemap_bind_group: Option<wgpu::BindGroup>,
    /// One render-target view per bloom level, largest (half the frame)
    /// first — see `bloom_level_count`. Allocated with the other targets
    /// even when bloom is off, so the tone-map bind group always has a
    /// level 0 to bind.
    bloom_levels: Vec<wgpu::TextureView>,
    /// `bloom_down[i]` samples what downsample pass `i` reads to write
    /// level `i`: the resolved HDR frame for level 0, else level `i - 1`.
    bloom_down: Vec<wgpu::BindGroup>,
    /// `bloom_up[i]` samples level `i + 1`, which upsample pass `i` adds
    /// onto level `i`. One shorter than `bloom_levels`.
    bloom_up: Vec<wgpu::BindGroup>,
}

impl FrameTargets {
    pub(super) fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub(super) fn samples(&self) -> u32 {
        self.samples
    }

    pub(super) fn reads(&self) -> SceneReads {
        self.reads
    }

    /// Minimal HDR + optional MSAA + Depth targets (no bloom chain or tonemap
    /// bind group), used by secondary views such as Picture-in-Picture optics.
    pub(super) fn new_minimal(
        device: &wgpu::Device,
        (width, height): (u32, u32),
        samples: u32,
        reads: SceneReads,
    ) -> Self {
        let make = |label, format, usage, sample_count| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage,
                    view_formats: &[],
                })
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        let depth_view = make(
            "weft-optic-depth-target",
            DEPTH_FORMAT,
            match reads.depth {
                true => {
                    wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING
                }
                false => wgpu::TextureUsages::RENDER_ATTACHMENT,
            },
            samples,
        );
        let msaa_view = (samples > 1).then(|| {
            make(
                "weft-optic-hdr-msaa-target",
                HDR_FORMAT,
                wgpu::TextureUsages::RENDER_ATTACHMENT,
                samples,
            )
        });
        let hdr_view = make(
            "weft-optic-hdr-target",
            HDR_FORMAT,
            wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | match reads.color {
                    true => wgpu::TextureUsages::COPY_SRC,
                    false => wgpu::TextureUsages::empty(),
                },
            1,
        );
        Self {
            width,
            height,
            samples,
            reads,
            depth_view,
            msaa_view,
            hdr_view,
            indirect: None,
            tonemap_bind_group: None,
            bloom_levels: Vec::new(),
            bloom_down: Vec::new(),
            bloom_up: Vec::new(),
        }
    }
}

/// Everything after the main pass (rendering design doc, step 1): the
/// size-keyed frame targets, bloom (ADR-0038) and the tone map.
pub(super) struct PostResources {
    // Tone-map pass — a fullscreen triangle reading
    // `FrameTargets::hdr_view` and writing the output format, so its
    // pipeline is cached per output format like the UI pipeline's.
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
    /// Ambient occlusion's (ADR-0105), built on first use.
    occlusion: Option<OcclusionPipelines>,
    targets: Option<FrameTargets>,
}

impl PostResources {
    pub(super) fn new(device: &wgpu::Device) -> Self {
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
            fullscreen_pipeline(
                device,
                label,
                &bloom_pipeline_layout,
                &bloom_shader,
                entry_point,
                HDR_FORMAT,
                blend,
                None,
                1,
                IndirectTarget::None,
            )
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
        Self {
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
            occlusion: None,
            targets: None,
        }
    }

    /// The fullscreen tone-map pipeline for an output `format`: no vertex
    /// buffer (the triangle comes from `vertex_index`), no depth, no blend.
    pub(super) fn tonemap_pipeline_for(
        &mut self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
    ) -> wgpu::RenderPipeline {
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
                    IndirectTarget::None,
                )
            })
            .clone()
    }

    /// Records ambient occlusion (ADR-0105) over the resolved HDR frame of
    /// the current targets, which `prepare_targets` readied for it, and
    /// over its samples too when the frame is `drawn_over` afterwards
    /// (ADR-0107).
    pub(super) fn encode_ambient_occlusion(
        &self,
        queue: &GpuQueue,
        encoder: &mut wgpu::CommandEncoder,
        settings: &OcclusionSettings,
        drawn_over: bool,
        timer: &GpuTimer,
    ) {
        let targets = self.targets();
        if let (Some(pipelines), Some(indirect)) = (&self.occlusion, &targets.indirect) {
            indirect.encode(
                queue,
                encoder,
                pipelines,
                settings,
                (
                    &targets.hdr_view,
                    targets.msaa_view.as_ref().filter(|_| drawn_over),
                ),
                timer,
            );
        }
    }

    /// Records bloom and the tone map from the current targets'
    /// (`prepare_targets`) resolved HDR frame into `color_view`.
    ///
    /// Bloom (ADR-0038), only when it's on: downsample the resolved HDR
    /// frame level by level, then upsample back to level 0, each step
    /// adding onto the level's own downsample. Level 0 then holds the sum
    /// of every level, which the tone-map pass averages and mixes in.
    ///
    /// The tone-map pass: HDR radiance → `color_view`'s format. Every
    /// output pixel is overwritten, so the clear value never shows. Each
    /// pass is timed by `timer` (ADR-0075).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn encode(
        &self,
        queue: &GpuQueue,
        encoder: &mut wgpu::CommandEncoder,
        color_view: &wgpu::TextureView,
        color_format: wgpu::TextureFormat,
        tonemap_pipeline: &wgpu::RenderPipeline,
        tonemap: TonemapSettings,
        timer: &GpuTimer,
    ) {
        let targets = self.targets();
        if tonemap.bloom > 0.0 {
            let mut pass = |label, target: &wgpu::TextureView, load, pipeline, source| {
                let ops = wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                };
                let timestamps = timer.pass(Mark::Bloom);
                let mut pass = color_pass(encoder, label, &[(target, None, ops)], None, timestamps);
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, source, &[]);
                pass.draw(0..3, 0..1);
            };
            let levels = targets.bloom_levels.iter();
            for (level, (target, source)) in levels.zip(&targets.bloom_down).enumerate() {
                let pipeline = if level == 0 {
                    &self.bloom_downsample_karis
                } else {
                    &self.bloom_downsample
                };
                let clear = wgpu::LoadOp::Clear(wgpu::Color::BLACK);
                pass(
                    "weft-bloom-downsample-pass",
                    target,
                    clear,
                    pipeline,
                    source,
                );
            }
            for (target, source) in targets.bloom_levels.iter().zip(&targets.bloom_up).rev() {
                let load = wgpu::LoadOp::Load;
                pass(
                    "weft-bloom-upsample-pass",
                    target,
                    load,
                    &self.bloom_upsample,
                    source,
                );
            }
        }

        let params = TonemapParams {
            exposure_scale: tonemap.exposure.exp2(),
            curve: tonemap_shader_index(tonemap.operator),
            encode_srgb: u32::from(!color_format.is_srgb()),
            bloom_strength: tonemap.bloom,
            bloom_scale: 1.0 / targets.bloom_levels.len() as f32,
            _pad: [0; 3],
        };
        queue.write_buffer(&self.tonemap_params_buffer, 0, bytemuck::bytes_of(&params));
        let ops = wgpu::Operations {
            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
            store: wgpu::StoreOp::Store,
        };
        let mut pass = color_pass(
            encoder,
            "weft-tonemap-pass",
            &[(color_view, None, ops)],
            None,
            timer.pass(Mark::Tonemap),
        );
        pass.set_pipeline(tonemap_pipeline);
        pass.set_bind_group(
            0,
            targets
                .tonemap_bind_group
                .as_ref()
                .expect("main FrameTargets has tonemap bind group"),
            &[],
        );
        pass.draw(0..3, 0..1);
    }

    /// Readies this frame's depth/HDR targets (`targets`) at
    /// `width`x`height` with `samples` samples per pixel, with or without
    /// ambient occlusion's, reusing the cached set when none has changed.
    /// `see_through` is what a see-through pass over them reads (ADR-0107),
    /// `None` without one. Targets once readied for a read stay so, so
    /// glass coming into view remakes them once.
    pub(super) fn prepare_targets(
        &mut self,
        device: &wgpu::Device,
        (width, height): (u32, u32),
        samples: u32,
        ambient_occlusion: bool,
        see_through: Option<SceneReads>,
    ) {
        let wanted = see_through.unwrap_or_default();
        let had = self.targets.as_ref().map(|t| t.reads).unwrap_or_default();
        let reads = SceneReads {
            depth: wanted.depth || had.depth,
            color: wanted.color || had.color,
        };
        let stale = !matches!(&self.targets,
            Some(t) if t.width == width && t.height == height && t.samples == samples
                && t.indirect.is_some() == ambient_occlusion && t.reads == reads);
        if stale {
            let make = |label, format, usage, sample_count| {
                device
                    .create_texture(&wgpu::TextureDescriptor {
                        label: Some(label),
                        size: wgpu::Extent3d {
                            width,
                            height,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count,
                        dimension: wgpu::TextureDimension::D2,
                        format,
                        usage,
                        view_formats: &[],
                    })
                    .create_view(&wgpu::TextureViewDescriptor::default())
            };
            let depth_view = make(
                "weft-depth-target",
                DEPTH_FORMAT,
                match ambient_occlusion || reads.depth {
                    true => {
                        wgpu::TextureUsages::RENDER_ATTACHMENT
                            | wgpu::TextureUsages::TEXTURE_BINDING
                    }
                    false => wgpu::TextureUsages::RENDER_ATTACHMENT,
                },
                samples,
            );
            // Never sampled: the main pass resolves it into `hdr_view`.
            let msaa_view = (samples > 1).then(|| {
                make(
                    "weft-hdr-msaa-target",
                    HDR_FORMAT,
                    wgpu::TextureUsages::RENDER_ATTACHMENT,
                    samples,
                )
            });
            let hdr_view = make(
                "weft-hdr-target",
                HDR_FORMAT,
                wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | match reads.color {
                        true => wgpu::TextureUsages::COPY_SRC,
                        false => wgpu::TextureUsages::empty(),
                    },
                1,
            );
            // The bloom chain: one texture, one mip per level, so each
            // level is its own view (a render target and a sampled source).
            let level_count = bloom_level_count(width, height);
            let (bloom_width, bloom_height) = bloom_level_size(width, height, 0);
            let bloom_texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("weft-bloom-chain"),
                size: wgpu::Extent3d {
                    width: bloom_width,
                    height: bloom_height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: level_count,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: HDR_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let bloom_levels: Vec<_> = (0..level_count)
                .map(|level| {
                    bloom_texture.create_view(&wgpu::TextureViewDescriptor {
                        label: Some("weft-bloom-level"),
                        base_mip_level: level,
                        mip_level_count: Some(1),
                        ..Default::default()
                    })
                })
                .collect();
            let bloom_source = |view: &wgpu::TextureView| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("weft-bloom-bind-group"),
                    layout: &self.bloom_bind_group_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(&self.bloom_sampler),
                        },
                    ],
                })
            };
            let bloom_down = std::iter::once(&hdr_view)
                .chain(&bloom_levels[..bloom_levels.len() - 1])
                .map(bloom_source)
                .collect();
            let bloom_up = bloom_levels[1..].iter().map(bloom_source).collect();
            let tonemap_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("weft-tonemap-bind-group"),
                layout: &self.tonemap_bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&hdr_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: self.tonemap_params_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&bloom_levels[0]),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::Sampler(&self.bloom_sampler),
                    },
                ],
            });
            let indirect = ambient_occlusion.then(|| {
                let pipelines = self
                    .occlusion
                    .get_or_insert_with(|| OcclusionPipelines::new(device));
                OcclusionTargets::new(device, pipelines, (width, height), samples, &depth_view)
            });
            self.targets = Some(FrameTargets {
                width,
                height,
                samples,
                reads,
                depth_view,
                msaa_view,
                hdr_view,
                indirect,
                tonemap_bind_group: Some(tonemap_bind_group),
                bloom_levels,
                bloom_down,
                bloom_up,
            });
        }
        if let (true, Some(_), Some(occlusion)) =
            (ambient_occlusion, see_through, &mut self.occlusion)
        {
            occlusion.apply_samples(device, samples);
        }
    }

    /// The frame targets `prepare_targets` readied.
    pub(super) fn targets(&self) -> &FrameTargets {
        self.targets.as_ref().expect("prepare_targets runs first")
    }
}

/// The operator's index as `tonemap_shader.wgsl` switches on it.
pub(super) fn tonemap_shader_index(tonemap: Tonemap) -> u32 {
    match tonemap {
        Tonemap::Agx => 0,
        Tonemap::Aces => 1,
        Tonemap::None => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scene with zero `Light` entities must keep rendering under the
    /// exact pre-Phase-4 hardcoded look, not go dark — see `extract_scene`'s
    /// own doc comment.
    #[test]
    fn bloom_chain_stops_with_a_4_to_7_texel_short_side() {
        for (w, h, levels) in [
            (256, 256, 6),
            (1280, 720, 7),
            (1920, 1080, 8),
            (4096, 4096, MAX_BLOOM_LEVELS),
            (64, 64, 4),
            (257, 131, 5),
        ] {
            assert_eq!(bloom_level_count(w, h), levels, "{w}x{h}");
            let (lw, lh) = bloom_level_size(w, h, levels - 1);
            if levels < MAX_BLOOM_LEVELS {
                assert!(
                    (4..8).contains(&lw.min(lh)),
                    "{w}x{h}: last level {lw}x{lh}"
                );
            }
        }
    }

    #[test]
    fn bloom_chain_is_never_empty_or_zero_sized() {
        for (w, h) in [(1, 1), (2, 1), (1, 2), (3, 2), (7, 7), (1, 300), (300, 1)] {
            assert_eq!(bloom_level_count(w, h), 1, "{w}x{h}");
            let (lw, lh) = bloom_level_size(w, h, 0);
            assert!(lw >= 1 && lh >= 1, "{w}x{h}: {lw}x{lh}");
        }
    }
}
