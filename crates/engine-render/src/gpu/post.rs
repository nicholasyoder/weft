use super::{RenderContext, DEPTH_FORMAT, HDR_FORMAT};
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
/// Cached in `RenderContext::targets` and rebuilt only when the output size
/// or sample count changes, so a live window doesn't allocate full-size
/// textures every frame.
pub(super) struct FrameTargets {
    width: u32,
    height: u32,
    samples: u32,
    pub(super) depth_view: wgpu::TextureView,
    /// The multisampled HDR color target; `None` when `samples == 1`, in
    /// which case the main pass draws straight into `hdr_view`.
    pub(super) msaa_view: Option<wgpu::TextureView>,
    pub(super) hdr_view: wgpu::TextureView,
    pub(super) tonemap_bind_group: wgpu::BindGroup,
    /// One render-target view per bloom level, largest (half the frame)
    /// first — see `bloom_level_count`. Allocated with the other targets
    /// even when bloom is off, so the tone-map bind group always has a
    /// level 0 to bind.
    pub(super) bloom_levels: Vec<wgpu::TextureView>,
    /// `bloom_down[i]` samples what downsample pass `i` reads to write
    /// level `i`: the resolved HDR frame for level 0, else level `i - 1`.
    pub(super) bloom_down: Vec<wgpu::BindGroup>,
    /// `bloom_up[i]` samples level `i + 1`, which upsample pass `i` adds
    /// onto level `i`. One shorter than `bloom_levels`.
    pub(super) bloom_up: Vec<wgpu::BindGroup>,
}

impl RenderContext {
    /// Returns this frame's depth/HDR targets at `width`x`height` with
    /// `samples` samples per pixel, reusing the cached set when neither has
    /// changed.
    pub(super) fn targets_for(&mut self, width: u32, height: u32, samples: u32) -> &FrameTargets {
        let stale = !matches!(&self.targets,
            Some(t) if t.width == width && t.height == height && t.samples == samples);
        if stale {
            let device = &self.core.device;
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
                wgpu::TextureUsages::RENDER_ATTACHMENT,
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
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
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
            self.targets = Some(FrameTargets {
                width,
                height,
                samples,
                depth_view,
                msaa_view,
                hdr_view,
                tonemap_bind_group,
                bloom_levels,
                bloom_down,
                bloom_up,
            });
        }
        self.targets.as_ref().unwrap()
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
