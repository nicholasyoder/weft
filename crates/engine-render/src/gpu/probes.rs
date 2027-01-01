use glam::{Mat4, Vec3};

use super::frame::{color_pass, draw_mesh_batches, lod_select};
use super::lighting::{LightingBindings, Lights};
use super::pipelines::vertex_layout;
use super::resources::{map_readback, read_capture, write_square_mips};
use super::shadows::{
    encode_shadow_passes, shadow_view_batches, ShadowCasters, ShadowTarget, ShadowViewDraws,
    SHADOW_CASCADES, SHADOW_CASCADE_GUARD_TEXELS, SHADOW_CASTER_REACH, SHADOW_DEPTH_BIAS_TEXELS,
    SHADOW_MAP_SIZE, SHADOW_NORMAL_OFFSET_TEXELS,
};
use super::uniforms::{GpuProbe, GpuShadowView, LightingUniforms};
use super::{RenderContext, DEPTH_FORMAT};
use crate::batch::{
    frustum_planes, Batch, Classes, DrawBuffers, DrawKey, FrameDraws, PassStats, ViewUniform,
    WindFrame,
};
use crate::drawables::{
    count_view, encode_visible, part_numbers, Drawable, DrawableCache, LodEye, WorldLod, INDEX_MASK,
};
use crate::error::RenderError;
use crate::gpu::GpuQueue;
use crate::ibl;
use crate::terrain::TerrainGpu;

/// The most `LightProbe`s a scene may have (ADR-0054). Each is two
/// 64² cubes of `Rgba16Float` (0.5 MiB with mips) and two captures of the
/// scene, six faces each, at load; every fragment tests every probe's box.
/// More is `RenderError::TooManyLightProbes`.
pub const MAX_LIGHT_PROBES: usize = 16;
/// How many times the probes are captured, each pass lit by the previous
/// one's probes (ADR-0054). The first sees the scene's surfaces lit by its
/// lights and emission alone; the second adds one bounce of the sky and of
/// that light, which in a street between walls is what lights the walls'
/// shadowed sides and the ground under them.
const PROBE_CAPTURE_PASSES: usize = 2;
/// A capture's faces' near and far planes, in meters.
const PROBE_CAPTURE_NEAR: f32 = 0.05;
const PROBE_CAPTURE_FAR: f32 = 1000.0;
/// The sun's shadow in a capture is one orthographic view (ADR-0054),
/// fitted to the sphere around every probe's box widened by this much:
/// the surfaces a probe sees that are lit by the sun are near it.
/// Further out, the sun lights a capture unshadowed.
const PROBE_SHADOW_MARGIN: f32 = 20.0;
/// The capture targets' format: HDR radiance, and in the local layer's
/// alpha how much of a texel geometry covers.
const PROBE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// A validated `LightProbe` (ADR-0054), in entity order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ProbeVolume {
    /// The capture point and the box's centre.
    pub(super) center: Vec3,
    /// Half the box's size.
    pub(super) half: Vec3,
    /// Per axis.
    pub(super) blend_distance: Vec3,
    pub(super) box_projection: bool,
}

impl ProbeVolume {
    /// The probe as the shader reads it, with its SH zeroed.
    fn gpu(&self) -> GpuProbe {
        let min = self.center - self.half;
        let max = self.center + self.half;
        GpuProbe {
            box_min: [
                min.x,
                min.y,
                min.z,
                f32::from(u8::from(self.box_projection)),
            ],
            box_max: [max.x, max.y, max.z, 0.0],
            position: [self.center.x, self.center.y, self.center.z, 0.0],
            blend: self.blend_distance.extend(0.0).to_array(),
            sh_local: [[0.0; 4]; 9],
            sh_bounce: [[0.0; 4]; 9],
        }
    }
}

/// The light probes' cube array (ADR-0054) for `probes` probes, two cubes
/// each, `PROBE_SIZE`² with every prefiltered level; zero probes is the
/// 1x1, one-cube placeholder bound until a scene has one.
pub(super) fn probe_cube_array(device: &wgpu::Device, probes: usize) -> wgpu::Texture {
    let (size, levels, layers) = match probes {
        0 => (1, 1, 6),
        n => (ibl::PROBE_SIZE, ibl::SPECULAR_LEVELS, 12 * n as u32),
    };
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("weft-probe-cubes"),
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: layers,
        },
        mip_level_count: levels,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: PROBE_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

