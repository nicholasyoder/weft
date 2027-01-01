use crate::gpu::GpuQueue;
use glam::Mat4;
use lru::LruCache;

use super::extract::ExtractedParticles;
use super::resources::load_rgba_view;
use super::uniforms::{LightingUniforms, ParticleFrameUniform};
use super::CACHE_CAPACITY;
use crate::error::RenderError;
use crate::mipmap;

/// A frame's particles as the main pass draws them: the instance buffer,
/// and each emitter's bind group and instance range.
pub(super) type ParticleDraws = (wgpu::Buffer, Vec<(wgpu::BindGroup, std::ops::Range<u32>)>);

/// What a frame's particles draw with (ADR-0039): additive billboards
/// drawn last in the main pass. One bind group per sprite texture (`None`
/// binds 1x1 white and the shader draws a soft disc), sharing one
/// per-frame uniform. The instance buffer grows to the largest frame seen
/// and is rewritten each frame. The particles' pipelines are in
/// `PipelineCache`, one per main-pass sample count.
pub(super) struct ParticleResources {
    pub(super) bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    frame_buffer: wgpu::Buffer,
    bind_groups: LruCache<Option<String>, wgpu::BindGroup>,
    instances: Option<wgpu::Buffer>,
}

impl ParticleResources {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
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
        // A sprite is one image across the quad: clamp, so its edge texels
        // don't wrap around.
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("weft-particle-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let frame_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-particle-frame"),
            size: std::mem::size_of::<ParticleFrameUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            bind_group_layout,
            sampler,
            frame_buffer,
            bind_groups: LruCache::new(CACHE_CAPACITY),
            instances: None,
        }
    }

    /// The frame and a sprite.
    fn group(&self, device: &wgpu::Device, view: &wgpu::TextureView) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("weft-particle-bind-group"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.frame_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        })
    }

    fn write_frame(
        &self,
        queue: &GpuQueue,
        particles: &ExtractedParticles,
        view_proj: Mat4,
        lighting: &LightingUniforms,
    ) {
        let frame = ParticleFrameUniform {
            view_proj: view_proj.to_cols_array_2d(),
            right: particles.right,
            up: particles.up,
            haze: lighting.haze,
            haze_origin: lighting.haze_origin,
        };
        queue.write_buffer(&self.frame_buffer, 0, bytemuck::bytes_of(&frame));
    }

    /// What ribbons draw with (ADR-0114): the frame, and no sprite.
    pub(super) fn prepare_plain(
        &mut self,
        device: &wgpu::Device,
        queue: &GpuQueue,
        white_view: &wgpu::TextureView,
        particles: &ExtractedParticles,
        view_proj: Mat4,
        lighting: &LightingUniforms,
    ) -> wgpu::BindGroup {
        self.write_frame(queue, particles, view_proj, lighting);
        if !self.bind_groups.contains(&None) {
            let group = self.group(device, white_view);
            self.bind_groups.put(None, group);
        }
        self.bind_groups.get(&None).expect("put above").clone()
    }

    /// Uploads this frame's particles (ADR-0039) and returns the instance
    /// buffer plus one `(bind group, instance range)` per emitter, or
    /// `None` when nothing is alive, in which case the main pass draws no
    /// particles at all. The per-frame uniform carries the camera's right
    /// and up vectors, so every quad faces the camera.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &GpuQueue,
        white_view: &wgpu::TextureView,
        particles: &ExtractedParticles,
        view_proj: Mat4,
        lighting: &LightingUniforms,
        store: &engine_assets::AssetStore,
    ) -> Result<Option<ParticleDraws>, RenderError> {
        if particles.batches.is_empty() {
            return Ok(None);
        }
        self.write_frame(queue, particles, view_proj, lighting);
        let mut draws = Vec::with_capacity(particles.batches.len());
        for batch in &particles.batches {
            let texture = &batch.texture;
            if !self.bind_groups.contains(texture) {
                let view = match texture {
                    Some(hash) => load_rgba_view(
                        hash,
                        device,
                        queue,
                        store,
                        mipmap::TextureKind::SrgbColor,
                        None,
                    )?,
                    None => white_view.clone(),
                };
                let bind_group = self.group(device, &view);
                self.bind_groups.put(texture.clone(), bind_group);
            }
            let bind_group = self.bind_groups.get(texture).unwrap().clone();
            draws.push((bind_group, batch.range.clone()));
        }

        let bytes: &[u8] = bytemuck::cast_slice(&particles.instances);
        let needed = bytes.len() as u64;
        let too_small = self
            .instances
            .as_ref()
            .is_none_or(|buffer| buffer.size() < needed);
        if too_small {
            self.instances = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("weft-particle-instances"),
                size: needed.next_power_of_two().max(4096),
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        let instances = self.instances.clone().unwrap();
        queue.write_buffer(&instances, 0, bytes);
        Ok(Some((instances, draws)))
    }
}
