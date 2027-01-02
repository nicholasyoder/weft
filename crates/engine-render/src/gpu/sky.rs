use crate::gpu::GpuQueue;
use std::num::NonZeroUsize;

use lru::LruCache;

use super::resources::upload_environment_map;
use super::uniforms::SkyParams;
use crate::error::RenderError;

/// Uploaded sky equirects kept by hash and clamp: a crossfade's pair
/// (ADR-0040).
const SKY_VIEW_CAPACITY: NonZeroUsize = NonZeroUsize::new(2).unwrap();

/// A sky equirect as uploaded: the map's hash and the clamp its texels
/// were cut to (ADR-0042).
type SkyKey = (String, u32);

/// The scene's HDR environment map, when `[environment] map` is set: drawn
/// as the sky behind all geometry (ADR-0025).
#[derive(Debug, Clone)]
pub(super) struct SkySettings {
    /// Content hash of the stored `WEFTENV1` blob, and its
    /// `map_lighting_clamp`: the visible sky is clamped like the lighting,
    /// so the map's own sun never shows (ADR-0042).
    pub(super) map: (String, f32),
    /// The crossfade's second map (ADR-0040) and its clamp, when there is
    /// one.
    pub(super) map_b: Option<(String, f32)>,
    pub(super) params: SkyParams,
}

/// The sky pass's resources (ADR-0025): a fullscreen triangle at the far
/// plane, drawn last in the main pass. Its bind group holds the
/// environment map and the crossfade's second map (ADR-0040; the first
/// again when there's none), so it's rebuilt only when either hash
/// changes. Uploaded maps are kept by hash, two at most, so changing one
/// map of the pair doesn't re-upload the other. The sky's pipelines are in
/// `PipelineCache`, one per main-pass sample count.
pub(super) struct SkyResources {
    pub(super) bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    params_buffer: wgpu::Buffer,
    secondary_params_buffer: wgpu::Buffer,
    views: LruCache<SkyKey, wgpu::TextureView>,
    cache: Option<((SkyKey, Option<SkyKey>), wgpu::BindGroup)>,
    secondary_cache: Option<((SkyKey, Option<SkyKey>), wgpu::BindGroup)>,
}