/// The light probes' GPU state (ADR-0054). The capture's pipelines are in
/// `PipelineCache` (terrain's in `TerrainGpu`).
pub(super) struct ProbeResources {
    /// Every probe's box and SH (binding 10), allocated once at
    /// `MAX_LIGHT_PROBES`.
    pub(super) buffer: wgpu::Buffer,
    /// A cube array (binding 11), two cubes per probe, grown (never shrunk)
    /// to a power of two of probes, a 1x1 placeholder until a scene has
    /// one, which rebuilds the lighting bind group.
    pub(super) cubes: wgpu::Texture,
    capacity: usize,
    /// Everything the last capture saw, byte for byte
    /// (`probe_capture_key`); a frame whose probes would see anything else
    /// recaptures them, so a reused context renders exactly what a fresh
    /// one would.
    key: Option<Vec<u8>>,
    /// The captures' draw buffers (ADR-0055), grown and never shrunk.
    draws: Option<DrawBuffers>,
}

impl ProbeResources {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-light-probes"),
            size: (MAX_LIGHT_PROBES * std::mem::size_of::<GpuProbe>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            buffer,
            cubes: probe_cube_array(device, 0),
            capacity: 0,
            key: None,
            draws: None,
        }
    }

    /// Grows the light probes' cube array (ADR-0054) to hold `probes`
    /// probes, if it doesn't yet (to the next power of two), and marks the
    /// lighting bind group stale around it. Never shrinks it.
    fn ensure_capacity(
        &mut self,
        device: &wgpu::Device,
        probes: usize,
        lighting: &mut LightingBindings,
    ) {
        if probes <= self.capacity {
            return;
        }
        let capacity = probes.next_power_of_two().min(MAX_LIGHT_PROBES);
        self.cubes = probe_cube_array(device, capacity);
        self.capacity = capacity;
        lighting.mark_stale();
    }

    /// Readies the probes for a capture: grown to hold `probes`, which are
    /// written with their SH zeroed, and every cube zeroed, so the first
    /// pass's surfaces get no light from them. Returns the probes as
    /// written.
    fn begin_capture(
        &mut self,
        device: &wgpu::Device,
        queue: &GpuQueue,
        probes: &[ProbeVolume],
        lighting: &mut LightingBindings,
    ) -> Vec<GpuProbe> {
        self.ensure_capacity(device, probes.len(), lighting);
        let gpu_probes: Vec<GpuProbe> = probes.iter().map(ProbeVolume::gpu).collect();
        queue.write_buffer(&self.buffer, 0, bytemuck::cast_slice(&gpu_probes));
        let layers = 12 * probes.len() as u32;
        let zeros = vec![0u8; (ibl::PROBE_SIZE * ibl::PROBE_SIZE * 8 * layers) as usize];
        write_square_mips(
            queue,
            &self.cubes,
            ibl::PROBE_SIZE,
            8,
            0,
            layers,
            (0..ibl::SPECULAR_LEVELS).map(|level| {
                let size = ibl::PROBE_SIZE >> level;
                &zeros[..(size * size * 8 * layers) as usize]
            }),
        );
        gpu_probes
    }

    /// Uploads one capture pass's prefiltered probes: each probe's SH into
    /// `gpu_probes`, written whole, and its two cubes.
    fn upload(&self, queue: &GpuQueue, filtered: &[ibl::ProbeIbl], gpu_probes: &mut [GpuProbe]) {
        for (i, probe) in filtered.iter().enumerate() {
            gpu_probes[i].sh_local = probe.sh_local;
            gpu_probes[i].sh_bounce = probe.sh_bounce;
            for (cube, levels) in [&probe.local, &probe.bounce].into_iter().enumerate() {
                write_square_mips(
                    queue,
                    &self.cubes,
                    ibl::PROBE_SIZE,
                    8,
                    6 * (2 * i + cube) as u32,
                    6,
                    levels.iter().map(|texels| bytemuck::cast_slice(texels)),
                );
            }
        }
        queue.write_buffer(&self.buffer, 0, bytemuck::cast_slice(gpu_probes));
    }

    /// Captures the probes `draws` draws (`ensure_probes`),
    /// `PROBE_CAPTURE_PASSES` times, each pass lit (through `lights`) by
    /// the previous one's: the shadow maps on the first pass, then six
    /// faces of each probe into two layers, read back, prefiltered on the
    /// CPU (`ibl::from_capture`, one thread per probe) and uploaded with
    /// `gpu_probes`. Blocks until it's done.
    fn capture(
        &mut self,
        device: &wgpu::Device,
        queue: &GpuQueue,
        draws: &CaptureDraws,
        lights: &wgpu::BindGroup,
        mut gpu_probes: Vec<GpuProbe>,
    ) -> Result<(), RenderError> {
        // Render targets for one probe's six faces, reused probe by probe
        // (each probe's faces are copied out before the next one draws),
        // and the buffer every probe's faces are read back into.
        let size = ibl::PROBE_CAPTURE_SIZE;
        let layer_target = |label| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: size,
                    height: size,
                    depth_or_array_layers: 6,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: PROBE_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
        };
        let local_target = layer_target("weft-capture-local");
        let bounce_target = layer_target("weft-capture-bounce");
        let depth_view = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("weft-capture-depth"),
                size: wgpu::Extent3d {
                    width: size,
                    height: size,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: DEPTH_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor::default());
        let face_view = |texture: &wgpu::Texture, face: u32| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_array_layer: face,
                array_layer_count: Some(1),
                ..Default::default()
            })
        };
        let local_faces: Vec<_> = (0..6).map(|f| face_view(&local_target, f)).collect();
        let bounce_faces: Vec<_> = (0..6).map(|f| face_view(&bounce_target, f)).collect();
        let face_bytes = (size * size * 8) as u64;
        let probe_bytes = 12 * face_bytes;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-capture-readback"),
            size: probe_bytes * (draws.faces.len() / 6) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        for pass in 0..PROBE_CAPTURE_PASSES {
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("weft-capture-encoder"),
            });
            if pass == 0 {
                encode_shadow_passes(
                    &mut encoder,
                    &draws.bind_group,
                    &draws.shadow_keys,
                    &draws.shadow_views,
                    |_| None,
                );
            }
            for (i, faces) in draws.faces.chunks(6).enumerate() {
                for (face, (view, batches)) in faces.iter().enumerate() {
                    let clear = wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    };
                    let mut pass = color_pass(
                        &mut encoder,
                        "weft-capture-pass",
                        &[
                            (&local_faces[face], None, clear),
                            (&bounce_faces[face], None, clear),
                        ],
                        Some((&depth_view, wgpu::StoreOp::Discard)),
                        None,
                    );
                    draw_mesh_batches(
                        &mut pass,
                        batches,
                        &draws.keys,
                        &draws.bind_group,
                        *view,
                        lights,
                        (&|p| Some(p.clone()), &mut |_, _| {}),
                    );
                }
                for (layer, target) in [&local_target, &bounce_target].into_iter().enumerate() {
                    encoder.copy_texture_to_buffer(
                        wgpu::TexelCopyTextureInfo {
                            texture: target,
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        wgpu::TexelCopyBufferInfo {
                            buffer: &readback,
                            layout: wgpu::TexelCopyBufferLayout {
                                offset: i as u64 * probe_bytes + layer as u64 * 6 * face_bytes,
                                bytes_per_row: Some(size * 8),
                                rows_per_image: Some(size),
                            },
                        },
                        wgpu::Extent3d {
                            width: size,
                            height: size,
                            depth_or_array_layers: 6,
                        },
                    );
                }
            }
            queue.submit(std::iter::once(encoder.finish()));
            let captured = map_readback(device, &readback)?;
            let filtered: Vec<ibl::ProbeIbl> = std::thread::scope(|scope| {
                let handles: Vec<_> = captured
                    .chunks(probe_bytes as usize)
                    .map(|bytes| {
                        scope.spawn(move || {
                            let (local, bounce) = bytes.split_at(6 * face_bytes as usize);
                            ibl::from_capture(read_capture(local, size), read_capture(bounce, size))
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|h| h.join().expect("a probe's prefilter panicked"))
                    .collect()
            });
            self.upload(queue, &filtered, &mut gpu_probes);
        }
        Ok(())
    }
}

