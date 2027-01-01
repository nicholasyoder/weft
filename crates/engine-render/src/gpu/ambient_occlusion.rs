//! Screen-space ambient occlusion (ADR-0105): between the main pass and
//! bloom, the environment's light taken off where the surfaces in view
//! hide the sky from each other. The main pass writes how much of the
//! frame that light is into a target of its own; `ambient_occlusion.wgsl`
//! measures what's hidden from the depth buffer.

use engine_core::{AmbientOcclusion, AmbientOcclusionQuality};

use super::frame::color_pass;
use super::pipelines::{fullscreen_pipeline, IndirectTarget};
use super::timing::{GpuTimer, Mark};
use super::{GpuQueue, HDR_FORMAT};

/// Metres, `f32`: half precision steps by 3 cm at 50 m.
const DEPTH_METRES_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;
const VISIBLE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;
/// The most levels the depth chain has: the coarsest is a sixteenth.
const MAX_DEPTH_LEVELS: u32 = 5;

/// A frame's ambient occlusion: the scene's settings, on and validated,
/// and the camera's projection, which turns depth into metres.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct OcclusionSettings {
    pub(super) settings: AmbientOcclusion,
    pub(super) near: f32,
    pub(super) far: f32,
    pub(super) tan_half_fov_y: f32,
}

/// `ambient_occlusion_common.wgsl`'s `Occlusion`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct OcclusionUniform {
    size: [f32; 2],
    focal: f32,
    near: f32,
    far: f32,
    radius: f32,
    strength: f32,
    slices: u32,
    steps: u32,
    levels: u32,
    _pad: [f32; 2],
}

/// Slices, and steps to each side of one, by quality.
fn slices_and_steps(quality: AmbientOcclusionQuality) -> (u32, u32) {
    match quality {
        AmbientOcclusionQuality::Low => (2, 2),
        AmbientOcclusionQuality::Medium => (3, 3),
        AmbientOcclusionQuality::High => (6, 4),
    }
}

/// How many levels the depth chain of a frame `width` by `height` has.
fn depth_level_count(width: u32, height: u32) -> u32 {
    (width.min(height).max(1).ilog2() + 1).min(MAX_DEPTH_LEVELS)
}

/// The pipelines, built when a frame first needs them.
pub(super) struct OcclusionPipelines {
    layout: wgpu::BindGroupLayout,
    uniform: wgpu::Buffer,
    /// By whether the depth buffer is multisampled: the bind group layout
    /// and the pipeline.
    linear_depth: [(wgpu::BindGroupLayout, wgpu::RenderPipeline); 2],
    depth_level: wgpu::RenderPipeline,
    occlusion: wgpu::RenderPipeline,
    blur_across: wgpu::RenderPipeline,
    blur_down: wgpu::RenderPipeline,
    apply: wgpu::RenderPipeline,
    /// `apply` into a multisampled color, by its sample count, for a frame
    /// drawn over afterwards (ADR-0107); `apply_samples` builds it.
    apply_msaa: Option<(u32, wgpu::RenderPipeline)>,
    shader: wgpu::ShaderModule,
    pipeline_layout: wgpu::PipelineLayout,
}

/// The frame less what the pass writes, its alpha kept.
const SUBTRACT: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::ReverseSubtract,
    },
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::Zero,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    },
};

