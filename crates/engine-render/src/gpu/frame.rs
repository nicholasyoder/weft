use std::path::Path;
use std::time::Instant;

use super::core::check_msaa_supported;
use super::cull::{GpuCull, LayerMode, LayerVolume, ViewSpec};
use super::extract::ExtractedScene;
use super::optics::{remap_pipelines, ExtractedOpticPip};
use super::particles_gpu::ParticleDraws;
use super::pipelines::{faded_pipeline, main_pipeline, MainPipelines, PipelineCache};
use super::post::FrameTargets;
use super::resources::live_skinned;
use super::see_through::{lights_group, SeeThroughList};
use super::shadows::{
    cascade_eye, cascade_receivers, encode_shadow_passes, shadow_view_batches, ShadowCasters,
};
use super::shadows::{ShadowLayer, ShadowTarget, ShadowViewDraws};
use super::timing::{lap, GpuTimer, Mark, Section};
use super::view_models::ViewModelDraws;
use super::RenderContext;
use crate::batch::{
    frustum_planes, Batch, DrawBuffers, DrawKey, FrameDraws, RenderStats, ViewUniform, WindFrame,
};
use crate::drawables::MainPass;
use crate::drawables::{
    count_view, fresh_generation, ClusterView, CullInput, DrawIds, Drawable, DrawableCache,
    FrameTables, LodEye, ViewKey, ViewMemo, ViewSlot, WorldLod, NO_MATERIAL, WIND_TIME_PERIOD,
};
use crate::error::RenderError;
use crate::timing::CpuTimes;