impl SkyResources {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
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
        // Horizontal wrap across the equirect's u = 0/1 seam; clamp at the
        // poles.
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("weft-sky-sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let params_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-sky-params"),
            size: std::mem::size_of::<SkyParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let secondary_params_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-sky-params-secondary"),
            size: std::mem::size_of::<SkyParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            bind_group_layout,
            sampler,
            params_buffer,
            secondary_params_buffer,
            views: LruCache::new(SKY_VIEW_CAPACITY),
            cache: None,
            secondary_cache: None,
        }
    }

    /// Readies the sky for this frame: its bind group (`bind_group_for`)
    /// and its parameters written. `None` without a sky.
    pub(super) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &GpuQueue,
        sky: Option<&SkySettings>,
        store: &engine_assets::AssetStore,
    ) -> Result<Option<wgpu::BindGroup>, RenderError> {
        let Some(sky) = sky else {
            return Ok(None);
        };
        let bind_group =
            self.bind_group_for(device, queue, &sky.map, sky.map_b.as_ref(), store, false)?;
        queue.write_buffer(&self.params_buffer, 0, bytemuck::bytes_of(&sky.params));
        Ok(Some(bind_group))
    }

    /// Readies the sky for a secondary view (e.g. a PiP optic camera), sharing
    /// the uploaded environment map textures with a dedicated uniform buffer.
    pub(super) fn prepare_secondary(
        &mut self,
        device: &wgpu::Device,
        queue: &GpuQueue,
        sky: Option<&SkySettings>,
        store: &engine_assets::AssetStore,
    ) -> Result<Option<wgpu::BindGroup>, RenderError> {
        let Some(sky) = sky else {
            return Ok(None);
        };
        let bind_group =
            self.bind_group_for(device, queue, &sky.map, sky.map_b.as_ref(), store, true)?;
        queue.write_buffer(
            &self.secondary_params_buffer,
            0,
            bytemuck::bytes_of(&sky.params),
        );
        Ok(Some(bind_group))
    }

    /// The uploaded sky texture for environment map `key` (hash and
    /// clamp), decoding it, taking its sun out (`sun::remove_sun`,
    /// ADR-0042) and uploading it only when it isn't one of the cached
    /// pair.
    fn view_for(
        &mut self,
        device: &wgpu::Device,
        queue: &GpuQueue,
        key: &SkyKey,
        store: &engine_assets::AssetStore,
    ) -> Result<wgpu::TextureView, RenderError> {
        if let Some(view) = self.views.get(key) {
            return Ok(view.clone());
        }
        let mut map = engine_assets::environment_map::decode(&store.get(&key.0)?)?;
        crate::sun::remove_sun(&mut map, f32::from_bits(key.1));
        let view = upload_environment_map(device, queue, &map);
        self.views.put(key.clone(), view.clone());
        Ok(view)
    }

    /// The sky bind group for environment map `map`, plus the crossfade's
    /// `map_b` (ADR-0040; `map` is bound again in its slot when there's
    /// none), each with its clamp. Rebuilt only when either changes.
    fn bind_group_for(
        &mut self,
        device: &wgpu::Device,
        queue: &GpuQueue,
        map: &(String, f32),
        map_b: Option<&(String, f32)>,
        store: &engine_assets::AssetStore,
        secondary: bool,
    ) -> Result<wgpu::BindGroup, RenderError> {
        let key = (map.0.clone(), map.1.to_bits());
        let key_b = map_b.map(|(hash, clamp)| (hash.clone(), clamp.to_bits()));
        let cached_slot = if secondary {
            &self.secondary_cache
        } else {
            &self.cache
        };
        if let Some(((cached, cached_b), bind_group)) = cached_slot {
            if *cached == key && *cached_b == key_b {
                return Ok(bind_group.clone());
            }
        }
        // Both are fetched before either is used, so the second fetch
        // can't evict the first from the two-entry cache.
        let view = self.view_for(device, queue, &key, store)?;
        let view_b = match &key_b {
            Some(key_b) => self.view_for(device, queue, key_b, store)?,
            None => view.clone(),
        };
        let params_buf = if secondary {
            &self.secondary_params_buffer
        } else {
            &self.params_buffer
        };
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(if secondary {
                "weft-sky-bind-group-secondary"
            } else {
                "weft-sky-bind-group"
            }),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&view_b),
                },
            ],
        });
        if secondary {
            self.secondary_cache = Some(((key, key_b), bind_group.clone()));
        } else {
            self.cache = Some(((key, key_b), bind_group.clone()));
        }
        Ok(bind_group)
    }
}

#[cfg(test)]
mod tests {
    use glam::Vec3;

    use crate::gpu::test_support::{camera_at, extract_scene};
    use engine_core::EnvironmentSettings;

    /// The sky is infinitely far away: moving the camera without turning it
    /// must leave the sky's ray reconstruction untouched.
    #[test]
    fn sky_ignores_camera_translation() {
        let environment = EnvironmentSettings {
            map: Some("hash".to_string()),
            ..EnvironmentSettings::default()
        };
        let sky_from = |position: Vec3| {
            let mut world = hecs::World::new();
            let (transform, mut camera) = camera_at(position);
            camera.target = position + Vec3::new(0.3, 0.1, -1.0);
            world.spawn((transform, camera));
            extract_scene(&world, 16, 16, environment.clone())
                .unwrap()
                .sky
                .unwrap()
                .params
                .inv_view_proj
        };
        let a = sky_from(Vec3::ZERO);
        let b = sky_from(Vec3::new(50.0, -3.0, 20.0));
        for (col_a, col_b) in a.iter().zip(b.iter()) {
            for (x, y) in col_a.iter().zip(col_b) {
                assert!((x - y).abs() < 1e-4, "{a:?} vs {b:?}");
            }
        }
    }
}