impl OcclusionPipelines {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let uniform = wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let texture = |binding, sample_type, multisampled| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type,
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled,
            },
            count: None,
        };
        let bind_layout = |entries: &[_]| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("weft-occlusion-layout"),
                entries,
            })
        };
        let pipeline_layout = |layout: &wgpu::BindGroupLayout| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-occlusion-pipeline-layout"),
                bind_group_layouts: &[Some(layout)],
                immediate_size: 0,
            })
        };
        let shader = |source: String| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("weft-occlusion-shader"),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            })
        };
        let common = include_str!("../ambient_occlusion_common.wgsl");

        let linear_depth = [false, true].map(|multisampled| {
            let layout = bind_layout(&[
                uniform,
                texture(1, wgpu::TextureSampleType::Depth, multisampled),
            ]);
            let ty = match multisampled {
                false => "texture_depth_2d",
                true => "texture_depth_multisampled_2d",
            };
            let depth = include_str!("../ambient_occlusion_depth.wgsl")
                .replace("var depth: DEPTH_TEXTURE", &format!("var depth: {ty}"));
            let pipeline = fullscreen_pipeline(
                device,
                "weft-occlusion-linear-depth-pipeline",
                &pipeline_layout(&layout),
                &shader(format!("{common}{depth}")),
                "fs_linear_depth",
                DEPTH_METRES_FORMAT,
                None,
                None,
                1,
                IndirectTarget::None,
            );
            (layout, pipeline)
        });

        let unfiltered = wgpu::TextureSampleType::Float { filterable: false };
        let layout = bind_layout(&[
            uniform,
            texture(1, unfiltered, false),
            texture(2, unfiltered, false),
        ]);
        let shared_layout = pipeline_layout(&layout);
        let passes = shader(format!(
            "{common}{}",
            include_str!("../ambient_occlusion.wgsl")
        ));
        let pipeline = |entry_point, format, blend| {
            fullscreen_pipeline(
                device,
                "weft-occlusion-pipeline",
                &shared_layout,
                &passes,
                entry_point,
                format,
                blend,
                None,
                1,
                IndirectTarget::None,
            )
        };
        Self {
            uniform: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("weft-occlusion-uniform"),
                size: std::mem::size_of::<OcclusionUniform>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            linear_depth,
            depth_level: pipeline("fs_depth_level", DEPTH_METRES_FORMAT, None),
            occlusion: pipeline("fs_occlusion", VISIBLE_FORMAT, None),
            blur_across: pipeline("fs_blur_across", VISIBLE_FORMAT, None),
            blur_down: pipeline("fs_blur_down", VISIBLE_FORMAT, None),
            apply: pipeline("fs_apply", HDR_FORMAT, Some(SUBTRACT)),
            apply_msaa: None,
            shader: passes,
            pipeline_layout: shared_layout,
            layout,
        }
    }

    /// Readies `apply` for a color of `samples` samples (ADR-0107).
    pub(super) fn apply_samples(&mut self, device: &wgpu::Device, samples: u32) {
        if samples == 1 || self.apply_msaa.as_ref().is_some_and(|(n, _)| *n == samples) {
            return;
        }
        let pipeline = fullscreen_pipeline(
            device,
            "weft-occlusion-apply-pipeline",
            &self.pipeline_layout,
            &self.shader,
            "fs_apply",
            HDR_FORMAT,
            Some(SUBTRACT),
            None,
            samples,
            IndirectTarget::None,
        );
        self.apply_msaa = Some((samples, pipeline));
    }
}

/// A frame size's targets: the environment's light as the main pass
/// writes it, and what the passes write on the way.
pub(super) struct OcclusionTargets {
    size: (u32, u32),
    /// The multisampled target, resolved into `indirect`; `None` without
    /// MSAA.
    indirect_msaa: Option<wgpu::TextureView>,
    indirect: wgpu::TextureView,
    /// The depth in metres, a view a level, and what each is made from.
    depth_levels: Vec<wgpu::TextureView>,
    depth_sources: Vec<wgpu::BindGroup>,
    multisampled: bool,
    /// The visible share, and the same halfway through its blur.
    visible: wgpu::TextureView,
    half_blurred: wgpu::TextureView,
    occlusion_source: wgpu::BindGroup,
    across_source: wgpu::BindGroup,
    down_source: wgpu::BindGroup,
    apply_source: wgpu::BindGroup,
}

