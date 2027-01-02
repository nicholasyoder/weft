//! Optical sights on view models: collimated reflex lenses and magnified
//! Picture-in-Picture (PiP) scopes (with FovZoom fallback).
//!
//! When an active `OpticKind::Magnified` entity uses `OpticMode::PictureInPicture`
//! (and `RenderContext::optic_pip` is enabled), a secondary HDR render pass draws
//! the magnified world into a cached square target before the view-model pass,
//! reusing the main camera's cascaded shadows, IBL, and light probes. When no
//! magnified PiP optic is active, this module records zero passes and costs 0 ms.

use std::collections::HashMap;
use std::num::NonZeroUsize;

use engine_core::{FocalPlane, Optic, OpticKind, OpticMode, ReticleKind, Transform};
use glam::{Mat4, Quat, Vec3};
use lru::LruCache;

use super::clusters::ClusterView;
use super::extract::{ExtractedScene, ViewModelView};
use super::pipelines::{vertex_layout, MainPipelines, PipelineRemap};
use super::post::FrameTargets;
use super::resources::load_rgba_view;
use super::see_through::SceneReads;
use super::sky::SkySettings;
use super::uniforms::SkyParams;
use super::{GpuQueue, CACHE_CAPACITY, DEPTH_FORMAT, HDR_FORMAT};
use crate::drawables::DrawableCache;
use crate::error::RenderError;
use crate::mipmap;

/// Margin multiplier on the PiP frustum beyond the nominal lens aperture angle,
/// giving clean coverage during eye-box lateral shift and rim distortion.
pub(super) const PIP_FRUSTUM_MARGIN: f32 = 1.35;

/// One validated `Optic` entity extracted from the world for this frame.
#[derive(Debug, Clone)]
pub(super) struct ExtractedOptic {
    pub(super) entity: hecs::Entity,
    pub(super) transform: Transform,
    pub(super) double_sided: bool,
    pub(super) optic: Optic,
}

/// Camera and render parameters for the active Picture-in-Picture scope pass.
#[derive(Debug, Clone)]
pub(super) struct ExtractedOpticPip {
    pub(super) entity: hecs::Entity,
    pub(super) resolution: u32,
    pub(super) msaa: u32,
    pub(super) view_proj: Mat4,
    pub(super) camera_pos: Vec3,
    pub(super) forward: Vec3,
    pub(super) right: Vec3,
    pub(super) up: Vec3,
    pub(super) lod_scale: f32,
    pub(super) tan_half_pip: f32,
    pub(super) cluster_view: ClusterView,
    pub(super) sky: Option<SkySettings>,
}

impl ExtractedOpticPip {
    /// Builds the PiP camera for an active magnified PiP optic entity.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn from_optic(
        entry: &ExtractedOptic,
        camera_pos: Vec3,
        view_models: &ViewModelView,
        k_fov: f32,
        near_far: [f32; 2],
        msaa: u32,
        main_sky: Option<&SkySettings>,
    ) -> Option<Self> {
        if !entry.optic.active {
            return None;
        }
        let OpticKind::Magnified {
            magnification,
            mode: OpticMode::PictureInPicture,
            eye_relief,
            resolution,
            ..
        } = entry.optic.kind
        else {
            return None;
        };

        // True angular PiP half-FOV accounting for k_fov = tan(fov_main/2)/tan(fov_vm/2):
        // guarantees exact 1.0x unity alignment at magnification=1.0 and exact M*x
        // screen enlargement at any M, independent of view_model_fov_y_degrees.
        let tan_alpha_lens = (entry.optic.lens_radius / eye_relief).max(1e-4);
        let tan_half_pip =
            (PIP_FRUSTUM_MARGIN * tan_alpha_lens * k_fov / magnification).clamp(1e-4, 2.0);
        let pip_fov_y = 2.0 * tan_half_pip.atan();

        let cam_rot = Quat::from_mat4(&view_models.to_world).normalize();
        let optic_rot_world = (cam_rot * entry.transform.rotation).normalize();
        let forward = (optic_rot_world * Vec3::NEG_Z).normalize();
        let up = (optic_rot_world * Vec3::Y).normalize();
        let right = (optic_rot_world * Vec3::X).normalize();

        // Raise the PiP near plane slightly (at least 0.25 m, still well inside
        // a player's capsule radius so nearby cover is never near-clipped) to
        // keep sub-decimetre near-eye geometry out of the scope and improve
        // PiP depth precision.
        let pip_near = near_far[0].max(0.25).min(near_far[1] * 0.5);
        let pip_view = glam::camera::rh::view::look_to_mat4(camera_pos, forward, up);
        let pip_proj =
            glam::camera::rh::proj::directx::perspective(pip_fov_y, 1.0, pip_near, near_far[1]);
        let view_proj = pip_proj * pip_view;

        let sky = main_sky.map(|s| {
            let rot_only = glam::camera::rh::view::look_to_mat4(Vec3::ZERO, forward, up);
            let inv_view_proj = (pip_proj * rot_only).inverse().to_cols_array_2d();
            SkySettings {
                params: SkyParams {
                    inv_view_proj,
                    ..s.params
                },
                ..s.clone()
            }
        });

        Some(Self {
            entity: entry.entity,
            resolution,
            msaa,
            view_proj,
            camera_pos,
            forward,
            right,
            up,
            lod_scale: 1.0 / tan_half_pip,
            tan_half_pip,
            cluster_view: ClusterView {
                view: pip_view,
                eye: camera_pos,
                near: pip_near,
                tan_half: [tan_half_pip, tan_half_pip],
            },
            sky,
        })
    }
}