impl RenderContext {
    /// Records one frame into `encoder`: the shadow pass, the main 3D pass
    /// into the cached HDR target, the tone-map pass from there into
    /// `color_view` (of `color_format`), then the UI pass on top. Doesn't
    /// submit or present — that's the caller's job, since the offscreen
    /// path needs to append a copy-to-buffer step to the same encoder
    /// before submitting, while the windowed path just submits and
    /// presents. Each step's CPU time goes into `cpu`, measured from
    /// `since` (ADR-0075), and the passes are timed on the GPU when the
    /// context's timer is running (`GpuTimer::begin_frame`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        scene: &mut ExtractedScene,
        color_view: &wgpu::TextureView,
        color_format: wgpu::TextureFormat,
        width: u32,
        height: u32,
        assets_dir: &Path,
        (cpu, since): (&mut CpuTimes, &mut Instant),
    ) -> Result<(), RenderError> {
        // The drawables `extract_scene` synced (ADR-0058), out of `self`
        // while the frame draws from them, and back whatever happens.
        let mut cache = std::mem::take(&mut self.drawable_cache);
        let result = self.draw_with(
            encoder,
            &mut cache,
            scene,
            color_view,
            color_format,
            (width, height),
            assets_dir,
            (cpu, since),
        );
        self.drawable_cache = cache;
        result
    }

    /// `draw`, with the drawables out of `self`: each subsystem's step in
    /// turn, each borrowing only the parts of the context it needs.
    #[allow(clippy::too_many_arguments)]
    fn draw_with(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        cache: &mut DrawableCache,
        scene: &mut ExtractedScene,
        color_view: &wgpu::TextureView,
        color_format: wgpu::TextureFormat,
        (width, height): (u32, u32),
        assets_dir: &Path,
        (cpu, since): (&mut CpuTimes, &mut Instant),
    ) -> Result<(), RenderError> {
        let active_pip = scene.optic_pip.clone().filter(|_| self.optic_pip);
        if let Some(pip) = &active_pip {
            let max = self.core.device.limits().max_texture_dimension_2d;
            if pip.resolution > max {
                return Err(RenderError::InvalidOptic {
                    entity: format!("{:?}", pip.entity),
                    reason: format!(
                        "resolution {} exceeds this GPU's maximum texture dimension ({max})",
                        pip.resolution
                    ),
                });
            }
        }
        let lights = &scene.lights;
        let msaa = scene.msaa;
        let main_pass = MainPass {
            samples: msaa,
            haze: lights.haze.is_some(),
            ambient_occlusion: scene.ambient_occlusion.is_some(),
            clustered: self.clustering && super::clusters::wanted(&lights.list, &scene.decals),
            decals: !scene.decals.is_empty(),
        };
        // Wind (ADR-0082): the frame's, from the sim's time.
        let wind = scene.wind.is_some();
        let wind_frame = scene
            .wind
            .as_ref()
            .map(|w| wind_frame(w, self.sim_time))
            .unwrap_or_default();
        check_msaa_supported(msaa, &self.msaa_supported)?;
        let asset_store = engine_assets::AssetStore::new(assets_dir);
        let (drawables, terrain_chunks, scatter_cells) = cache.things();
        self.stats = RenderStats {
            drawables,
            terrain_chunks,
            scatter_cells,
            ..RenderStats::default()
        };
        self.apart_stats = Default::default();
        // Light probes first (ADR-0054): a capture renders with this
        // context's shadow maps and lighting buffers, which the frame
        // below then rewrites.
        cpu.prepare += lap(since);
        if !scene.probes.is_empty() {
            self.ensure_probes(&scene.probes, cache, lights, &asset_store)?;
        }
        cpu.probes = lap(since);
        let device = &self.core.device;
        let queue = &self.core.queue;

        // The pipelines, targets and sky this frame draws with.
        let main_pipelines = self.pipelines.main_pipelines_for_drawables(
            device,
            &mut self.terrain,
            main_pass,
            wind,
            cache,
        );
        let ui_pipeline = self.ui.pipeline_for(device, color_format);
        let tonemap_pipeline = self.post.tonemap_pipeline_for(device, color_format);
        let sky_bind_group = self
            .sky
            .prepare(device, queue, scene.sky.as_ref(), &asset_store)?;

        // Shadow passes (Phase 5, ADR-0051, ADR-0052) — recorded first, so
        // the main pass below can sample them. Every view draws only the
        // casters whose bounds reach its frustum.
        let shadow_targets = self
            .shadows
            .frame_targets(device, queue, lights, &mut self.lighting);
        // Every mesh draw of the frame (ADR-0055), from what the cache kept
        // (ADR-0058): each new or changed drawable prepared, the tables
        // rebuilt only if the drawables changed, the main view's batches
        // (culled to the camera's frustum) and each shadow view's (culled
        // to its own) replayed when their view and the tables are what they
        // were, all in one set of draw buffers.
        self.assets.prepare_cached(
            device,
            queue,
            &self.shared,
            &mut self.terrain,
            cache,
            &asset_store,
        )?;
        frame_tables(
            cache,
            (main_pass, wind),
            &main_pipelines,
            &self.pipelines,
            self.shared.draw_stride,
        );
        // What's drawn over the opaque scene (ADR-0107), which decides what
        // the targets are read by.
        let see_through = SeeThroughList::of(cache, scene, false);
        self.post.prepare_targets(
            device,
            (width, height),
            msaa,
            main_pass.ambient_occlusion,
            see_through.as_ref().map(|list| list.reads),
        );
        cpu.prepare += lap(since);
        // Each shadow view's wind, its time stepped by its distance.
        let shadow_winds: Vec<WindFrame> = match &scene.wind {
            Some(w) => shadow_targets
                .iter()
                .map(|(_, _, _, layer)| {
                    self::wind_frame(w, shadow_wind_time(self.sim_time, *layer))
                })
                .collect(),
            None => Vec::new(),
        };
        // Every view's draws: culled on the GPU (ADR-0085), or on the CPU
        // into batches (ADR-0055, ADR-0058) when it can't or a frame is too
        // large for its buffers' bindings. Switching forgets what the
        // shadow layers hold, which each records its own way.
        let gpu = match self.cull.as_mut().filter(|_| self.gpu_culling) {
            Some(gpu_cull) => gpu_views(
                gpu_cull,
                &main_pipelines,
                &self.shadows,
                (device, queue),
                (cache, scene),
                (wind_frame, &shadow_winds),
                &shadow_targets,
                active_pip.as_ref(),
            ),
            None => None,
        };
        if self.culled_on_gpu != Some(gpu.is_some()) {
            if self.culled_on_gpu.is_some() {
                cache.views.clear();
                self.shadows.forget_layers();
            }
            self.culled_on_gpu = Some(gpu.is_some());
        }
        let mut mesh_views = match gpu {
            Some(views) => {
                let gpu_cull = self.cull.as_mut().expect("culling on the GPU");
                let bind_group = DrawBuffers::upload_with_visible(
                    &mut self.main_draws,
                    device,
                    queue,
                    &self.shared.draw_layout,
                    &views.frame,
                    Some(&gpu_cull.visible.buffer),
                );
                MeshViews::Gpu(views, bind_group)
            }
            None => {
                if let Some(gpu_cull) = self.cull.as_mut() {
                    gpu_cull.forget_stats();
                }
                let views = view_batches(
                    cache,
                    scene,
                    (wind_frame, &shadow_winds),
                    &shadow_targets,
                    active_pip.as_ref(),
                    &mut self.stats,
                );
                let bind_group = DrawBuffers::upload(
                    &mut self.main_draws,
                    device,
                    queue,
                    &self.shared.draw_layout,
                    &views.frame,
                );
                // A shadow layer that already holds this view's depth of
                // these casters isn't drawn again; the rest are, and what
                // they hold is recorded once the frame is encoded.
                let (shadow_views, drawn_layers) =
                    self.shadows.views_to_draw(&shadow_targets, views.shadow);
                MeshViews::Cpu {
                    main_view: views.main_view,
                    main_batches: views.main_batches,
                    optic: views.optic,
                    shadow_views,
                    drawn_layers,
                    bind_group,
                }
            }
        };
        let tables = cache.tables.as_ref().expect("built by frame_tables");
        cpu.cull = lap(since);
        let timer = &self.timer;
        match &mut mesh_views {
            MeshViews::Gpu(views, bind_group) => {
                let gpu_cull = self.cull.as_mut().expect("culling on the GPU");
                gpu_cull.encode(device, encoder, timer.compute_pass(Mark::Cull));
                let drawn = encode_gpu_shadow_passes(
                    encoder,
                    bind_group,
                    &tables.shadow_keys,
                    gpu_cull,
                    &views.shadow,
                    |i| timer.pass(Mark::Shadow(i)),
                );
                self.shadows.passes_drawn = drawn;
            }
            MeshViews::Cpu {
                shadow_views,
                bind_group,
                ..
            } => encode_shadow_passes(
                encoder,
                bind_group,
                &tables.shadow_keys,
                shadow_views,
                |i| timer.pass(Mark::Shadow(i)),
            ),
        }
        cpu.shadow = lap(since);

        // The environment's lighting (ADR-0031). The crossfade's second
        // map is prefiltered as soon as it appears, even at blend 0, so
        // ramping the blend later never stalls a frame.
        self.ibl
            .ensure(queue, &scene.ibl_source, false, &asset_store)?;
        if let Some(source_b) = &scene.ibl_source_b {
            self.ibl.ensure(queue, source_b, true, &asset_store)?;
        }
        let mut uniforms = self
            .ibl
            .lighting_uniforms(&scene.lights, scene.probes.len());
        // The lights and decals each part of the view sees (ADR-0109).
        self.lighting.write_clusters(
            (device, queue),
            &scene.cluster_view,
            (width, height),
            (&scene.lights.list, &scene.decals),
            main_pass.clustered,
            &mut uniforms,
        );
        self.lighting.write(queue, &uniforms, &scene.lights.list);
        if main_pass.clustered {
            self.lighting.encode_clusters(device, encoder, &self.timer);
        }

        let particle_draws = self.particles.prepare(
            device,
            queue,
            &self.shared.white_view,
            &scene.particles,
            scene.view_proj,
            &uniforms,
            &asset_store,
        )?;

        let ribbon_group = (!scene.ribbons.is_empty()).then(|| {
            self.particles.prepare_plain(
                device,
                queue,
                &self.shared.white_view,
                &scene.particles,
                scene.view_proj,
                &uniforms,
            )
        });

        self.fires.advance(
            (device, queue),
            encoder,
            scene,
            self.sim_time,
            &self.lighting.light_list_buffer,
            &self.timer,
        );

        if scene.fires.is_empty() && !scene.asleep_fires.is_empty() {
            let held = scene.view_models.is_some()
                && (!tables.view_models.is_empty() || !scene.optics.is_empty());
            self.see_through.warm(
                device,
                &self.shared,
                &self.particles.bind_group_layout,
                &mut self.fires,
                (main_pass, held),
            );
        }

        if see_through.is_some() {
            let live = self.rivers.advance(
                (device, queue),
                encoder,
                scene,
                self.sim_time,
                self.core.adapter.get_info().device_type == wgpu::DeviceType::Cpu,
                &mut self.terrain.geometries,
                &asset_store,
                &self.timer,
            )?;
            let (river, foot) = live.unzip();
            self.see_through.river = river;
            self.see_through.foot = foot.flatten();
            self.see_through.boxes =
                self.liquids
                    .advance((device, queue), encoder, scene, self.sim_time, &self.timer);
        }

        // A see-through pass draws every particle, in order with its
        // surfaces; otherwise the main pass does.
        let (particle_draws, see_through) = match see_through {
            None => (particle_draws, None),
            Some(list) => {
                let groups = particle_draws.into_iter().flat_map(|(_, draws)| draws);
                let (draws, stats) = self.see_through.prepare(
                    (device, queue),
                    &self.shared,
                    (
                        &self.particles.bind_group_layout,
                        groups.map(|(group, _)| group).collect(),
                        ribbon_group,
                    ),
                    cache,
                    (scene, main_pass, wind_frame),
                    self.post.targets(),
                    lights_group(
                        device,
                        &self.lighting,
                        &self.shadows,
                        &self.ibl,
                        &self.probes,
                    ),
                    (list, &mut self.fires),
                    false,
                );
                self.apart_stats.add(&stats);
                self.stats.main.add(&stats);
                (None, Some(draws))
            }
        };

        // Active Picture-in-Picture magnified scope pass: draws into a cached
        // square HDR target before the view-model pass, reusing main shadows,
        // IBL, and light probes, with 0 ms cost when no PiP optic is active.
        if let Some(pip) = &active_pip {
            let pip_pass = MainPass {
                samples: pip.msaa,
                haze: main_pass.haze,
                ambient_occlusion: false,
                clustered: false,
                decals: main_pass.decals,
            };
            let pip_pipelines = self.pipelines.main_pipelines_for_drawables(
                device,
                &mut self.terrain,
                pip_pass,
                wind,
                cache,
            );
            let pip_remap = remap_pipelines(&main_pipelines, &pip_pipelines);
            let pip_sky =
                self.sky
                    .prepare_secondary(device, queue, pip.sky.as_ref(), &asset_store)?;

            let saved = scene.swap_optic_camera(pip);
            let pip_st_list = SeeThroughList::of(cache, scene, true);
            self.optics.prepare_targets(
                device,
                pip.resolution,
                pip.msaa,
                pip_st_list.as_ref().map(|l| l.reads),
            );
            let pip_particles = self.optic_particles.prepare(
                device,
                queue,
                &self.shared.white_view,
                &scene.particles,
                pip.view_proj,
                &uniforms,
                &asset_store,
            )?;
            let pip_ribbons = (!scene.ribbons.is_empty()).then(|| {
                self.optic_particles.prepare_plain(
                    device,
                    queue,
                    &self.shared.white_view,
                    &scene.particles,
                    pip.view_proj,
                    &uniforms,
                )
            });
            let (pip_particles, pip_see_through) = match pip_st_list {
                None => (pip_particles, None),
                Some(list) => {
                    let groups = pip_particles.into_iter().flat_map(|(_, draws)| draws);
                    let (draws, _) = self.optic_see_through.prepare(
                        (device, queue),
                        &self.shared,
                        (
                            &self.optic_particles.bind_group_layout,
                            groups.map(|(group, _)| group).collect(),
                            pip_ribbons,
                        ),
                        cache,
                        (scene, pip_pass, wind_frame),
                        self.optics.targets(),
                        lights_group(
                            device,
                            &self.lighting,
                            &self.shadows,
                            &self.ibl,
                            &self.probes,
                        ),
                        (list, &mut self.fires),
                        true,
                    );
                    (None, Some(draws))
                }
            };
            scene.restore_optic_camera(saved);

            let pip_lights =
                self.lighting
                    .bind_group(device, &self.shadows, &self.ibl, &self.probes);
            let pip_meshes = match &mesh_views {
                MeshViews::Gpu(views, bind_group) => {
                    let gpu_cull = self.cull.as_ref().expect("culling on the GPU");
                    let optic = views.optic.as_ref().expect("prepared for active_pip");
                    MainPassDraws {
                        list: MeshList::Indirect {
                            classes: gpu_cull.classes().0,
                            groups: &optic.groups,
                            args: &gpu_cull.args.buffer,
                            first: optic.first,
                        },
                        keys: &tables.main_keys,
                        draws: bind_group,
                        view: optic.view,
                        lights: pip_lights,
                        depth_prepass: false,
                    }
                }
                MeshViews::Cpu {
                    optic, bind_group, ..
                } => {
                    let (view, batches) = optic.as_ref().expect("prepared for active_pip");
                    MainPassDraws {
                        list: MeshList::Batches(batches),
                        keys: &tables.main_keys,
                        draws: bind_group,
                        view: *view,
                        lights: pip_lights,
                        depth_prepass: false,
                    }
                }
            };
            encode_optic_pass(
                encoder,
                self.optics.targets(),
                &pip_meshes,
                &pip_pipelines,
                &pip_remap,
                pip_sky.as_ref(),
                pip_particles.as_ref(),
                pip_see_through.is_some(),
                &self.timer,
            );
            if let Some(draws) = &pip_see_through {
                self.optic_see_through.encode(
                    encoder,
                    self.optics.targets(),
                    draws,
                    false,
                    Mark::Optic,
                    &self.timer,
                );
            }
        }

        let optic_draws = self.optics.prepare_draws(
            (device, queue),
            &self.shared.white_view,
            cache,
            scene,
            active_pip.as_ref(),
            self.optic_pip,
            &asset_store,
        )?;
        let view_models = ViewModelDraws::prepare(
            (device, queue),
            &self.shared,
            &mut self.pipelines,
            &mut self.view_model_draws,
            cache,
            (scene, main_pass),
            optic_draws,
        );
        if let Some(draws) = &view_models {
            self.apart_stats.add(&draws.stats());
            self.stats.main.add(&draws.stats());
        }

        let lights_bind_group =
            self.lighting
                .bind_group(device, &self.shadows, &self.ibl, &self.probes);
        cpu.upload = lap(since);
        let meshes = match &mesh_views {
            MeshViews::Gpu(views, bind_group) => {
                let gpu_cull = self.cull.as_ref().expect("culling on the GPU");
                MainPassDraws {
                    list: MeshList::Indirect {
                        classes: gpu_cull.classes().0,
                        groups: &views.main_groups,
                        args: &gpu_cull.args.buffer,
                        first: views.main_first,
                    },
                    keys: &tables.main_keys,
                    draws: bind_group,
                    view: views.main_view,
                    lights: lights_bind_group,
                    depth_prepass: self.depth_prepass,
                }
            }
            MeshViews::Cpu {
                main_view,
                main_batches,
                bind_group,
                ..
            } => MainPassDraws {
                list: MeshList::Batches(main_batches),
                keys: &tables.main_keys,
                draws: bind_group,
                view: *main_view,
                lights: lights_bind_group,
                depth_prepass: self.depth_prepass,
            },
        };
        encode_main_pass(
            encoder,
            self.post.targets(),
            &meshes,
            &main_pipelines,
            sky_bind_group.as_ref(),
            particle_draws.as_ref(),
            see_through.is_some() || view_models.is_some(),
            &self.timer,
        );
        cpu.main = lap(since);

        // The environment's light darkened where surfaces hide the sky
        // from each other (ADR-0105), before anything reads the frame.
        if let Some(settings) = &scene.ambient_occlusion {
            self.post.encode_ambient_occlusion(
                queue,
                encoder,
                settings,
                see_through.is_some() || view_models.is_some(),
                &self.timer,
            );
        }
        cpu.post = lap(since);

        // See-through surfaces and particles over what's now the finished
        // opaque scene (ADR-0107).
        if let Some(draws) = &see_through {
            let drawn_over = view_models.is_some();
            self.see_through.encode(
                encoder,
                self.post.targets(),
                draws,
                drawn_over,
                Mark::SeeThrough,
                &self.timer,
            );
        }
        // View models over the whole world, with a depth of their own
        // (ADR-0122).
        if let Some(draws) = &view_models {
            let over = see_through.as_ref().filter(|s| s.has_foreground());
            draws.encode(
                encoder,
                self.post.targets(),
                lights_bind_group,
                over.is_some(),
                &self.timer,
            );
            // What burns at a held gun's muzzle, over the gun.
            if let Some(over) = over {
                self.see_through
                    .encode_foreground(encoder, self.post.targets(), over, &self.timer);
            }
        }
        cpu.main += lap(since);

        // Bloom (ADR-0038) and the tone map, into `color_view`.
        self.post.encode(
            queue,
            encoder,
            color_view,
            color_format,
            &tonemap_pipeline,
            scene.tonemap,
            &self.timer,
        );
        cpu.post += lap(since);

        // UI pass: drawn onto the tone-mapped output, so text colors land
        // exactly as authored (rendering design doc, step 7).
        self.ui.encode(
            device,
            queue,
            &self.shared.texture_layout,
            encoder,
            color_view,
            &ui_pipeline,
            (&scene.quads, &scene.texts),
            (width, height),
            &asset_store,
            &self.timer,
        )?;

        // Drop what entities no longer drawn held: their joint buffers
        // (every other per-draw value is in the frame's draw buffers,
        // ADR-0055), and the terrains no longer drawn (ADR-0070).
        // Only after a sync that could have dropped one (ADR-0077): an
        // animated skinned mesh, rebuilt every frame, keeps its buffer.
        let kept = cache.changed.rebuilt.as_ref().is_some_and(|rebuilt| {
            rebuilt
                .iter()
                .all(|&(i, _)| live_skinned(&cache.drawables[i as usize]))
        });
        if !kept {
            self.assets.forget_unused_joints(&cache.drawables);
            let terrains: Vec<_> = cache
                .spans
                .iter()
                .filter_map(|s| cache.drawables.get(s.first as usize)?.terrain.as_ref())
                .collect();
            self.terrain.forget_unused(&terrains);
        }

        // The frame is encoded: the layers it draws hold its views' depth.
        match mesh_views {
            MeshViews::Cpu { drawn_layers, .. } => self.shadows.remember(drawn_layers),
            MeshViews::Gpu(views, _) => {
                for v in views.shadow {
                    if v.mode != LayerMode::Keep {
                        self.shadows.remember_gpu(v.layer, (v.base, v.wind, v.cull));
                    }
                }
            }
        }
        self.shadow_targets = shadow_targets.len();
        cpu.ui = lap(since);
        Ok(())
    }
}