/// Everything a light probe capture draws (ADR-0055), in its own draw
/// buffers (`bind_group`): the shadow views' batches and their classes'
/// keys, and each probe's six faces' view entries and batches, with
/// their classes' keys.
struct CaptureDraws {
    bind_group: wgpu::BindGroup,
    shadow_keys: Vec<DrawKey>,
    shadow_views: Vec<ShadowViewDraws>,
    keys: Vec<DrawKey>,
    faces: Vec<(u32, Vec<Batch>)>,
}

impl RenderContext {
    /// Makes the light probes (ADR-0054) match this frame: a no-op when
    /// everything they see is what they saw last (`probe_capture_key`),
    /// otherwise a full capture, which blocks until it's done.
    ///
    /// The probes are zeroed, so the first pass's surfaces get no light
    /// from them, then captured `PROBE_CAPTURE_PASSES` times, each pass lit
    /// by the previous one's: the shadow maps (the sun's fitted to the
    /// probes, `capture_shadow_view`, and every local light's), then six
    /// faces of each probe into two layers, read back, prefiltered on the
    /// CPU (`ibl::from_capture`, one thread per probe) and uploaded. Only
    /// the meshes with `in_light_probes` are drawn or cast shadows. The
    /// main pass then rewrites every buffer the capture used.
    pub(super) fn ensure_probes(
        &mut self,
        probes: &[ProbeVolume],
        cache: &DrawableCache,
        lights: &Lights,
        asset_store: &engine_assets::AssetStore,
    ) -> Result<(), RenderError> {
        let key = probe_capture_key(probes, cache.probe_seen, lights);
        if self.probes.key.as_ref() == Some(&key) {
            return Ok(());
        }
        // Until this capture is complete, nothing is. It draws its own
        // shadow maps into the frame's layers, so none holds what the frame
        // last drew there (ADR-0058).
        self.probes.key = None;
        self.shadows.forget_layers();
        let drawables = &cache.drawables;
        let gpu_probes = self.probes.begin_capture(
            &self.core.device,
            &self.core.queue,
            probes,
            &mut self.lighting,
        );

        // The lights as the capture sees them: the sun's one view (no
        // cascades: with `shadow_forward` zero every receiver's depth is 0,
        // inside the first, which never ends or blends), and the probes.
        let seen: Vec<&Drawable> = drawables.iter().filter(|d| d.in_light_probes).collect();
        let sun_casts = lights.uniforms.shadow_caster_index >= 0;
        let mut uniforms = LightingUniforms {
            shadow_forward: [0.0; 4],
            cascade_blend: [f32::MAX; 4],
            probe_count: [probes.len() as f32, 0.0, 0.0, 0.0],
            ..lights.uniforms
        };
        let mut shadow_targets: Vec<ShadowTarget> = Vec::new();
        if sun_casts {
            let sun = lights.list[lights.uniforms.shadow_caster_index as usize];
            let view = capture_shadow_view(Vec3::from_slice(&sun.pos_or_dir[..3]), probes);
            uniforms.cascades = [view; SHADOW_CASCADES];
            shadow_targets.push(
                self.shadows
                    .capture_sun_target(Mat4::from_cols_array_2d(&view.view_proj)),
            );
        }
        self.shadows.push_local_targets(
            &self.core.device,
            &self.core.queue,
            lights,
            &mut self.lighting,
            &mut shadow_targets,
        );
        self.lighting
            .write(&self.core.queue, &uniforms, &lights.list);
        // Everything the capture draws (ADR-0055), in its own draw
        // buffers: the shadow views' casters and each face's meshes, each
        // view culled to its own frustum. The same for every pass.
        let prepared = self.assets.prepare(
            &self.core.device,
            &self.core.queue,
            &self.shared,
            &mut self.terrain,
            seen.iter().copied(),
            asset_store,
        )?;
        let models = prepared.iter().map(|p| p.model.to_cols_array_2d());
        let mut frame = FrameDraws::new(self.shared.draw_stride, models.collect());
        let mut shadow_classes = Classes::default();
        let shadow_class = match shadow_targets.is_empty() {
            true => Vec::new(),
            false => self.pipelines.shadow_classes(
                seen.iter().copied().zip(&prepared),
                &mut frame,
                &mut shadow_classes,
            ),
        };
        let bounds: Vec<_> = prepared.iter().map(|p| p.bounds).collect();
        // Levels of detail (ADR-0068), chosen from the probes, switched
        // outright: each face's from its probe, the shadows' from the
        // nearest probe.
        let lod: Vec<Option<WorldLod>> = seen
            .iter()
            .zip(&prepared)
            .map(|(d, p)| d.lod.as_ref().map(|band| WorldLod::new(band, p.model)))
            .collect();
        let level: Vec<u8> = seen.iter().map(|d| d.level).collect();
        let span: Vec<u32> = part_numbers(&seen);
        let probe_eye = |points: Vec<Vec3>| LodEye {
            points,
            // A capture face's field of view is 90 degrees.
            scale: 1.0,
            fade: false,
            limit: f32::INFINITY,
        };
        let shadow_eye = probe_eye(probes.iter().map(|p| p.center).collect());
        let shadow_views: Vec<ShadowViewDraws> = shadow_view_batches(
            &ShadowCasters {
                bounds: &bounds,
                classes: &shadow_class,
                class_count: shadow_classes.keys.len(),
                lod: &lod,
                level: &level,
                span: &span,
                // A capture sees no scatter (ADR-0078).
                owners: &[],
                has_lod: lod.iter().any(Option::is_some),
                eye: &shadow_eye,
                receivers: &[],
                winds: &[],
            },
            &shadow_targets,
            &mut frame,
            &mut PassStats::default(),
            None,
        )
        .into_iter()
        .map(|(draws, _)| draws)
        .collect();
        let mut classes = Classes::default();
        let mut class = Vec::with_capacity(prepared.len());
        for (d, p) in seen.iter().zip(&prepared) {
            let pipeline = match d.terrain {
                Some(_) => terrain_capture_pipeline(&self.core.device, &mut self.terrain),
                None => self.pipelines.capture_pipeline(
                    &self.core.device,
                    (d.alpha_mode, p.joints.is_some(), d.double_sided),
                ),
            };
            class.push(classes.id(DrawKey {
                pipeline,
                vertex: p.vertex.clone(),
                index: p.index.clone(),
                count: p.count,
                textures: Some(p.textures.clone()),
                joints: p.joints.clone(),
                material: frame.material(d.material_uniform(false)),
                sway: None,
            }));
        }
        let mut face_draws: Vec<(u32, Vec<Batch>)> = Vec::with_capacity(6 * probes.len());
        let mut stats = PassStats::default();
        let entities = level.iter().filter(|&&l| l == 0).count() as u32;
        for probe in probes {
            let eye = probe_eye(vec![probe.center]);
            for face in 0..6 {
                let view_proj = capture_face_view_proj(probe.center, face);
                let view = frame.view(ViewUniform {
                    view_proj: view_proj.to_cols_array_2d(),
                    camera_pos: [probe.center.x, probe.center.y, probe.center.z, 1.0],
                    // Light probes see the world still (ADR-0082).
                    wind: WindFrame::default(),
                });
                let planes = frustum_planes(view_proj);
                let visible: Vec<u32> = prepared
                    .iter()
                    .enumerate()
                    .filter_map(|(i, p)| {
                        let fade = lod_select(&lod[i], &eye)?;
                        let shown = p.bounds.is_none_or(|b| b.in_frustum(&planes));
                        shown.then(|| encode_visible(i, fade))
                    })
                    .collect();
                let items = visible
                    .iter()
                    .map(|&v| (v, class[(v & INDEX_MASK) as usize]));
                let batches = frame.batch(classes.keys.len(), items);
                stats.add_view(&batches, entities, count_view(&visible, &level, &span, &[]));
                face_draws.push((view, batches));
            }
        }
        self.stats.probes = stats;
        let draw_bind_group = DrawBuffers::upload(
            &mut self.probes.draws,
            &self.core.device,
            &self.core.queue,
            &self.shared.draw_layout,
            &frame,
        );
        let lights_bind_group = self
            .lighting
            .bind_group(&self.core.device, &self.shadows, &self.ibl, &self.probes)
            .clone();
        self.probes.capture(
            &self.core.device,
            &self.core.queue,
            &CaptureDraws {
                bind_group: draw_bind_group,
                shadow_keys: shadow_classes.keys,
                shadow_views,
                keys: classes.keys,
                faces: face_draws,
            },
            &lights_bind_group,
            gpu_probes,
        )?;
        self.probes.key = Some(key);
        Ok(())
    }
}

