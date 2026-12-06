use glam::Mat4;

use super::extract::ExtractedParticles;
use super::resources::load_rgba_view;
use super::uniforms::{LightingUniforms, ParticleFrameUniform};
use super::RenderContext;
use crate::error::RenderError;
use crate::mipmap;

impl RenderContext {
    /// Uploads this frame's particles (ADR-0039) and returns the instance
    /// buffer plus one `(bind group, instance range)` per emitter, or
    /// `None` when nothing is alive, in which case the main pass draws no
    /// particles at all. The per-frame uniform carries the camera's right
    /// and up vectors, so every quad faces the camera.
    #[allow(clippy::type_complexity)]
    pub(super) fn prepare_particles(
        &mut self,
        particles: &ExtractedParticles,
        view_proj: Mat4,
        lighting: &LightingUniforms,
        store: &engine_assets::AssetStore,
    ) -> Result<Option<(wgpu::Buffer, Vec<(wgpu::BindGroup, std::ops::Range<u32>)>)>, RenderError>
    {
        if particles.batches.is_empty() {
            return Ok(None);
        }
        let mut draws = Vec::with_capacity(particles.batches.len());
        for (texture, range) in &particles.batches {
            if !self.particle_bind_groups.contains(texture) {
                let view = match texture {
                    Some(hash) => load_rgba_view(
                        hash,
                        &self.core.device,
                        &self.core.queue,
                        store,
                        mipmap::TextureKind::SrgbColor,
                        None,
                    )?,
                    None => self.white_view.clone(),
                };
                let bind_group = self
                    .core
                    .device
                    .create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("weft-particle-bind-group"),
                        layout: &self.particle_bind_group_layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: self.particle_frame_buffer.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(&view),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::Sampler(&self.particle_sampler),
                            },
                        ],
                    });
                self.particle_bind_groups.put(texture.clone(), bind_group);
            }
            let bind_group = self.particle_bind_groups.get(texture).unwrap().clone();
            draws.push((bind_group, range.clone()));
        }

        let frame = ParticleFrameUniform {
            view_proj: view_proj.to_cols_array_2d(),
            right: particles.right,
            up: particles.up,
            haze: lighting.haze,
            haze_origin: lighting.haze_origin,
        };
        self.core
            .queue
            .write_buffer(&self.particle_frame_buffer, 0, bytemuck::bytes_of(&frame));
        let bytes: &[u8] = bytemuck::cast_slice(&particles.instances);
        let needed = bytes.len() as u64;
        let too_small = self
            .particle_instances
            .as_ref()
            .is_none_or(|buffer| buffer.size() < needed);
        if too_small {
            self.particle_instances =
                Some(self.core.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("weft-particle-instances"),
                    size: needed.next_power_of_two().max(4096),
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
        }
        let instances = self.particle_instances.clone().unwrap();
        self.core.queue.write_buffer(&instances, 0, bytes);
        Ok(Some((instances, draws)))
    }
}
