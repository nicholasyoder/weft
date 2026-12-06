use std::num::NonZeroUsize;

use super::resources::upload_environment_map;
use super::uniforms::SkyParams;
use super::RenderContext;
use crate::error::RenderError;

/// Uploaded sky equirects kept by hash and clamp: a crossfade's pair
/// (ADR-0040).
pub(super) const SKY_VIEW_CAPACITY: NonZeroUsize = NonZeroUsize::new(2).unwrap();

/// A sky equirect as uploaded: the map's hash and the clamp its texels
/// were cut to (ADR-0042).
pub(super) type SkyKey = (String, u32);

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

impl RenderContext {
    /// The uploaded sky texture for environment map `key` (hash and
    /// clamp), decoding it, taking its sun out (`sun::remove_sun`,
    /// ADR-0042) and uploading it only when it isn't one of the cached
    /// pair.
    fn sky_view_for(
        &mut self,
        key: &SkyKey,
        store: &engine_assets::AssetStore,
    ) -> Result<wgpu::TextureView, RenderError> {
        if let Some(view) = self.sky_views.get(key) {
            return Ok(view.clone());
        }
        let mut map = engine_assets::environment_map::decode(&store.get(&key.0)?)?;
        crate::sun::remove_sun(&mut map, f32::from_bits(key.1));
        let view = upload_environment_map(&self.core.device, &self.core.queue, &map);
        self.sky_views.put(key.clone(), view.clone());
        Ok(view)
    }

    /// The sky bind group for environment map `map`, plus the crossfade's
    /// `map_b` (ADR-0040; `map` is bound again in its slot when there's
    /// none), each with its clamp. Rebuilt only when either changes.
    pub(super) fn sky_bind_group_for(
        &mut self,
        map: &(String, f32),
        map_b: Option<&(String, f32)>,
        store: &engine_assets::AssetStore,
    ) -> Result<wgpu::BindGroup, RenderError> {
        let key = (map.0.clone(), map.1.to_bits());
        let key_b = map_b.map(|(hash, clamp)| (hash.clone(), clamp.to_bits()));
        if let Some(((cached, cached_b), bind_group)) = &self.sky_cache {
            if *cached == key && *cached_b == key_b {
                return Ok(bind_group.clone());
            }
        }
        // Both are fetched before either is used, so the second fetch
        // can't evict the first from the two-entry cache.
        let view = self.sky_view_for(&key, store)?;
        let view_b = match &key_b {
            Some(key_b) => self.sky_view_for(key_b, store)?,
            None => view.clone(),
        };
        let bind_group = self
            .core
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("weft-sky-bind-group"),
                layout: &self.sky_bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.sky_params_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&self.sky_sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(&view_b),
                    },
                ],
            });
        self.sky_cache = Some(((key, key_b), bind_group.clone()));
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