/// GPU uniform matching `OpticUniform` in `optic.wgsl`.
#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct OpticUniform {
    model_cam: [[f32; 4]; 4],
    vm_proj: [[f32; 4]; 4],
    optic_right: [f32; 4],
    optic_up: [f32; 4],
    optic_forward: [f32; 4],
    optic_center_kfov: [f32; 4],
    lens_params: [f32; 4],
    scope_params: [f32; 4],
    reticle_color_ref: [f32; 4],
    tint: [f32; 4],
    flags: [u32; 4],
}

/// One optic lens ready to draw inside `weft-view-model-pass`.
pub(super) struct OpticDraw {
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    vertex: wgpu::Buffer,
    index: wgpu::Buffer,
    count: u32,
}

/// All optic lens draws for one frame, sorted back-to-front in camera space.
pub(super) struct OpticDraws {
    draws: Vec<OpticDraw>,
}

impl OpticDraws {
    pub(super) fn count(&self) -> u32 {
        self.draws.len() as u32
    }

    /// Records every optic lens draw into the active view-model render pass.
    pub(super) fn encode(&self, pass: &mut wgpu::RenderPass) {
        for draw in &self.draws {
            pass.set_pipeline(&draw.pipeline);
            pass.set_bind_group(0, &draw.bind_group, &[]);
            pass.set_vertex_buffer(0, draw.vertex.slice(..));
            pass.set_index_buffer(draw.index.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..draw.count, 0, 0..1);
        }
    }
}

/// Cached GPU resources for optical sights and the PiP render target.
pub(super) struct OpticResources {
    shader: wgpu::ShaderModule,
    bind_group_layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    /// Keyed by `(samples, double_sided, depth_write)`.
    pipelines: HashMap<(u32, bool, bool), wgpu::RenderPipeline>,
    sampler: wgpu::Sampler,
    /// 1x1 black HDR placeholder bound when no PiP pass ran this frame.
    placeholder_pip: wgpu::TextureView,
    /// Cached custom reticle textures by content hash.
    reticles: LruCache<String, wgpu::TextureView>,
    /// Cached square HDR + MSAA + Depth render targets for the PiP pass.
    targets: Option<FrameTargets>,
}