impl OcclusionTargets {
    /// Targets for a frame `size` with `samples` samples a pixel, whose
    /// depth buffer is `depth`.
    pub(super) fn new(
        device: &wgpu::Device,
        pipelines: &OcclusionPipelines,
        size: (u32, u32),
        samples: u32,
        depth: &wgpu::TextureView,
    ) -> Self {
        let make = |label, format, samples, levels| {
            let read = match samples {
                1 => wgpu::TextureUsages::TEXTURE_BINDING,
                _ => wgpu::TextureUsages::empty(),
            };
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: levels,
                sample_count: samples,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | read,
                view_formats: &[],
            })
        };
        let whole = |t: wgpu::Texture| t.create_view(&wgpu::TextureViewDescriptor::default());
        let indirect_msaa =
            (samples > 1).then(|| whole(make("weft-indirect-msaa-target", HDR_FORMAT, samples, 1)));
        let indirect = whole(make("weft-indirect-target", HDR_FORMAT, 1, 1));
        let visible = whole(make("weft-occlusion-visible", VISIBLE_FORMAT, 1, 1));
        let half_blurred = whole(make("weft-occlusion-blur", VISIBLE_FORMAT, 1, 1));
        let level_count = depth_level_count(size.0, size.1);
        let metres = make("weft-occlusion-depth", DEPTH_METRES_FORMAT, 1, level_count);
        let depth_levels: Vec<_> = (0..level_count)
            .map(|level| {
                metres.create_view(&wgpu::TextureViewDescriptor {
                    label: Some("weft-occlusion-depth-level"),
                    base_mip_level: level,
                    mip_level_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        let metres = whole(metres);

        let bind = |layout, views: &[&wgpu::TextureView]| {
            let mut entries = vec![wgpu::BindGroupEntry {
                binding: 0,
                resource: pipelines.uniform.as_entire_binding(),
            }];
            entries.extend(
                views
                    .iter()
                    .zip(1..)
                    .map(|(view, binding)| wgpu::BindGroupEntry {
                        binding,
                        resource: wgpu::BindingResource::TextureView(view),
                    }),
            );
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("weft-occlusion-bind-group"),
                layout,
                entries: &entries,
            })
        };
        let multisampled = samples > 1;
        let from_depth = &pipelines.linear_depth[usize::from(multisampled)].0;
        let layout = &pipelines.layout;
        Self {
            size,
            depth_sources: std::iter::once(bind(from_depth, &[depth]))
                .chain(
                    depth_levels[..depth_levels.len() - 1]
                        .iter()
                        .map(|level| bind(layout, &[level, level])),
                )
                .collect(),
            occlusion_source: bind(layout, &[&metres, &metres]),
            across_source: bind(layout, &[&visible, &depth_levels[0]]),
            down_source: bind(layout, &[&half_blurred, &depth_levels[0]]),
            apply_source: bind(layout, &[&visible, &indirect]),
            indirect_msaa,
            indirect,
            depth_levels,
            multisampled,
            visible,
            half_blurred,
        }
    }

    /// The main pass's attachment for the environment's light, and what it
    /// resolves into.
    pub(super) fn attachment(&self) -> (&wgpu::TextureView, Option<&wgpu::TextureView>) {
        match &self.indirect_msaa {
            Some(msaa) => (msaa, Some(&self.indirect)),
            None => (&self.indirect, None),
        }
    }

    /// Records every pass, taking what's hidden off `hdr`, the frame the
    /// main pass just drew, and off its samples, `msaa`, when it's to be
    /// drawn over (ADR-0107; `apply_samples` readied the pipeline).
    pub(super) fn encode(
        &self,
        queue: &GpuQueue,
        encoder: &mut wgpu::CommandEncoder,
        pipelines: &OcclusionPipelines,
        frame: &OcclusionSettings,
        (hdr, msaa): (&wgpu::TextureView, Option<&wgpu::TextureView>),
        timer: &GpuTimer,
    ) {
        let (width, height) = (self.size.0 as f32, self.size.1 as f32);
        let (slices, steps) = slices_and_steps(frame.settings.quality);
        let uniform = OcclusionUniform {
            size: [width, height],
            focal: 0.5 * height / frame.tan_half_fov_y,
            near: frame.near,
            far: frame.far,
            radius: frame.settings.radius,
            strength: frame.settings.strength,
            slices,
            steps,
            levels: self.depth_levels.len() as u32,
            _pad: [0.0; 2],
        };
        queue.write_buffer(&pipelines.uniform, 0, bytemuck::bytes_of(&uniform));

        let mut pass = |label, target: &wgpu::TextureView, load, pipeline, source| {
            let ops = wgpu::Operations {
                load,
                store: wgpu::StoreOp::Store,
            };
            let timestamps = timer.pass(Mark::AmbientOcclusion);
            let mut pass = color_pass(encoder, label, &[(target, None, ops)], None, timestamps);
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, source, &[]);
            pass.draw(0..3, 0..1);
        };
        let clear = wgpu::LoadOp::Clear(wgpu::Color::BLACK);
        let from_depth = &pipelines.linear_depth[usize::from(self.multisampled)].1;
        let levels = self.depth_levels.iter().zip(&self.depth_sources);
        for (i, (level, source)) in levels.enumerate() {
            let pipeline = match i {
                0 => from_depth,
                _ => &pipelines.depth_level,
            };
            pass("weft-occlusion-depth-pass", level, clear, pipeline, source);
        }
        let label = "weft-occlusion-pass";
        let p = pipelines;
        pass(
            label,
            &self.visible,
            clear,
            &p.occlusion,
            &self.occlusion_source,
        );
        let label = "weft-occlusion-blur-pass";
        pass(
            label,
            &self.half_blurred,
            clear,
            &p.blur_across,
            &self.across_source,
        );
        pass(label, &self.visible, clear, &p.blur_down, &self.down_source);
        let label = "weft-occlusion-apply-pass";
        pass(label, hdr, wgpu::LoadOp::Load, &p.apply, &self.apply_source);
        if let (Some(msaa), Some((_, apply))) = (msaa, &p.apply_msaa) {
            pass(label, msaa, wgpu::LoadOp::Load, apply, &self.apply_source);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_depth_chain_fits_any_frame() {
        for (w, h, levels) in [
            (1280, 720, 5),
            (16, 16, 5),
            (15, 400, 4),
            (3, 2, 2),
            (1, 1, 1),
        ] {
            assert_eq!(depth_level_count(w, h), levels, "{w}x{h}");
        }
    }
}