/// One frame's mesh views (ADR-0055): their draw buffers' contents, the
/// main view's entry and batches, and each shadow view's draws with its
/// casters' stamps (`shadow_view_batches`).
struct ViewBatches {
    frame: FrameDraws,
    main_view: u32,
    main_batches: Vec<Batch>,
    optic: Option<(u32, Vec<Batch>)>,
    shadow: Vec<(ShadowViewDraws, Vec<u64>)>,
}

/// Culls and batches the camera's view and each of `shadow_targets` from
/// `cache`'s tables (`frame_tables`), replaying each view's memo when it
/// still holds (ADR-0058), and counts what they draw into `stats`.
fn view_batches(
    cache: &mut DrawableCache,
    scene: &ExtractedScene,
    (wind, shadow_winds): (WindFrame, &[WindFrame]),
    shadow_targets: &[ShadowTarget],
    active_pip: Option<&ExtractedOpticPip>,
    stats: &mut RenderStats,
) -> ViewBatches {
    let (view_proj, camera_pos) = (scene.view_proj, scene.camera_pos);
    let DrawableCache {
        tables,
        views: memos,
        stamps,
        structure,
        list,
        ..
    } = cache;
    let tables: &FrameTables = tables.as_ref().expect("built by frame_tables");
    let mut frame = tables.template.clone();
    let main_view = frame.view(ViewUniform {
        view_proj: view_proj.to_cols_array_2d(),
        camera_pos: [camera_pos.x, camera_pos.y, camera_pos.z, scene.msaa as f32],
        wind,
    });
    // Levels of detail (ADR-0068) are chosen from the camera: the
    // camera's view crossfades them, the shadow views switch outright
    // at the same sizes, so a shadow is cast by the level drawn.
    let main_eye = LodEye {
        points: vec![camera_pos],
        scale: scene.lod_scale,
        fade: true,
        limit: f32::INFINITY,
    };
    let shadow_eye = LodEye {
        fade: false,
        ..main_eye.clone()
    };
    let main_select = |i: usize| {
        tables.main_class[i]?;
        lod_select(&tables.lod[i], &main_eye)
    };
    let main_class = |i: usize, faded: bool| match faded {
        true => tables.fade_class[i].expect("a faded drawable has levels"),
        false => tables.main_class[i].expect("selected only when drawn"),
    };
    let main_input = CullInput {
        cache_structure: *structure,
        cache_list: *list,
        stamps,
        tables,
        select: &main_select,
        class: &main_class,
        class_count: tables.main_keys.len(),
        eye: &main_eye,
    };
    let shadow_select = |i: usize| {
        tables.shadow_class[i]?;
        lod_select(&tables.lod[i], &shadow_eye)
    };
    let shadow_class = |i: usize, _| tables.shadow_class[i].expect("selected only when cast");
    let shadow_input = CullInput {
        select: &shadow_select,
        class: &shadow_class,
        class_count: tables.shadow_keys.len(),
        eye: &shadow_eye,
        ..main_input
    };
    let planes = frustum_planes(view_proj);
    let (main_batches, main_memo) = ViewMemo::batches(
        memos,
        ViewSlot::Main,
        ViewKey::new(view_proj, None).with_lod(tables.has_lod.then_some(&main_eye)),
        &main_input,
        |b| b.in_frustum(&planes),
        &mut frame,
    );
    // Hidden drawables (ADR-0060) aren't candidates, so aren't culled;
    // an entity is one candidate whatever its levels.
    let shown = candidates(&tables.main_class, &tables.level);
    let count = count_view(&main_memo.seen, &tables.level, &tables.span, &tables.owners);
    stats.main.add_view(&main_batches, shown, count);
    // The sun's casters, each cascade's culled to what the camera sees of
    // its shadow (ADR-0076).
    let receivers = match scene.lights.uniforms.shadow_caster_index >= 0 {
        true => cascade_receivers(view_proj, &scene.lights.uniforms).to_vec(),
        false => Vec::new(),
    };
    let shadow = shadow_view_batches(
        &ShadowCasters {
            bounds: &tables.bounds,
            classes: &tables.shadow_class,
            class_count: tables.shadow_keys.len(),
            lod: &tables.lod,
            level: &tables.level,
            span: &tables.span,
            owners: &tables.owners,
            has_lod: tables.has_lod,
            eye: &shadow_eye,
            receivers: &receivers,
            winds: shadow_winds,
        },
        shadow_targets,
        &mut frame,
        &mut stats.shadow,
        Some((memos, &shadow_input)),
    );
    // A layer that draws a swaying caster holds its moment's bend
    // (ADR-0082): it's drawn again when the wind or its time moves.
    let mut shadow = shadow;
    for (((_, _, batches, _), stamps), wind) in shadow.iter_mut().zip(shadow_winds) {
        if batches.iter().any(|b| tables.shadow_sway[b.class as usize]) {
            let words: &[u32] = bytemuck::cast_slice(std::slice::from_ref(wind));
            stamps.extend(words.iter().map(|&w| u64::from(w)));
        }
    }
    let optic = active_pip.map(|pip| {
        let pip_view = frame.view(ViewUniform {
            view_proj: pip.view_proj.to_cols_array_2d(),
            camera_pos: [
                pip.camera_pos.x,
                pip.camera_pos.y,
                pip.camera_pos.z,
                pip.msaa as f32,
            ],
            wind,
        });
        let pip_eye = LodEye {
            points: vec![pip.camera_pos],
            scale: pip.lod_scale,
            fade: true,
            limit: f32::INFINITY,
        };
        let pip_select = |i: usize| {
            tables.main_class[i]?;
            lod_select(&tables.lod[i], &pip_eye)
        };
        let pip_input = CullInput {
            select: &pip_select,
            eye: &pip_eye,
            ..main_input
        };
        let pip_planes = frustum_planes(pip.view_proj);
        let (pip_batches, _) = ViewMemo::batches(
            memos,
            ViewSlot::Optic,
            ViewKey::new(pip.view_proj, None).with_lod(tables.has_lod.then_some(&pip_eye)),
            &pip_input,
            |b| b.in_frustum(&pip_planes),
            &mut frame,
        );
        (pip_view, pip_batches)
    });
    ViewBatches {
        frame,
        main_view,
        main_batches,
        optic,
        shadow,
    }
}