/// The capture pipeline (ADR-0054) for terrain (ADR-0070), built on
/// first use.
fn terrain_capture_pipeline(
    device: &wgpu::Device,
    terrain: &mut TerrainGpu,
) -> wgpu::RenderPipeline {
    if let Some(pipeline) = &terrain.capture {
        return pipeline.clone();
    }
    let shader = terrain.shader(device).clone();
    let pipeline = build_capture_pipeline(
        device,
        "weft-terrain-capture-pipeline",
        &terrain.pipeline_layout,
        &shader,
        vertex_layout(),
        ("vs_terrain", "fs_capture_terrain"),
        Some(wgpu::Face::Back),
    );
    terrain.capture = Some(pipeline.clone());
    pipeline
}

/// A light probe capture's pipeline (ADR-0054): `entry_points` (vertex,
/// fragment) of `shader` drawing into the two capture layers' targets
/// (`PROBE_FORMAT`, unblended), depth-tested and written, one sample per
/// pixel.
pub(super) fn build_capture_pipeline(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    vertex_layout: wgpu::VertexBufferLayout,
    (vertex_entry_point, fragment_entry_point): (&str, &str),
    cull_mode: Option<wgpu::Face>,
) -> wgpu::RenderPipeline {
    let target = Some(wgpu::ColorTargetState {
        format: PROBE_FORMAT,
        blend: None,
        write_mask: wgpu::ColorWrites::ALL,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(vertex_entry_point),
            buffers: &[Some(vertex_layout)],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(fragment_entry_point),
            targets: &[target.clone(), target],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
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
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

/// Everything a light probe capture depends on (ADR-0054), byte for byte:
/// the probes, every mesh they see, and the lights (their list and local
/// shadow views, neither of which depends on the camera). The meshes are
/// their generation (`DrawableCache::probe_seen`, ADR-0058), replaced
/// whenever one of them changes in any of its rendering inputs, is added
/// or removed. The environment isn't in it: a capture never reads the
/// environment map, which the main pass applies through the probes' sky
/// visibility and bounce scale every frame. Compared whole, not hashed,
/// and generations are never reused, so two different scenes can never
/// share a capture.
fn probe_capture_key(probes: &[ProbeVolume], probe_seen: u64, lights: &Lights) -> Vec<u8> {
    let mut key = Vec::new();
    key.extend_from_slice(&(probes.len() as u64).to_le_bytes());
    for probe in probes {
        key.extend_from_slice(bytemuck::bytes_of(&probe.gpu()));
    }
    key.extend_from_slice(&probe_seen.to_le_bytes());
    key.push(0xff);
    key.extend_from_slice(&lights.uniforms.count.to_le_bytes());
    key.extend_from_slice(&lights.uniforms.shadow_caster_index.to_le_bytes());
    key.extend_from_slice(bytemuck::cast_slice(&lights.list));
    key.extend_from_slice(bytemuck::cast_slice(&lights.shadow_views));
    key
}

/// The orthographic view that shadows the sun in a probe capture
/// (ADR-0054), one cascade's worth fitted to the sphere around every
/// probe's box, widened by `PROBE_SHADOW_MARGIN`, with the cascades' own
/// biases and guard band. Its far end is unbounded, so every receiver
/// looks it up (the capture's `shadow_forward` is zero).
fn capture_shadow_view(direction: Vec3, probes: &[ProbeVolume]) -> GpuShadowView {
    let min = probes
        .iter()
        .map(|p| p.center - p.half)
        .fold(Vec3::splat(f32::INFINITY), Vec3::min);
    let max = probes
        .iter()
        .map(|p| p.center + p.half)
        .fold(Vec3::splat(f32::NEG_INFINITY), Vec3::max);
    let center = 0.5 * (min + max);
    let radius = 0.5 * (max - min).length() + PROBE_SHADOW_MARGIN;
    let dir = direction.normalize();
    let up = if dir.dot(Vec3::Y).abs() > 0.99 {
        Vec3::X
    } else {
        Vec3::Y
    };
    let rotation = glam::camera::rh::view::look_at_mat4(Vec3::ZERO, dir, up);
    let size = SHADOW_MAP_SIZE as f32;
    let half = radius * size / (size - 2.0 * SHADOW_CASCADE_GUARD_TEXELS);
    let texel = 2.0 * half / size;
    let reach = radius + SHADOW_CASTER_REACH;
    let light_view =
        Mat4::from_translation(-(rotation.transform_point3(center) + Vec3::Z * reach)) * rotation;
    let proj = glam::camera::rh::proj::directx::orthographic(
        -half,
        half,
        -half,
        half,
        0.0,
        reach + radius,
    );
    GpuShadowView {
        view_proj: (proj * light_view).to_cols_array_2d(),
        params: [
            texel,
            SHADOW_NORMAL_OFFSET_TEXELS,
            SHADOW_DEPTH_BIAS_TEXELS,
            f32::MAX,
        ],
    }
}

/// The view-projection of face `face` of a capture at `center`, in the
/// cube's face order, and as a right-handed view: so it comes out mirrored
/// left to right against the cube's own (left-handed) texel layout, which
/// `read_capture` undoes.
fn capture_face_view_proj(center: Vec3, face: usize) -> Mat4 {
    let (forward, up) = match face {
        0 => (Vec3::X, Vec3::Y),
        1 => (Vec3::NEG_X, Vec3::Y),
        2 => (Vec3::Y, Vec3::NEG_Z),
        3 => (Vec3::NEG_Y, Vec3::Z),
        4 => (Vec3::Z, Vec3::Y),
        _ => (Vec3::NEG_Z, Vec3::Y),
    };
    let projection = glam::camera::rh::proj::directx::perspective(
        std::f32::consts::FRAC_PI_2,
        1.0,
        PROBE_CAPTURE_NEAR,
        PROBE_CAPTURE_FAR,
    );
    projection * glam::camera::rh::view::look_at_mat4(center, center + forward, up)
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    use crate::components::{Light, LightKind, Material, MeshKind, MeshRef};
    use crate::drawables::DrawableCache;
    use crate::gpu::extract::extract_probes;
    use crate::gpu::test_support::{camera_at, probe};
    use crate::ibl;
    use crate::terrain::TerrainGeometries;
    use engine_core::{EnvironmentSettings, Transform};

    /// Each capture face (ADR-0054) looks along its cube face's axis, and
    /// a texel's direction lands where `read_capture` reads that texel
    /// from: mirrored left to right, rows top-down.
    #[test]
    fn capture_faces_line_up_with_the_cube_once_mirrored() {
        let center = Vec3::new(1.0, 2.0, -3.0);
        for face in 0..6 {
            let view_proj = capture_face_view_proj(center, face);
            for (s, t) in [(0.5, 0.5), (0.2, 0.3), (0.9, 0.15), (0.35, 0.8)] {
                let dir = Vec3::from_array(ibl::face_direction(face, s, t));
                let clip = view_proj * (center + dir).extend(1.0);
                let ndc = clip.truncate() / clip.w;
                assert!(clip.w > 0.0, "face {face}");
                // Pixel column x reads texel size − 1 − x.
                assert!((ndc.x - (1.0 - 2.0 * s)).abs() < 1e-5, "face {face}: {ndc}");
                assert!((ndc.y - (1.0 - 2.0 * t)).abs() < 1e-5, "face {face}: {ndc}");
            }
        }
    }

    #[test]
    fn a_probe_volume_is_its_box_around_its_position() {
        let mut world = hecs::World::new();
        world.spawn((
            Transform::from_position(Vec3::new(1.0, 2.0, 3.0)),
            probe(Vec3::new(4.0, 2.0, 6.0), Vec3::new(0.5, 0.0, 3.0)),
        ));
        let probes = extract_probes(&world).unwrap();
        assert_eq!(
            probes,
            vec![ProbeVolume {
                center: Vec3::new(1.0, 2.0, 3.0),
                half: Vec3::new(2.0, 1.0, 3.0),
                blend_distance: Vec3::new(0.5, 0.0, 3.0),
                box_projection: true,
            }]
        );
        let gpu = probes[0].gpu();
        assert_eq!(gpu.box_min, [-1.0, 1.0, 0.0, 1.0]);
        assert_eq!(gpu.box_max, [3.0, 3.0, 6.0, 0.0]);
    }

    /// What a probe capture depends on (ADR-0054): the probes, the meshes
    /// they see and the lights. Not the camera, the environment, or a mesh
    /// they don't see.
    #[test]
    fn the_capture_key_holds_everything_a_capture_sees_and_nothing_else() {
        let mesh = |position: Vec3, in_light_probes: bool| {
            (
                Transform::from_position(position),
                MeshRef {
                    mesh: MeshKind::Cube,
                    skin: None,
                    tangent: None,
                    casts_shadow: true,
                    two_sided_shadow: false,
                    in_light_probes,
                    receives_decals: true,
                    visible: true,
                    lod: None,
                },
                Material::default(),
            )
        };
        // One world and one cache, changed step by step as frames change
        // it (ADR-0058): each step's key against the one before.
        let mut world = hecs::World::new();
        let camera = world.spawn(camera_at(Vec3::splat(5.0)));
        let seen = world.spawn(mesh(Vec3::X, true));
        let unseen = world.spawn(mesh(Vec3::Y, false));
        let light = world.spawn((
            Transform::default(),
            Light {
                kind: LightKind::Point { range: 10.0 },
                color: [1.0; 3],
                intensity: 1.0,
                casts_shadow: true,
            },
        ));
        let probe_entity = world.spawn((Transform::default(), probe(Vec3::splat(4.0), Vec3::ZERO)));
        let mut cache = DrawableCache::default();
        let mut key = |world: &hecs::World, environment: EnvironmentSettings| {
            let scene = crate::gpu::extract::extract_scene(
                world,
                64,
                64,
                environment,
                &mut cache,
                &mut TerrainGeometries::default(),
                None,
                None,
            )
            .unwrap();
            probe_capture_key(&scene.probes, cache.probe_seen, &scene.lights)
        };
        let mut last = key(&world, EnvironmentSettings::default());
        let brighter = EnvironmentSettings {
            intensity: 3.0,
            ..EnvironmentSettings::default()
        };
        assert_eq!(last, key(&world, brighter), "the environment");
        let position = |world: &mut hecs::World, entity, to: Vec3| {
            world.get::<&mut Transform>(entity).unwrap().position = to;
        };
        type Step<'a> = (&'static str, bool, Box<dyn Fn(&mut hecs::World) + 'a>);
        let steps: Vec<Step> = vec![
            ("nothing", false, Box::new(|_| {})),
            (
                "the camera",
                false,
                Box::new(move |w| position(w, camera, Vec3::new(9.0, 1.0, 2.0))),
            ),
            (
                "an unseen mesh",
                false,
                Box::new(move |w| position(w, unseen, Vec3::X)),
            ),
            (
                "a new unseen mesh",
                false,
                Box::new(move |w| {
                    w.spawn(mesh(Vec3::Z, false));
                }),
            ),
            (
                "a seen mesh",
                true,
                Box::new(move |w| position(w, seen, Vec3::Y)),
            ),
            (
                "a seen mesh's material",
                true,
                Box::new(move |w| {
                    w.get::<&mut Material>(seen).unwrap().roughness = 0.25;
                }),
            ),
            (
                "the light",
                true,
                Box::new(move |w| {
                    w.get::<&mut Light>(light).unwrap().intensity = 2.0;
                }),
            ),
            (
                "the probe",
                true,
                Box::new(move |w| position(w, probe_entity, Vec3::Y)),
            ),
            // A hidden mesh (ADR-0060) is seen by nothing: hiding or
            // showing one the probes see recaptures them, and nothing done
            // to it while hidden, or to an unseen one, does.
            (
                "an unseen mesh hidden",
                false,
                Box::new(move |w| {
                    w.get::<&mut MeshRef>(unseen).unwrap().visible = false;
                }),
            ),
            (
                "and shown",
                false,
                Box::new(move |w| {
                    w.get::<&mut MeshRef>(unseen).unwrap().visible = true;
                }),
            ),
            (
                "a seen mesh hidden",
                true,
                Box::new(move |w| {
                    w.get::<&mut MeshRef>(seen).unwrap().visible = false;
                }),
            ),
            (
                "the hidden mesh moved",
                false,
                Box::new(move |w| position(w, seen, Vec3::Z)),
            ),
            (
                "and shown",
                true,
                Box::new(move |w| {
                    w.get::<&mut MeshRef>(seen).unwrap().visible = true;
                }),
            ),
            (
                "a seen mesh leaving the probes",
                true,
                Box::new(move |w| {
                    w.get::<&mut MeshRef>(seen).unwrap().in_light_probes = false;
                }),
            ),
            (
                "a new seen mesh",
                true,
                Box::new(move |w| {
                    w.spawn(mesh(Vec3::Z, true));
                }),
            ),
            (
                "a seen mesh despawned",
                true,
                Box::new(|w| {
                    let e = w
                        .query::<&MeshRef>()
                        .iter()
                        .find(|(_, m)| m.in_light_probes)
                        .map(|(e, _)| e)
                        .unwrap();
                    w.despawn(e).unwrap();
                }),
            ),
        ];
        for (what, changes, step) in steps {
            step(&mut world);
            let next = key(&world, EnvironmentSettings::default());
            assert_eq!(next != last, changes, "{what}");
            last = next;
        }
    }
}