impl OpticResources {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("weft-optic-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../optic.wgsl").into()),
        });
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("weft-optic-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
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
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("weft-optic-pipeline-layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("weft-optic-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let placeholder_pip = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("weft-optic-placeholder-pip"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: HDR_FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor::default());

        Self {
            shader,
            bind_group_layout,
            pipeline_layout,
            pipelines: HashMap::new(),
            sampler,
            placeholder_pip,
            reticles: LruCache::new(NonZeroUsize::new(CACHE_CAPACITY.get()).unwrap()),
            targets: None,
        }
    }

    /// Readies cached square PiP render targets (`resolution`x`resolution`).
    pub(super) fn prepare_targets(
        &mut self,
        device: &wgpu::Device,
        resolution: u32,
        samples: u32,
        see_through: Option<SceneReads>,
    ) -> &FrameTargets {
        let wanted = see_through.unwrap_or_default();
        let had = self.targets.as_ref().map(|t| t.reads()).unwrap_or_default();
        let reads = SceneReads {
            depth: wanted.depth || had.depth,
            color: wanted.color || had.color,
        };
        let stale = !matches!(
            &self.targets,
            Some(t) if t.size() == (resolution, resolution) && t.samples() == samples && t.reads() == reads
        );
        if stale {
            self.targets = Some(FrameTargets::new_minimal(
                device,
                (resolution, resolution),
                samples,
                reads,
            ));
        }
        self.targets.as_ref().expect("just created")
    }

    pub(super) fn targets(&self) -> &FrameTargets {
        self.targets.as_ref().expect("prepare_targets called")
    }

    fn pipeline(
        &mut self,
        device: &wgpu::Device,
        samples: u32,
        double_sided: bool,
        depth_write: bool,
    ) -> wgpu::RenderPipeline {
        self.pipelines
            .entry((samples, double_sided, depth_write))
            .or_insert_with(|| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("weft-optic-pipeline"),
                    layout: Some(&self.pipeline_layout),
                    vertex: wgpu::VertexState {
                        module: &self.shader,
                        entry_point: Some("vs_main"),
                        buffers: &[Some(vertex_layout())],
                        compilation_options: Default::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &self.shader,
                        entry_point: Some("fs_optic"),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: HDR_FORMAT,
                            blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                        compilation_options: Default::default(),
                    }),
                    primitive: wgpu::PrimitiveState {
                        topology: wgpu::PrimitiveTopology::TriangleList,
                        front_face: wgpu::FrontFace::Ccw,
                        cull_mode: (!double_sided).then_some(wgpu::Face::Back),
                        ..Default::default()
                    },
                    depth_stencil: Some(wgpu::DepthStencilState {
                        format: DEPTH_FORMAT,
                        depth_write_enabled: Some(depth_write),
                        depth_compare: Some(wgpu::CompareFunction::LessEqual),
                        stencil: wgpu::StencilState::default(),
                        bias: wgpu::DepthBiasState::default(),
                    }),
                    multisample: wgpu::MultisampleState {
                        count: samples,
                        ..Default::default()
                    },
                    multiview_mask: None,
                    cache: None,
                })
            })
            .clone()
    }

    fn reticle_view(
        &mut self,
        device: &wgpu::Device,
        queue: &GpuQueue,
        white_view: &wgpu::TextureView,
        hash: Option<&str>,
        store: &engine_assets::AssetStore,
    ) -> Result<wgpu::TextureView, RenderError> {
        let Some(hash) = hash else {
            return Ok(white_view.clone());
        };
        if let Some(view) = self.reticles.get(hash) {
            return Ok(view.clone());
        }
        let view = load_rgba_view(
            hash,
            device,
            queue,
            store,
            mipmap::TextureKind::SrgbColor,
            None,
        )?;
        self.reticles.put(hash.to_string(), view.clone());
        Ok(view)
    }

    /// Prepares all visible `Optic` lenses to draw inside `weft-view-model-pass`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare_draws(
        &mut self,
        (device, queue): (&wgpu::Device, &GpuQueue),
        white_view: &wgpu::TextureView,
        cache: &DrawableCache,
        scene: &ExtractedScene,
        active_pip: Option<&ExtractedOpticPip>,
        pip_enabled: bool,
        store: &engine_assets::AssetStore,
    ) -> Result<Option<OpticDraws>, RenderError> {
        let Some(vm) = scene.view_models.as_ref() else {
            return Ok(None);
        };
        if scene.optics.is_empty() {
            return Ok(None);
        }

        let mut ordered: Vec<&ExtractedOptic> = scene.optics.iter().collect();
        // Back to front in camera space (most negative Z first).
        ordered.sort_by(|a, b| a.transform.position.z.total_cmp(&b.transform.position.z));

        let mut draws = Vec::with_capacity(ordered.len());
        for entry in ordered {
            let Some(drawable_idx) = cache
                .drawables
                .iter()
                .position(|d| d.entity == entry.entity && d.visible && d.optic)
            else {
                continue;
            };
            let Some(prepared) = cache.prepared[drawable_idx].as_ref() else {
                continue;
            };

            let reticle_view = self.reticle_view(
                device,
                queue,
                white_view,
                entry.optic.reticle_texture.as_deref(),
                store,
            )?;

            let rot = entry.transform.rotation.normalize();
            let optic_right = (rot * Vec3::X).normalize();
            let optic_up = (rot * Vec3::Y).normalize();
            let optic_forward = (rot * Vec3::NEG_Z).normalize();

            let (
                mode_u32,
                mag,
                eye_relief,
                exit_pupil,
                relief_tol,
                distortion,
                focal_u32,
                ref_zoom,
                tint,
                tint_a,
                tan_half_pip,
                uses_pip_tex,
            ) = match entry.optic.kind {
                OpticKind::Collimated { tint, tint_alpha } => (
                    0u32, 1.0f32, 0.1f32, 0.005f32, 0.05f32, 0.0f32, 0u32, 1.0f32, tint,
                    tint_alpha, 1.0f32, false,
                ),
                OpticKind::Magnified {
                    magnification,
                    mode,
                    eye_relief,
                    exit_pupil,
                    relief_tolerance,
                    distortion,
                    focal_plane,
                    reticle_reference_zoom,
                    ..
                } => {
                    let is_pip_target = pip_enabled
                        && mode == OpticMode::PictureInPicture
                        && active_pip.is_some_and(|p| p.entity == entry.entity);
                    let (mode_u32, tan_half) = if is_pip_target {
                        (1u32, active_pip.unwrap().tan_half_pip)
                    } else if mode == OpticMode::PictureInPicture && pip_enabled {
                        // Inactive PiP optic (e.g. hipfire): still dark lens, no PiP texture needed.
                        let tan_a = (entry.optic.lens_radius / eye_relief).max(1e-4);
                        (
                            1u32,
                            (PIP_FRUSTUM_MARGIN * tan_a * vm.k_fov / magnification)
                                .clamp(1e-4, 2.0),
                        )
                    } else {
                        (2u32, 1.0f32)
                    };
                    let focal_u32 = match focal_plane {
                        FocalPlane::First => 0u32,
                        FocalPlane::Second => 1u32,
                    };
                    (
                        mode_u32,
                        magnification,
                        eye_relief,
                        exit_pupil,
                        relief_tolerance,
                        distortion,
                        focal_u32,
                        reticle_reference_zoom,
                        [0.0; 3],
                        0.0f32,
                        tan_half,
                        is_pip_target,
                    )
                }
            };

            let reticle_u32 = match entry.optic.reticle {
                ReticleKind::Dot => 0,
                ReticleKind::CircleDot => 1,
                ReticleKind::ChevronBdc => 2,
                ReticleKind::MilCrosshair => 3,
                ReticleKind::Custom => 4,
            };

            let uniform = OpticUniform {
                model_cam: prepared.model.to_cols_array_2d(),
                vm_proj: vm.proj.to_cols_array_2d(),
                optic_right: optic_right.extend(0.0).to_array(),
                optic_up: optic_up.extend(0.0).to_array(),
                optic_forward: optic_forward.extend(0.0).to_array(),
                optic_center_kfov: entry.transform.position.extend(vm.k_fov).to_array(),
                lens_params: [entry.optic.lens_radius, mag, eye_relief, exit_pupil],
                scope_params: [
                    relief_tol,
                    distortion,
                    tan_half_pip,
                    entry.optic.reticle_angular_size,
                ],
                reticle_color_ref: [
                    entry.optic.reticle_color[0],
                    entry.optic.reticle_color[1],
                    entry.optic.reticle_color[2],
                    ref_zoom,
                ],
                tint: [tint[0], tint[1], tint[2], tint_a],
                flags: [
                    mode_u32,
                    reticle_u32,
                    focal_u32,
                    u32::from(entry.optic.active),
                ],
            };

            let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("weft-optic-uniform"),
                size: std::mem::size_of::<OpticUniform>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&uniform_buf, 0, bytemuck::bytes_of(&uniform));

            let pip_view = if uses_pip_tex {
                &self
                    .targets
                    .as_ref()
                    .expect("PiP targets prepared")
                    .hdr_view
            } else {
                &self.placeholder_pip
            };

            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("weft-optic-bind-group"),
                layout: &self.bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: uniform_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(pip_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(&reticle_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ],
            });

            // Magnified ocular lenses write their aperture depth (discarding outside
            // `r_norm > 1.0`) so foreground `over_view_models` combustion behind the
            // lens never paints a bore-clipped circle onto the center of the glass,
            // while still bursting naturally outside the scope housing. Collimated 1x
            // open glass stays non-depth-writing so flashes remain visible uniformly
            // through the entire clear window.
            let depth_write = matches!(entry.optic.kind, OpticKind::Magnified { .. });
            let pipeline = self.pipeline(device, scene.msaa, entry.double_sided, depth_write);
            draws.push(OpticDraw {
                pipeline,
                bind_group,
                vertex: prepared.vertex.clone(),
                index: prepared.index.clone(),
                count: prepared.count,
            });
        }

        if draws.is_empty() {
            Ok(None)
        } else {
            Ok(Some(OpticDraws { draws }))
        }
    }
}

/// Maps every pipeline in `from` (the main pass's) to its exact counterpart in
/// `to` (the PiP pass's, which omits ambient occlusion and clusters).
pub(super) fn remap_pipelines(from: &MainPipelines, to: &MainPipelines) -> PipelineRemap {
    from.remap_to(to)
}