/// The main view's mesh draws: batches culled on the CPU
/// (`draw_mesh_batches`), or every class drawn indirectly from what the
/// GPU culled (`draw_mesh_indirect`, ADR-0085).
struct MainPassDraws<'a> {
    list: MeshList<'a>,
    keys: &'a [DrawKey],
    draws: &'a wgpu::BindGroup,
    view: u32,
    lights: &'a wgpu::BindGroup,
    /// Whether the cutouts and crossfades are drawn depth first (ADR-0085).
    depth_prepass: bool,
}

/// A view's mesh draws.
pub(super) enum MeshList<'a> {
    Batches(&'a [Batch]),
    /// Each of `classes` drawn by its indirect draw in `args`, the view's
    /// first at `first`.
    Indirect {
        classes: &'a [u32],
        groups: &'a [u32],
        args: &'a wgpu::Buffer,
        first: u32,
    },
}

/// A frame's mesh views, culled on the CPU or on the GPU.
enum MeshViews {
    Cpu {
        main_view: u32,
        main_batches: Vec<Batch>,
        optic: Option<(u32, Vec<Batch>)>,
        shadow_views: Vec<ShadowViewDraws>,
        drawn_layers: Vec<(ShadowLayer, super::shadows::ShadowLayerKey)>,
        bind_group: wgpu::BindGroup,
    },
    Gpu(GpuViews, wgpu::BindGroup),
}

/// The PiP optic view culled on the GPU.
struct GpuOpticView {
    view: u32,
    first: u32,
    groups: Vec<u32>,
}

/// A frame's views culled on the GPU (ADR-0085): its draw buffers'
/// contents (no visible list: the GPU writes it), the main view's entry
/// and first indirect draw, and each shadow view's.
struct GpuViews {
    frame: FrameDraws,
    main_view: u32,
    main_first: u32,
    /// The main view's groups that may draw anything (`groups_to_draw`).
    main_groups: Vec<u32>,
    optic: Option<GpuOpticView>,
    shadow: Vec<GpuShadowView>,
}

/// A shadow view culled on the GPU: its target, view entry, first
/// indirect draw and index among the frame's targets (and its culling
/// views'), its layer and how it's drawn, and what it's drawn for.
pub(super) struct GpuShadowView {
    pub(super) target: wgpu::TextureView,
    pub(super) view: u32,
    pub(super) first: u32,
    pub(super) index: usize,
    pub(super) layer: ShadowLayer,
    pub(super) mode: LayerMode,
    base: Vec<u32>,
    wind: Vec<u32>,
    cull: Vec<u32>,
    /// Its groups that may draw anything.
    groups: Vec<u32>,
}

/// The camera's view and each of `shadow_targets` laid out for the GPU's
/// culling (ADR-0085), from `cache`'s tables: each view's entry in the
/// draw buffers, and each shadow view's mode: drawn when its view, a
/// caster it may hold or the wind it bends in changed, kept when nothing
/// its culling reads did, and otherwise left to the GPU.
#[allow(clippy::too_many_arguments)]
fn gpu_views(
    gpu_cull: &mut GpuCull,
    main_pipelines: &MainPipelines,
    shadows: &super::shadows::ShadowResources,
    (device, queue): (&wgpu::Device, &super::GpuQueue),
    (cache, scene): (&DrawableCache, &ExtractedScene),
    (wind, shadow_winds): (WindFrame, &[WindFrame]),
    shadow_targets: &[ShadowTarget],
    active_pip: Option<&ExtractedOpticPip>,
) -> Option<GpuViews> {
    let tables = cache.tables.as_ref().expect("built by frame_tables");
    let fits = gpu_cull.prepare(device, queue, tables, |key| {
        match main_pipelines.section(&key.pipeline) {
            Section::Terrain => 1,
            Section::Impostors => 2,
            _ => 0,
        }
    });
    if !fits {
        return None;
    }
    gpu_cull.watch.update(
        &cache.stamps,
        cache.structure,
        cache.list,
        (&tables.bounds, &tables.shadow_class),
    );
    let (view_proj, camera_pos) = (scene.view_proj, scene.camera_pos);
    let mut frame = tables.template.clone();
    let main_view = frame.view(ViewUniform {
        view_proj: view_proj.to_cols_array_2d(),
        camera_pos: [camera_pos.x, camera_pos.y, camera_pos.z, scene.msaa as f32],
        wind,
    });
    let main_eye = LodEye {
        points: vec![camera_pos],
        scale: scene.lod_scale,
        fade: true,
        limit: f32::INFINITY,
    };
    let shadow_eye = LodEye {
        fade: false,
        ..main_eye.clone()
    };
    let receivers = match scene.lights.uniforms.shadow_caster_index >= 0 {
        true => cascade_receivers(view_proj, &scene.lights.uniforms).to_vec(),
        false => Vec::new(),
    };
    let eyes: Vec<LodEye> = shadow_targets
        .iter()
        .map(|(_, view_proj, _, layer)| match layer {
            ShadowLayer::Cascade(_) => cascade_eye(&shadow_eye, *view_proj),
            ShadowLayer::Local(_) => shadow_eye.clone(),
        })
        .collect();
    let mut shadow = Vec::with_capacity(shadow_targets.len());
    let mut specs = vec![ViewSpec {
        view_proj,
        eye: &main_eye,
        cone: None,
        receivers: None,
        shadow: None,
    }];
    for (k, ((target, view_proj, cone, layer), eye)) in shadow_targets.iter().zip(&eyes).enumerate()
    {
        let shadow_wind = shadow_winds.get(k).copied();
        let view = frame.view(ViewUniform {
            view_proj: view_proj.to_cols_array_2d(),
            camera_pos: [0.0; 4],
            wind: shadow_wind.unwrap_or_default(),
        });
        let region = match layer {
            ShadowLayer::Cascade(c) => receivers.get(*c),
            ShadowLayer::Local(_) => None,
        };
        let volume = LayerVolume {
            planes: frustum_planes(*view_proj),
            cone: cone.as_ref(),
            receivers: region,
        };
        // What decides it must be drawn: its view and its casters' dirt,
        // and the wind, when it may hold a swaying caster (ADR-0082),
        // which is found only when nothing else decides.
        let key = ViewKey::new(*view_proj, cone.map(|c| c.words()));
        let mut base: Vec<u32> = key.view_proj.to_vec();
        base.extend(key.cone.into_iter().flatten());
        let view_words = base.len();
        let dirt = gpu_cull.watch.dirt(*layer, &volume);
        base.extend([dirt as u32, (dirt >> 32) as u32]);
        let wind: Vec<u32> = shadow_wind
            .map(|w| bytemuck::cast_slice(std::slice::from_ref(&w)).to_vec())
            .unwrap_or_default();
        // What its culling reads besides: where its levels are chosen
        // from, and a cascade's receivers.
        let mut cull: Vec<u32> = match tables.has_lod {
            true => eye.words(),
            false => Vec::new(),
        };
        cull.extend(region.map(|r| r.words()).into_iter().flatten());
        let watch = &mut gpu_cull.watch;
        let mode = shadows.gpu_layer_mode(*layer, (&base, &wind, &cull), || {
            watch.may_sway(*layer, &base[..view_words], &volume, tables)
        });
        specs.push(ViewSpec {
            view_proj: *view_proj,
            eye,
            cone: *cone,
            receivers: region,
            shadow: Some((*layer, mode)),
        });
        shadow.push(GpuShadowView {
            target: target.clone(),
            view,
            first: 0,
            index: k,
            layer: *layer,
            mode,
            base,
            wind,
            cull,
            groups: Vec::new(),
        });
    }
    // Optional PiP optic view appended after shadow views so shadow indices
    // (1..=shadow.len()) and clear_args offsets remain untouched.
    let pip_eye = active_pip.map(|pip| LodEye {
        points: vec![pip.camera_pos],
        scale: pip.lod_scale,
        fade: true,
        limit: f32::INFINITY,
    });
    let pip_view = active_pip.map(|pip| {
        frame.view(ViewUniform {
            view_proj: pip.view_proj.to_cols_array_2d(),
            camera_pos: [
                pip.camera_pos.x,
                pip.camera_pos.y,
                pip.camera_pos.z,
                pip.msaa as f32,
            ],
            wind,
        })
    });
    if let (Some(pip), Some(eye)) = (active_pip, pip_eye.as_ref()) {
        specs.push(ViewSpec {
            view_proj: pip.view_proj,
            eye,
            cone: None,
            receivers: None,
            shadow: None,
        });
    }
    // The classes each view may draw (a kept shadow view draws none).
    let main_groups = gpu_cull.groups_to_draw(&specs[0]);
    let shadow_end = 1 + shadow.len();
    for (v, spec) in shadow.iter_mut().zip(&specs[1..shadow_end]) {
        if v.mode != LayerMode::Keep {
            v.groups = gpu_cull.groups_to_draw(spec);
        }
    }
    let optic_groups = active_pip.map(|_| gpu_cull.groups_to_draw(&specs[shadow_end]));
    let firsts = gpu_cull.prepare_views(device, queue, &specs)?;
    for (v, first) in shadow.iter_mut().zip(&firsts[1..shadow_end]) {
        v.first = *first;
    }
    let optic = match (pip_view, optic_groups) {
        (Some(view), Some(groups)) => Some(GpuOpticView {
            view,
            first: firsts[shadow_end],
            groups,
        }),
        _ => None,
    };
    Some(GpuViews {
        frame,
        main_view,
        main_first: firsts[0],
        main_groups,
        optic,
        shadow,
    })
}

/// Records the depth pass of each shadow view culled on the GPU that
/// isn't kept (ADR-0085): every shadow class drawn indirectly, a view the
/// GPU decides on loaded and cleared by the GPU's clearing draw when it
/// draws it. Returns how many passes it recorded.
fn encode_gpu_shadow_passes<'t>(
    encoder: &mut wgpu::CommandEncoder,
    bind_group: &wgpu::BindGroup,
    keys: &[DrawKey],
    gpu_cull: &GpuCull,
    views: &[GpuShadowView],
    timestamps: impl Fn(usize) -> Option<wgpu::RenderPassTimestampWrites<'t>>,
) -> u32 {
    let classes = gpu_cull.classes().1;
    let mut drawn = 0;
    for v in views.iter().filter(|v| v.mode != LayerMode::Keep) {
        drawn += 1;
        let load = v.mode == LayerMode::Maybe;
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("weft-shadow-pass"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &v.target,
                depth_ops: Some(wgpu::Operations {
                    load: match load {
                        true => wgpu::LoadOp::Load,
                        false => wgpu::LoadOp::Clear(1.0),
                    },
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: timestamps(v.index),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if load {
            // The culling view's clearing draw: the main view is view 0.
            pass.set_pipeline(&gpu_cull.clear);
            pass.draw_indirect(&gpu_cull.clear_args.buffer, (v.index as u64 + 1) * 16);
        }
        let mut state = PassState::default();
        for &g in &v.groups {
            let key = &keys[classes[g as usize] as usize];
            state.pipeline(&mut pass, &key.pipeline);
            state.bind(&mut pass, 0, bind_group, &[v.view, key.material]);
            match (&key.textures, &key.joints) {
                (Some(textures), Some(joints)) => {
                    state.bind(&mut pass, 1, textures, &[]);
                    state.bind(&mut pass, 2, joints, &[]);
                }
                (Some(textures), None) => state.bind(&mut pass, 1, textures, &[]),
                (None, Some(joints)) => state.bind(&mut pass, 1, joints, &[]),
                (None, None) => {}
            }
            state.buffers(&mut pass, key);
            pass.draw_indexed_indirect(&gpu_cull.args.buffer, u64::from(v.first + g) * 20);
        }
    }
    drawn
}

/// Records the main pass into `targets`: the meshes, then the sky
/// (ADR-0025) and the particles (ADR-0039), each when there are any. The
/// pass is timed by `timer`, and each run of draws of one `Section` from
/// its first draw (ADR-0075).
#[allow(clippy::too_many_arguments)]
fn encode_main_pass(
    encoder: &mut wgpu::CommandEncoder,
    targets: &FrameTargets,
    meshes: &MainPassDraws,
    pipelines: &MainPipelines,
    sky: Option<&wgpu::BindGroup>,
    particles: Option<&ParticleDraws>,
    drawn_over: bool,
    timer: &GpuTimer,
) {
    // With MSAA, draw into the multisampled target and resolve (average
    // each pixel's samples) into `hdr_view` at the end of the pass, before
    // tone mapping (ADR-0032). The samples themselves are read again only
    // by what's `drawn_over` them (ADR-0107), and otherwise aren't stored.
    let (view, resolve_target, store) = match &targets.msaa_view {
        Some(msaa_view) => (
            msaa_view,
            Some(&targets.hdr_view),
            match drawn_over {
                true => wgpu::StoreOp::Store,
                false => wgpu::StoreOp::Discard,
            },
        ),
        None => (&targets.hdr_view, None, wgpu::StoreOp::Store),
    };
    let background = wgpu::Color {
        r: 0.05,
        g: 0.05,
        b: 0.08,
        a: 1.0,
    };
    let clear = |color| wgpu::Operations {
        load: wgpu::LoadOp::Clear(color),
        store,
    };
    let mut attachments = vec![(view, resolve_target, clear(background))];
    // The part of it that is the environment's light (ADR-0105): none
    // where nothing is drawn.
    if let Some(indirect) = &targets.indirect {
        let (view, resolve_target) = indirect.attachment();
        attachments.push((view, resolve_target, clear(wgpu::Color::BLACK)));
    }
    let mut pass = color_pass(
        encoder,
        "weft-render-pass",
        &attachments,
        Some((&targets.depth_view, wgpu::StoreOp::Store)),
        timer.pass(Mark::Main),
    );

    let mut section = None;
    let mut before = |pass: &mut wgpu::RenderPass, key: &DrawKey| {
        let this = pipelines.section(&key.pipeline);
        if section != Some(this) {
            timer.section(pass, this);
            section = Some(this);
        }
    };
    let mut draw =
        |pass: &mut wgpu::RenderPass,
         pick: &dyn Fn(&wgpu::RenderPipeline) -> Option<wgpu::RenderPipeline>| {
            match meshes.list {
                MeshList::Batches(batches) => draw_mesh_batches(
                    pass,
                    batches,
                    meshes.keys,
                    meshes.draws,
                    meshes.view,
                    meshes.lights,
                    (pick, &mut before),
                ),
                MeshList::Indirect {
                    classes,
                    groups,
                    args,
                    first,
                } => draw_mesh_indirect(
                    pass,
                    (classes, groups, args, first),
                    meshes.keys,
                    meshes.draws,
                    meshes.view,
                    meshes.lights,
                    (pick, &mut before),
                ),
            }
        };
    // The depth prepass (ADR-0085): the cutouts' and crossfades' depth
    // first, so the main pass shades only the samples left in front of
    // them, in the meshes' section of its time.
    match meshes.depth_prepass {
        true => {
            draw(&mut pass, &|p| {
                pipelines.depth_first(p).map(|(depth, _)| depth.clone())
            });
            draw(&mut pass, &|p| {
                Some(
                    pipelines
                        .depth_first(p)
                        .map_or(p, |(_, equal)| equal)
                        .clone(),
                )
            });
        }
        false => draw(&mut pass, &|p| Some(p.clone())),
    }

    // Sky last, so the depth test rejects every pixel geometry already
    // covered (ADR-0025).
    if let Some(sky_bind_group) = sky {
        timer.section(&mut pass, Section::Sky);
        pass.set_pipeline(&pipelines.sky);
        pass.set_bind_group(0, sky_bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    // Particles after the sky (ADR-0039): the sky overwrites what's at the
    // far plane, and additive blending wants everything opaque already in
    // place. Into the multisampled target, so the depth test is per sample
    // like the meshes'.
    if let Some((instances, draws)) = particles {
        timer.section(&mut pass, Section::Particles);
        pass.set_pipeline(&pipelines.particles);
        pass.set_vertex_buffer(0, instances.slice(..));
        for (bind_group, range) in draws {
            pass.set_bind_group(0, bind_group, &[]);
            pass.draw(0..6, range.clone());
        }
    }
}

/// Records the Picture-in-Picture magnified scope pass into `targets`,
/// remapping main-pass pipelines to `pipelines` (no AO or screen-space clusters).
#[allow(clippy::too_many_arguments)]
fn encode_optic_pass(
    encoder: &mut wgpu::CommandEncoder,
    targets: &FrameTargets,
    meshes: &MainPassDraws,
    pipelines: &MainPipelines,
    remap: &super::pipelines::PipelineRemap,
    sky: Option<&wgpu::BindGroup>,
    particles: Option<&ParticleDraws>,
    drawn_over: bool,
    timer: &GpuTimer,
) {
    let (view, resolve_target, store) = match &targets.msaa_view {
        Some(msaa_view) => (
            msaa_view,
            Some(&targets.hdr_view),
            match drawn_over {
                true => wgpu::StoreOp::Store,
                false => wgpu::StoreOp::Discard,
            },
        ),
        None => (&targets.hdr_view, None, wgpu::StoreOp::Store),
    };
    let background = wgpu::Color {
        r: 0.05,
        g: 0.05,
        b: 0.08,
        a: 1.0,
    };
    let ops = wgpu::Operations {
        load: wgpu::LoadOp::Clear(background),
        store,
    };
    let mut pass = color_pass(
        encoder,
        "weft-optic-pip-pass",
        &[(view, resolve_target, ops)],
        Some((
            &targets.depth_view,
            match drawn_over {
                true => wgpu::StoreOp::Store,
                false => wgpu::StoreOp::Discard,
            },
        )),
        timer.pass(Mark::Optic),
    );
    let pick = |p: &wgpu::RenderPipeline| remap.get(p).cloned();
    let mut noop = |_: &mut wgpu::RenderPass, _: &DrawKey| {};
    match meshes.list {
        MeshList::Batches(batches) => draw_mesh_batches(
            &mut pass,
            batches,
            meshes.keys,
            meshes.draws,
            meshes.view,
            meshes.lights,
            (&pick, &mut noop),
        ),
        MeshList::Indirect {
            classes,
            groups,
            args,
            first,
        } => draw_mesh_indirect(
            &mut pass,
            (classes, groups, args, first),
            meshes.keys,
            meshes.draws,
            meshes.view,
            meshes.lights,
            (&pick, &mut noop),
        ),
    }
    if let Some(sky_bind_group) = sky {
        pass.set_pipeline(&pipelines.sky);
        pass.set_bind_group(0, sky_bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
    if let Some((instances, draws)) = particles {
        pass.set_pipeline(&pipelines.particles);
        pass.set_vertex_buffer(0, instances.slice(..));
        for (bind_group, range) in draws {
            pass.set_bind_group(0, bind_group, &[]);
            pass.draw(0..6, range.clone());
        }
    }
}

/// The frame's tables (ADR-0058) for `cache`'s drawables and the main
/// pipelines for `pipelines` (the main pass, and whether there's wind),
/// `main_pipelines`, with the shadow pipelines from
/// `pipeline_cache` and draw buffers `draw_stride` apart: kept while
/// neither changes, else rebuilt. A rebuild interns only the drawables
/// that changed (`DrawIds`), then numbers every material and class in
/// first-use order through plain arrays, exactly as `FrameDraws::material`
/// and `Classes::id` would. The views' memos key their batches on the
/// tables' id.
fn frame_tables(
    cache: &mut DrawableCache,
    pipelines: (MainPass, bool),
    main_pipelines: &MainPipelines,
    pipeline_cache: &PipelineCache,
    draw_stride: usize,
) {
    let key = (cache.list, pipelines);
    if cache.tables.as_ref().is_some_and(|t| t.key == key) {
        return;
    }
    if patch_tables(cache, pipelines, main_pipelines, pipeline_cache) {
        return;
    }
    if cache.interned.pipelines != pipelines || cache.interned.is_bloated(cache.drawables.len()) {
        cache.forget_ids(pipelines);
    }
    for i in 0..cache.drawables.len() {
        if cache.ids[i].is_none() {
            intern(cache, i, pipelines.1, main_pipelines, pipeline_cache);
        }
    }
    build_tables(cache, key, draw_stride);
}

/// Patches the frame's tables in place for the drawables the last sync
/// rebuilt (ADR-0077), when the tables are the ones that sync started from
/// and each rebuilt drawable keeps its interned material and classes (a
/// mover, or anything else whose draw is the same): only its model
/// matrix, bounds and band of screen sizes change, so every class and
/// material keeps its number, and the tables are what a rebuild would
/// make. Returns whether it did.
fn patch_tables(
    cache: &mut DrawableCache,
    pipelines: (MainPass, bool),
    main_pipelines: &MainPipelines,
    pipeline_cache: &PipelineCache,
) -> bool {
    let Some(rebuilt) = cache.changed.rebuilt.take() else {
        return false;
    };
    let patchable = cache.tables.as_ref().is_some_and(|t| {
        t.key == (cache.changed.since, pipelines) && cache.interned.pipelines == pipelines
    }) && !cache.interned.is_bloated(cache.drawables.len());
    // A scatter cell's instances are laid out after every drawable's own
    // model (ADR-0078): rebuilt, they may not fit where they were.
    let mut same = patchable
        && rebuilt
            .iter()
            .all(|&(i, _)| cache.drawables[i as usize].cluster.is_none());
    if same {
        for &(i, old) in &rebuilt {
            let ids = intern(
                cache,
                i as usize,
                pipelines.1,
                main_pipelines,
                pipeline_cache,
            );
            same &= old.is_some_and(|old| old == ids);
            // Neither is in a class, so hiding or showing one changes only
            // whether it's listed.
            let d = &cache.drawables[i as usize];
            let tables = cache.tables.as_ref().expect("patchable");
            same &= tables.see_through.binary_search(&i).is_ok() == d.is_see_through()
                && tables.view_models.binary_search(&i).is_ok() == d.is_shown_view_model();
        }
    }
    cache.changed.rebuilt = Some(rebuilt);
    if !same {
        return false;
    }
    let DrawableCache {
        tables,
        changed,
        drawables,
        prepared,
        list,
        ..
    } = cache;
    let tables = tables.as_mut().expect("checked above");
    // A frame's copy of the models is gone by now, so this doesn't copy
    // them; the draw buffers upload them again.
    let models = std::sync::Arc::make_mut(&mut tables.template.models);
    tables.template.models_id = fresh_generation();
    for &(i, _) in changed.rebuilt.iter().flatten() {
        let i = i as usize;
        let p = prepared[i].as_ref().expect("prepared before the tables");
        models[i] = p.model.to_cols_array_2d();
        tables.bounds[i] = p.bounds;
        tables.lod[i] = drawables[i]
            .lod
            .as_ref()
            .map(|band| WorldLod::new(band, p.model));
    }
    tables.key.0 = *list;
    true
}

/// Interns drawable `i`'s material and classes (`DrawIds`), and returns
/// them.
fn intern(
    cache: &mut DrawableCache,
    i: usize,
    wind: bool,
    main_pipelines: &MainPipelines,
    pipeline_cache: &PipelineCache,
) -> DrawIds {
    let d = &cache.drawables[i];
    let p = cache.prepared[i]
        .as_ref()
        .expect("prepared before the tables");
    let interned = &mut cache.interned;
    let material = interned
        .materials
        .id(bytemuck::cast(d.material_uniform(wind)));
    // A swaying mesh's pieces (ADR-0083), bound with its swaying
    // pipelines only.
    let sway = p.sway.as_ref().filter(|_| d.sways(wind)).cloned();
    // A see-through one is drawn by its own pass (ADR-0107), and so is a
    // view model (ADR-0122).
    let opaque = d.visible && !d.is_see_through() && !d.view_model;
    let main = opaque.then(|| {
        interned.main.id(DrawKey {
            pipeline: main_pipeline(main_pipelines, d, p.joints.is_some(), wind).clone(),
            vertex: p.vertex.clone(),
            index: p.index.clone(),
            count: p.count,
            textures: Some(p.textures.clone()),
            joints: p.joints.clone(),
            material,
            sway: sway.clone(),
        })
    });
    // A level of detail's crossfading draw (ADR-0068): the same,
    // through the dithered pipeline.
    let fade = (opaque && d.lod.is_some()).then(|| {
        interned.main.id(DrawKey {
            pipeline: faded_pipeline(main_pipelines, d, p.joints.is_some(), wind).clone(),
            vertex: p.vertex.clone(),
            index: p.index.clone(),
            count: p.count,
            textures: Some(p.textures.clone()),
            joints: p.joints.clone(),
            material,
            sway,
        })
    });
    let shadow = pipeline_cache
        .shadow_key(d, p, material, NO_MATERIAL, wind)
        .map(|key| interned.shadow.id(key));
    let ids = DrawIds {
        material,
        main,
        fade,
        shadow,
    };
    cache.ids[i] = Some(ids);
    ids
}

/// Builds the frame's tables from every drawable's interned numbers.
fn build_tables(cache: &mut DrawableCache, key: (u64, (MainPass, bool)), draw_stride: usize) {
    // Every drawable's model, then each scatter cell's placements'
    // (ADR-0078), which a visible-list entry names by their index.
    let mut models: Vec<[[f32; 4]; 4]> = cache
        .prepared()
        .map(|p| p.model.to_cols_array_2d())
        .collect();
    let mut owners = Vec::new();
    let cluster: Vec<Option<ClusterView>> = cache
        .drawables
        .iter()
        .zip(cache.prepared())
        .enumerate()
        .map(|(i, (d, p))| {
            let c = d.cluster.as_ref()?;
            let first = models.len() as u32;
            models.extend_from_slice(&c.data.models);
            owners.resize(owners.len() + c.data.models.len(), i as u32);
            Some(ClusterView {
                first,
                data: c.data.clone(),
                band: d.lod.as_ref().map(|b| (b.lo, b.hi)),
                bounds: p.placements.clone(),
            })
        })
        .collect();
    let mut template = FrameDraws::new(draw_stride, models);
    let interned = &cache.interned;
    let ids: Vec<DrawIds> = cache.ids.iter().map(|ids| ids.unwrap()).collect();
    let mut offsets = vec![u32::MAX; interned.materials.keys.len()];
    let mut main_number = vec![u32::MAX; interned.main.keys.len()];
    let mut main_keys = Vec::new();
    let mut fade_class = Vec::with_capacity(ids.len());
    let main_class = ids
        .iter()
        .map(|ids| {
            let offset = &mut offsets[ids.material as usize];
            if *offset == u32::MAX {
                let words = interned.materials.keys[ids.material as usize];
                *offset = template.material(bytemuck::cast(words));
            }
            let offset = *offset;
            let mut number = |id: u32| {
                let class = &mut main_number[id as usize];
                if *class == u32::MAX {
                    *class = main_keys.len() as u32;
                    main_keys.push(DrawKey {
                        material: offset,
                        ..interned.main.keys[id as usize].clone()
                    });
                }
                *class
            };
            let main = ids.main.map(&mut number);
            fade_class.push(ids.fade.map(&mut number));
            main
        })
        .collect();
    let mut shadow_number = vec![u32::MAX; interned.shadow.keys.len()];
    let mut shadow_keys = Vec::new();
    let shadow_class: Vec<Option<u32>> = ids
        .iter()
        .map(|ids| {
            let id = ids.shadow? as usize;
            let class = &mut shadow_number[id];
            if *class == u32::MAX {
                *class = shadow_keys.len() as u32;
                let key = &interned.shadow.keys[id];
                shadow_keys.push(DrawKey {
                    material: match key.material {
                        NO_MATERIAL => 0,
                        material => offsets[material as usize],
                    },
                    ..key.clone()
                });
            }
            Some(*class)
        })
        .collect();
    // Which shadow classes bend in the wind (ADR-0082).
    let mut shadow_sway = vec![false; shadow_keys.len()];
    for (d, class) in cache.drawables.iter().zip(&shadow_class) {
        if let Some(class) = class {
            shadow_sway[*class as usize] |= d.sways(key.1 .1);
        }
    }
    let listed = |is: fn(&Drawable) -> bool| -> Vec<u32> {
        (0u32..)
            .zip(&cache.drawables)
            .filter(|(_, d)| is(d))
            .map(|(i, _)| i)
            .collect()
    };
    let see_through = listed(Drawable::is_see_through);
    let view_models = listed(Drawable::is_shown_view_model);
    let bounds = cache.prepared().map(|p| p.bounds).collect();
    // Levels of detail (ADR-0068): each level's band in the world. A
    // scatter cell's are its placements' (`ClusterView`).
    let lod: Vec<Option<WorldLod>> = cache
        .drawables
        .iter()
        .zip(cache.prepared())
        .map(|(d, p)| match d.cluster {
            Some(_) => None,
            None => d.lod.as_ref().map(|band| WorldLod::new(band, p.model)),
        })
        .collect();
    let has_lod =
        lod.iter().any(Option::is_some) || cluster.iter().flatten().any(|c| c.band.is_some());
    let level: Vec<_> = cache.drawables.iter().map(|d| d.level).collect();
    // What the stats count as one thing: an entity's mesh, or a
    // terrain's chunk (ADR-0070).
    let span = cache.parts();
    // Batches depend only on the classes (ADR-0065): when a rebuild
    // left every drawable in the class it had (an animated or moving
    // drawable), the views' kept batches still hold, so the id stays.
    let id = match &cache.tables {
        Some(old)
            if old.main_class == main_class
                && old.fade_class == fade_class
                && old.shadow_class == shadow_class
                && old.main_keys == main_keys
                && old.shadow_keys == shadow_keys =>
        {
            old.id
        }
        _ => fresh_generation(),
    };
    // The instances' places (ADR-0078), kept while every model is where
    // it was.
    let layout = match &cache.tables {
        Some(old) if old.owners == owners && old.level.len() == level.len() => old.layout,
        _ => fresh_generation(),
    };
    cache.tables = Some(FrameTables {
        key,
        id,
        layout,
        template,
        main_keys,
        main_class,
        see_through,
        view_models,
        fade_class,
        shadow_keys,
        shadow_class,
        shadow_sway,
        bounds,
        lod,
        has_lod,
        level,
        span,
        cluster,
        owners,
    });
}

/// A color attachment: its view, what it resolves into, and how it's
/// loaded and stored.
pub(super) type ColorTarget<'a> = (
    &'a wgpu::TextureView,
    Option<&'a wgpu::TextureView>,
    wgpu::Operations<wgpu::Color>,
);

/// Begins a pass that draws into the color `targets`, each a view and an
/// optional MSAA resolve target and its `ops`. With `depth`,
/// the depth attachment is cleared to 1.0 and stored or discarded as it
/// says. No stencil or occlusion queries; `timestamps` times the pass
/// (`GpuTimer::pass`, ADR-0075).
pub(super) fn color_pass<'e>(
    encoder: &'e mut wgpu::CommandEncoder,
    label: &str,
    targets: &[ColorTarget],
    depth: Option<(&wgpu::TextureView, wgpu::StoreOp)>,
    timestamps: Option<wgpu::RenderPassTimestampWrites<'_>>,
) -> wgpu::RenderPass<'e> {
    let color_attachments: Vec<_> = targets
        .iter()
        .map(|&(view, resolve_target, ops)| {
            Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target,
                depth_slice: None,
                ops,
            })
        })
        .collect();
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &color_attachments,
        depth_stencil_attachment: depth.map(|(view, store)| depth_attachment(view, store)),
        timestamp_writes: timestamps,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

/// Begins a depth-only pass (the shadow views'): `target` cleared to 1.0
/// and stored, timed by `timestamps` when given.
pub(super) fn depth_pass<'e>(
    encoder: &'e mut wgpu::CommandEncoder,
    label: &str,
    target: &wgpu::TextureView,
    timestamps: Option<wgpu::RenderPassTimestampWrites<'_>>,
) -> wgpu::RenderPass<'e> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[],
        depth_stencil_attachment: Some(depth_attachment(target, wgpu::StoreOp::Store)),
        timestamp_writes: timestamps,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

/// A depth attachment cleared to 1.0, the far plane, with no stencil.
fn depth_attachment(
    view: &wgpu::TextureView,
    store: wgpu::StoreOp,
) -> wgpu::RenderPassDepthStencilAttachment<'_> {
    wgpu::RenderPassDepthStencilAttachment {
        view,
        depth_ops: Some(wgpu::Operations {
            load: wgpu::LoadOp::Clear(1.0),
            store,
        }),
        stencil_ops: None,
    }
}

/// Draws one view's mesh batches (ADR-0055) into a main or capture pass:
/// each batch's class from `keys`, its view's dynamic offset `view` into
/// the draw buffers `draws`, its material textures, and the lighting. A
/// skinned draw's joints are group 2 and its lights group 3 (ADR-0015). A
/// `skin` with no `JointPalette` yet draws static, in bind pose
/// (`mesh_buffers_for`). `before` sees each batch's class before it draws
/// (the main pass times its sections there, ADR-0075).
pub(super) fn draw_mesh_batches(
    pass: &mut wgpu::RenderPass,
    batches: &[Batch],
    keys: &[DrawKey],
    draws: &wgpu::BindGroup,
    view: u32,
    lights: &wgpu::BindGroup,
    (pick, before): (PickPipeline, BeforeDraw),
) {
    let mut state = PassState::default();
    for batch in batches {
        let key = &keys[batch.class as usize];
        let Some(pipeline) = pick(&key.pipeline) else {
            continue;
        };
        before(pass, key);
        bind_mesh_draw(pass, &mut state, (key, &pipeline), draws, view, lights);
        pass.draw_indexed(0..key.count, 0, batch.instance_range());
    }
}

/// `draw_mesh_batches` for a view culled on the GPU (ADR-0085): every
/// one of `classes` drawn by its indirect draw in `args`, the view's
/// first at `first`, whatever the GPU left of it.
pub(super) fn draw_mesh_indirect(
    pass: &mut wgpu::RenderPass,
    (classes, groups, args, first): (&[u32], &[u32], &wgpu::Buffer, u32),
    keys: &[DrawKey],
    draws: &wgpu::BindGroup,
    view: u32,
    lights: &wgpu::BindGroup,
    (pick, before): (PickPipeline, BeforeDraw),
) {
    let mut state = PassState::default();
    for &g in groups {
        let key = &keys[classes[g as usize] as usize];
        let Some(pipeline) = pick(&key.pipeline) else {
            continue;
        };
        before(pass, key);
        bind_mesh_draw(pass, &mut state, (key, &pipeline), draws, view, lights);
        pass.draw_indexed_indirect(args, u64::from(first + g) * 20);
    }
}

/// The pipeline a mesh pass draws a class through, given its own, or
/// `None` to leave it out (the depth prepass, ADR-0085).
pub(super) type PickPipeline<'a> =
    &'a dyn Fn(&wgpu::RenderPipeline) -> Option<wgpu::RenderPipeline>;

/// Called before each draw with its class's key (the main pass's section
/// timestamps).
pub(super) type BeforeDraw<'a> = &'a mut dyn FnMut(&mut wgpu::RenderPass, &DrawKey);

/// Binds what a main or capture pass's draw of `key` through `pipeline`
/// (its own, or its depth prepass's) reads.
pub(super) fn bind_mesh_draw(
    pass: &mut wgpu::RenderPass,
    state: &mut PassState,
    (key, pipeline): (&DrawKey, &wgpu::RenderPipeline),
    draws: &wgpu::BindGroup,
    view: u32,
    lights: &wgpu::BindGroup,
) {
    state.pipeline(pass, pipeline);
    state.bind(pass, 0, draws, &[view, key.material]);
    state.bind(pass, 1, key.textures.as_ref().unwrap(), &[]);
    match &key.joints {
        Some(joints) => {
            state.bind(pass, 2, joints, &[]);
            state.bind(pass, 3, lights, &[]);
        }
        None => state.bind(pass, 2, lights, &[]),
    }
    state.buffers(pass, key);
}

/// What a render pass has bound, so a batch sets only what differs from
/// the one before (ADR-0058): wgpu validates and records every call, and
/// a view's batches mostly share their pipeline and bind groups. Bind
/// groups stay bound across a pipeline change (WebGPU's rule), so skipping
/// an equal one changes nothing drawn.
#[derive(Default)]
pub(super) struct PassState {
    pipeline: Option<wgpu::RenderPipeline>,
    groups: [Option<(wgpu::BindGroup, [u32; 2], usize)>; 4],
    buffers: Option<(wgpu::Buffer, wgpu::Buffer)>,
    sway: Option<wgpu::Buffer>,
}

impl PassState {
    pub(super) fn pipeline(
        &mut self,
        pass: &mut wgpu::RenderPass,
        pipeline: &wgpu::RenderPipeline,
    ) {
        if self.pipeline.as_ref() != Some(pipeline) {
            pass.set_pipeline(pipeline);
            self.pipeline = Some(pipeline.clone());
        }
    }

    pub(super) fn bind(
        &mut self,
        pass: &mut wgpu::RenderPass,
        index: u32,
        group: &wgpu::BindGroup,
        offsets: &[u32],
    ) {
        let mut words = [0; 2];
        words[..offsets.len()].copy_from_slice(offsets);
        let bound = &mut self.groups[index as usize];
        if bound
            .as_ref()
            .is_none_or(|(g, w, n)| g != group || *w != words || *n != offsets.len())
        {
            pass.set_bind_group(index, group, offsets);
            *bound = Some((group.clone(), words, offsets.len()));
        }
    }

    pub(super) fn buffers(&mut self, pass: &mut wgpu::RenderPass, key: &DrawKey) {
        if self
            .buffers
            .as_ref()
            .is_none_or(|(v, i)| *v != key.vertex || *i != key.index)
        {
            pass.set_vertex_buffer(0, key.vertex.slice(..));
            pass.set_index_buffer(key.index.slice(..), wgpu::IndexFormat::Uint32);
            self.buffers = Some((key.vertex.clone(), key.index.clone()));
        }
        // A swaying mesh's pieces (ADR-0083) in slot 1, which only its
        // swaying pipeline reads.
        if let Some(sway) = &key.sway {
            if self.sway.as_ref() != Some(sway) {
                pass.set_vertex_buffer(1, sway.slice(..));
                self.sway = Some(sway.clone());
            }
        }
    }
}

/// Whether a view whose levels of detail are chosen from `eye` draws a
/// drawable with the band `lod` (ADR-0068), and its fade code: always
/// drawn whole without one.
pub(super) fn lod_select(lod: &Option<WorldLod>, eye: &LodEye) -> Option<u8> {
    match lod {
        None => Some(0),
        Some(lod) => lod.select(eye),
    }
}

/// How many entities a pass could draw: those whose own mesh (level 0)
/// it has a class for (ADR-0068).
pub(super) fn candidates(classes: &[Option<u32>], level: &[u8]) -> u32 {
    classes
        .iter()
        .zip(level)
        .filter(|(class, &level)| class.is_some() && level == 0)
        .count() as u32
}

/// The time a shadow view's swaying casters bend at (ADR-0082): the
/// sim's, held for a step that doubles with each sun cascade out (1/60 s
/// for the nearest and a local light's, then 1/30, 1/15 and 1/7.5 s), so
/// a far cascade, whose texels hardly resolve the bend, is drawn again
/// on one tick in 2, 4 or 8 rather than on every one. The steps are
/// staggered so the cascades seldom redraw on the same tick. A function
/// of the time alone, so a frame still is of its world and tick.
fn shadow_wind_time(time: f64, layer: ShadowLayer) -> f64 {
    const TICK: f64 = 1.0 / 60.0;
    let (ticks, offset) = match layer {
        ShadowLayer::Cascade(0) | ShadowLayer::Local(_) => return time,
        ShadowLayer::Cascade(1) => (2.0, 0.0),
        ShadowLayer::Cascade(2) => (4.0, 1.0),
        ShadowLayer::Cascade(_) => (8.0, 3.0),
    };
    let step = TICK * ticks;
    // A hair over each tick, so a time of `n × dt` in f32 lands in step.
    let shifted = time / TICK + 1e-3 - offset;
    (shifted / ticks).floor() * step + offset * TICK
}

/// The frame's wind as the shaders read it (ADR-0082), at `time` seconds
/// of the sim. The gusts' phases are taken modulo a cycle in `f64`, and
/// the time modulo `WIND_TIME_PERIOD`, so both stay smooth and exact in
/// an `f32` however long the sim has run.
pub(super) fn wind_frame(wind: &engine_core::Wind, time: f64) -> WindFrame {
    use std::f64::consts::TAU;
    let [x, z] = wind.direction.map(f64::from);
    let length = (x * x + z * z).sqrt();
    let size = f64::from(wind.gust_size);
    // Two gust waves, the second ~1.9 times as dense, so the pattern
    // doesn't repeat every front.
    let sizes = [size, size * 0.53];
    let travelled = f64::from(wind.gust_speed) * time;
    let phase = |s: f64| (TAU * (travelled / s).rem_euclid(1.0)) as f32;
    WindFrame {
        wind: [
            (x / length) as f32,
            (z / length) as f32,
            wind.strength,
            wind.gust,
        ],
        gusts: [
            (TAU / sizes[0]) as f32,
            (TAU / sizes[1]) as f32,
            phase(sizes[0]),
            phase(sizes[1]),
        ],
        time: [time.rem_euclid(WIND_TIME_PERIOD) as f32, 0.0, 0.0, 0.0],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ticks on which each layer's wind time moves, over 16 ticks of a
    /// 60 Hz sim (its `dt` an `f32`, as a `Sim`'s is).
    fn moves(layer: ShadowLayer) -> Vec<u32> {
        let time = |tick: u32| f64::from(tick) * f64::from(1.0f32 / 60.0);
        (1..17)
            .filter(|&t| shadow_wind_time(time(t), layer) != shadow_wind_time(time(t - 1), layer))
            .collect()
    }

    #[test]
    fn far_cascades_bend_in_staggered_steps() {
        assert_eq!(moves(ShadowLayer::Cascade(0)), (1..17).collect::<Vec<_>>());
        assert_eq!(moves(ShadowLayer::Local(3)), (1..17).collect::<Vec<_>>());
        assert_eq!(moves(ShadowLayer::Cascade(1)), [2, 4, 6, 8, 10, 12, 14, 16]);
        assert_eq!(moves(ShadowLayer::Cascade(2)), [1, 5, 9, 13]);
        assert_eq!(moves(ShadowLayer::Cascade(3)), [3, 11]);
        // Each step holds the time it started at.
        let t = 7.0 / 60.0;
        assert!((shadow_wind_time(t, ShadowLayer::Cascade(2)) - 5.0 / 60.0).abs() < 1e-9);
        assert!((shadow_wind_time(t, ShadowLayer::Cascade(3)) - 3.0 / 60.0).abs() < 1e-9);
    }
}
