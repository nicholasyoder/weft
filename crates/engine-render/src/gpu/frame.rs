use std::path::Path;

use glam::{Mat4, Vec3};
use wgpu::util::DeviceExt;

use super::core::check_msaa_supported;
use super::extract::{ExtractedParticles, ExtractedScene};
use super::lighting::{
    ground_lobe_vec4s, ground_radiance, haze_sky_table, sky_irradiance, IblSource, Lights,
};
use super::pipelines::{main_pipeline, MainPipelines};
use super::post::{tonemap_shader_index, TonemapSettings};
use super::probes::ProbeVolume;
use super::resources::material_bind_group;
use super::shadows::{
    shadow_view_batches, ShadowCasters, ShadowLayer, ShadowTarget, ShadowViewDraws,
};
use super::sky::SkySettings;
use super::ui::TextDrawable;
use super::uniforms::{
    LightingUniforms, ScreenUniform, TonemapParams, GROUND_LOBE_VEC4S, HAZE_SKY_VEC4S,
};
use super::RenderContext;
use crate::batch::{frustum_planes, DrawBuffers, DrawKey, FrameDraws, RenderStats, ViewUniform};
use crate::components::MeshKind;
use crate::drawables::{
    count_view, fresh_generation, CullInput, DrawIds, Drawable, DrawableCache, FrameTables, LodEye,
    Prepared, ViewKey, ViewMemo, ViewSlot, WorldLod, NO_MATERIAL,
};
use crate::error::RenderError;
use crate::text::{self, GlyphAtlas};

impl RenderContext {
    /// Every drawable's GPU state for this frame (ADR-0055): its buffers,
    /// loaded on first use, its material textures, a skinned mesh's joints,
    /// and its bounds in the world. Loaded once, whatever the number of
    /// views that draw it.
    pub(super) fn prepare<'d>(
        &mut self,
        drawables: impl IntoIterator<Item = &'d Drawable>,
        asset_store: &engine_assets::AssetStore,
    ) -> Result<Vec<Prepared>, RenderError> {
        drawables
            .into_iter()
            .map(|drawable| self.prepare_one(drawable, asset_store))
            .collect()
    }

    /// One drawable's GPU state (`prepare`).
    fn prepare_one(
        &mut self,
        drawable: &Drawable,
        asset_store: &engine_assets::AssetStore,
    ) -> Result<Prepared, RenderError> {
        if let Some(chunk) = &drawable.terrain {
            // A terrain's chunk (ADR-0070): its own mesh and textures.
            let textures = self.terrain.material(
                chunk,
                &self.core.device,
                &self.core.queue,
                asset_store,
                &self.sampler,
                &self.white_view,
                &self.flat_normal_view,
            )?;
            let (vertex, index, count, bounds) =
                self.terrain
                    .chunk_buffers(chunk, drawable.level, &self.core.device);
            let model = drawable.transform.to_matrix();
            return Ok(Prepared {
                model,
                vertex,
                index,
                count,
                textures,
                joints: None,
                bounds: bounds.map(|b| b.to_world(model)),
            });
        }
        let textures = material_bind_group(
            drawable,
            &mut self.texture_cache,
            &mut self.assets_evicted,
            &self.core.device,
            &self.core.queue,
            asset_store,
            &self.texture_bind_group_layout,
            &self.sampler,
            &self.white_view,
            &self.flat_normal_view,
            &self.white_bind_group,
        )?;
        let (vertex, index, count, bounds, joints) =
            self.mesh_buffers_for(drawable, asset_store)?;
        let model = drawable.transform.to_matrix();
        Ok(Prepared {
            model,
            vertex,
            index,
            count,
            textures,
            joints,
            bounds: bounds.map(|b| b.to_world(model)),
        })
    }

    /// Fills in the GPU state of every drawable in `cache` that has none
    /// (ADR-0058): those new or changed since the last frame. If that (or
    /// this frame's probe capture, `draw_with`) evicted a mesh or textures from the context's caches, which a kept
    /// drawable may still hold, every drawable is prepared again, in
    /// order, as every frame did before the cache.
    fn prepare_cached(
        &mut self,
        cache: &mut DrawableCache,
        asset_store: &engine_assets::AssetStore,
    ) -> Result<(), RenderError> {
        for i in 0..cache.drawables.len() {
            if cache.prepared[i].is_none() {
                cache.prepared[i] = Some(self.prepare_one(&cache.drawables[i], asset_store)?);
            }
        }
        if self.assets_evicted {
            cache.forget_prepared();
            for i in 0..cache.drawables.len() {
                cache.prepared[i] = Some(self.prepare_one(&cache.drawables[i], asset_store)?);
            }
        }
        Ok(())
    }

    /// The frame's tables (ADR-0058) for `cache`'s drawables and the main
    /// pipelines for `pipelines` (the sample count, and whether there's
    /// haze, ADR-0071): kept while neither changes, else rebuilt. A rebuild interns
    /// only the drawables that changed (`DrawIds`), then numbers every
    /// material and class in first-use order through plain arrays, exactly
    /// as `FrameDraws::material` and `Classes::id` would. The views'
    /// memos key their batches on the tables' id.
    fn frame_tables(
        &self,
        cache: &mut DrawableCache,
        pipelines: (u32, bool),
        main_pipelines: &MainPipelines,
    ) {
        let key = (cache.list, pipelines);
        if cache.tables.as_ref().is_some_and(|t| t.key == key) {
            return;
        }
        if cache.interned.pipelines != pipelines || cache.interned.is_bloated(cache.drawables.len())
        {
            cache.forget_ids(pipelines);
        }
        for i in 0..cache.drawables.len() {
            if cache.ids[i].is_some() {
                continue;
            }
            let d = &cache.drawables[i];
            let p = cache.prepared[i]
                .as_ref()
                .expect("prepared before the tables");
            let interned = &mut cache.interned;
            let material = interned.materials.id(bytemuck::cast(d.material_uniform()));
            let main = d.visible.then(|| {
                interned.main.id(DrawKey {
                    pipeline: main_pipeline(main_pipelines, d, p.joints.is_some()).clone(),
                    vertex: p.vertex.clone(),
                    index: p.index.clone(),
                    count: p.count,
                    textures: Some(p.textures.clone()),
                    joints: p.joints.clone(),
                    material,
                })
            });
            // A level of detail's crossfading draw (ADR-0068): the same,
            // through the dithered pipeline.
            let fade = (d.visible && d.lod.is_some()).then(|| {
                interned.main.id(DrawKey {
                    pipeline: match (d.impostor, &d.terrain) {
                        // An impostor's one pipeline crossfades too.
                        (Some(_), _) => main_pipelines
                            .impostor
                            .clone()
                            .expect("built for impostors"),
                        (_, Some(_)) => main_pipelines
                            .terrain_faded
                            .clone()
                            .expect("built for terrain"),
                        _ => main_pipelines.faded[&(d.alpha_mode, d.double_sided)].clone(),
                    },
                    vertex: p.vertex.clone(),
                    index: p.index.clone(),
                    count: p.count,
                    textures: Some(p.textures.clone()),
                    joints: None,
                    material,
                })
            });
            let shadow = self
                .shadow_key(d, p, material, NO_MATERIAL)
                .map(|key| interned.shadow.id(key));
            cache.ids[i] = Some(DrawIds {
                material,
                main,
                fade,
                shadow,
            });
        }

        let models = cache.prepared().map(|p| p.model.to_cols_array_2d());
        let mut template = FrameDraws::new(self.draw_stride, models.collect());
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
        let shadow_class = ids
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
        let bounds = cache.prepared().map(|p| p.bounds).collect();
        // Levels of detail (ADR-0068): each level's band in the world.
        let lod: Vec<Option<WorldLod>> = cache
            .drawables
            .iter()
            .zip(cache.prepared())
            .map(|(d, p)| d.lod.as_ref().map(|band| WorldLod::new(band, p.model)))
            .collect();
        let has_lod = lod.iter().any(Option::is_some);
        let level = cache.drawables.iter().map(|d| d.level).collect();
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
        cache.tables = Some(FrameTables {
            key,
            id,
            template,
            main_keys,
            main_class,
            fade_class,
            shadow_keys,
            shadow_class,
            bounds,
            lod,
            has_lod,
            level,
            span,
        });
    }

    /// Records one frame into `encoder`: the shadow pass, the main 3D pass
    /// into the cached HDR target, the tone-map pass from there into
    /// `color_view` (of `color_format`), then the UI pass on top. Doesn't
    /// submit or present — that's the caller's job, since the offscreen
    /// path needs to append a copy-to-buffer step to the same encoder
    /// before submitting, while the windowed path just submits and
    /// presents.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        scene: &ExtractedScene,
        color_view: &wgpu::TextureView,
        color_format: wgpu::TextureFormat,
        width: u32,
        height: u32,
        assets_dir: &Path,
    ) -> Result<(), RenderError> {
        // The drawables `extract_scene` synced (ADR-0058), out of `self`
        // while the frame draws from them, and back whatever happens.
        let mut cache = std::mem::take(&mut self.drawable_cache);
        let result = self.draw_with(
            encoder,
            &mut cache,
            &scene.texts,
            scene.view_proj,
            scene.camera_pos,
            scene.lod_scale,
            &scene.lights,
            &scene.ibl_source,
            scene.ibl_source_b.as_ref(),
            scene.sky.as_ref(),
            &scene.particles,
            scene.tonemap,
            scene.msaa,
            &scene.probes,
            color_view,
            color_format,
            width,
            height,
            assets_dir,
        );
        self.drawable_cache = cache;
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_with(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        cache: &mut DrawableCache,
        texts: &[TextDrawable],
        view_proj: Mat4,
        camera_pos: Vec3,
        lod_scale: f32,
        lights: &Lights,
        ibl_source: &IblSource,
        ibl_source_b: Option<&IblSource>,
        sky: Option<&SkySettings>,
        particles: &ExtractedParticles,
        tonemap: TonemapSettings,
        msaa: u32,
        probes: &[ProbeVolume],
        color_view: &wgpu::TextureView,
        color_format: wgpu::TextureFormat,
        width: u32,
        height: u32,
        assets_dir: &Path,
    ) -> Result<(), RenderError> {
        check_msaa_supported(msaa, &self.msaa_supported)?;
        let asset_store = engine_assets::AssetStore::new(assets_dir);
        let (drawables, terrain_chunks) = cache.things();
        self.stats = RenderStats {
            drawables,
            terrain_chunks,
            ..RenderStats::default()
        };
        // Reset here, not in `prepare_cached`: a probe capture below
        // prepares drawables too, and an eviction it causes must reach
        // `prepare_cached`.
        self.assets_evicted = false;
        // Light probes first (ADR-0054): a capture renders with this
        // context's shadow maps and lighting buffers, which the frame
        // below then rewrites.
        if !probes.is_empty() {
            self.ensure_probes(probes, cache, lights, &asset_store)?;
        }
        let main_pipelines =
            self.main_pipelines_for_drawables(msaa, lights.haze.is_some(), &cache.drawables);
        let ui_pipeline = self.ui_pipeline_for(color_format);
        let tonemap_pipeline = self.tonemap_pipeline_for(color_format);
        let (depth_view, msaa_view, hdr_view, tonemap_bind_group, bloom_chain) = {
            let targets = self.targets_for(width, height, msaa);
            (
                targets.depth_view.clone(),
                targets.msaa_view.clone(),
                targets.hdr_view.clone(),
                targets.tonemap_bind_group.clone(),
                (
                    targets.bloom_levels.clone(),
                    targets.bloom_down.clone(),
                    targets.bloom_up.clone(),
                ),
            )
        };
        let sky_bind_group = match sky {
            Some(sky) => {
                let bind_group =
                    self.sky_bind_group_for(&sky.map, sky.map_b.as_ref(), &asset_store)?;
                self.core.queue.write_buffer(
                    &self.sky_params_buffer,
                    0,
                    bytemuck::bytes_of(&sky.params),
                );
                Some(bind_group)
            }
            None => None,
        };

        // Shadow passes (Phase 5, ADR-0051, ADR-0052) — recorded first, so
        // the main pass below can sample them. The sun's cascades are drawn
        // only when the scene has a directional caster, each into its own
        // layer; each local light's view then gets its own layer of the
        // local shadow maps. Every view draws only the casters whose bounds
        // reach its frustum.
        let sun_casts = lights.uniforms.shadow_caster_index >= 0;
        self.ensure_local_shadow_capacity(lights.shadow_views.len());
        if !lights.shadow_views.is_empty() {
            self.core.queue.write_buffer(
                &self.shadow_views_buffer,
                0,
                bytemuck::cast_slice(&lights.shadow_views),
            );
        }
        // The sun's cascades (ADR-0052), drawn only when there's a
        // directional caster (without one the shader never reads them),
        // then the local views (ADR-0051).
        let mut shadow_targets: Vec<ShadowTarget> = Vec::new();
        if sun_casts {
            shadow_targets.extend(
                lights
                    .uniforms
                    .cascades
                    .iter()
                    .zip(&self.cascade_layers)
                    .enumerate()
                    .map(|(i, (view, layer))| {
                        (
                            layer.clone(),
                            Mat4::from_cols_array_2d(&view.view_proj),
                            None,
                            ShadowLayer::Cascade(i),
                        )
                    }),
            );
        }
        shadow_targets.extend(
            lights
                .shadow_views
                .iter()
                .zip(&lights.shadow_cones)
                .zip(&self.local_shadow_layers)
                .enumerate()
                .map(|(i, ((view, cone), layer))| {
                    (
                        layer.clone(),
                        Mat4::from_cols_array_2d(&view.view_proj),
                        *cone,
                        ShadowLayer::Local(i),
                    )
                }),
        );
        // Every mesh draw of the frame (ADR-0055), from what the cache kept
        // (ADR-0058): each new or changed drawable prepared, the tables
        // rebuilt only if the drawables changed, the main view's batches
        // (culled to the camera's frustum) and each shadow view's (culled
        // to its own) replayed when their view and the tables are what they
        // were, all in one set of draw buffers.
        self.prepare_cached(cache, &asset_store)?;
        self.frame_tables(cache, (msaa, lights.haze.is_some()), &main_pipelines);
        let DrawableCache {
            tables,
            views: memos,
            stamps,
            structure,
            list,
            ..
        } = cache;
        let tables: &FrameTables = tables.as_ref().expect("built just above");
        let mut frame = tables.template.clone();
        let main_view = frame.view(ViewUniform {
            view_proj: view_proj.to_cols_array_2d(),
            camera_pos: [camera_pos.x, camera_pos.y, camera_pos.z, msaa as f32],
        });
        // Levels of detail (ADR-0068) are chosen from the camera: the
        // camera's view crossfades them, the shadow views switch outright
        // at the same sizes, so a shadow is cast by the level drawn.
        let main_eye = LodEye {
            points: vec![camera_pos],
            scale: lod_scale,
            fade: true,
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
        let count = count_view(&main_memo.seen, &tables.level, &tables.span);
        self.stats.main.add_view(&main_batches, shown, count);
        let shadow_views = shadow_view_batches(
            &ShadowCasters {
                bounds: &tables.bounds,
                classes: &tables.shadow_class,
                class_count: tables.shadow_keys.len(),
                lod: &tables.lod,
                level: &tables.level,
                span: &tables.span,
                eye: &shadow_eye,
            },
            &shadow_targets,
            &mut frame,
            &mut self.stats.shadow,
            Some((memos, &shadow_input)),
        );
        let draw_bind_group = DrawBuffers::upload(
            &mut self.main_draws,
            &self.core.device,
            &self.core.queue,
            &self.draw_layout,
            &frame,
        );
        // A shadow layer that already holds this view's depth of these
        // casters, each as it was built (their stamps, ADR-0058), isn't
        // drawn again; the rest are, and what they hold is recorded once
        // the frame is encoded.
        let mut drawn_layers = Vec::new();
        let shadow_views: Vec<ShadowViewDraws> = shadow_targets
            .iter()
            .zip(shadow_views)
            .filter_map(|((_, view_proj, cone, layer), (draws, stamps))| {
                let key = (ViewKey::new(*view_proj, cone.map(|c| c.words())), stamps);
                if self.shadow_layers.get(layer) == Some(&key) {
                    return None;
                }
                drawn_layers.push((*layer, key));
                Some(draws)
            })
            .collect();
        self.shadow_passes_drawn = shadow_views.len() as u32;
        self.encode_shadow_passes(
            encoder,
            &draw_bind_group,
            &tables.shadow_keys,
            &shadow_views,
        );

        // `lights_buffer`/`lights_bind_group` are both built once in
        // `from_core`, not per `draw()` call (Phase 6) — only the buffer's
        // contents change frame to frame.
        self.ensure_ibl(ibl_source, false, &asset_store)?;
        // The crossfade's second map is prefiltered as soon as it appears,
        // even at blend 0, so ramping the blend later never stalls a frame.
        if let Some(source_b) = ibl_source_b {
            self.ensure_ibl(source_b, true, &asset_store)?;
        }
        let (ground, ground_lobe) = match &lights.ground {
            None => ([0.0; 4], [[0.0; 4]; GROUND_LOBE_VEC4S]),
            Some(ground) => {
                let radiance =
                    ground_radiance(ground, &lights.uniforms, self.ibl_sky_up, self.ibl_sky_up_b);
                (
                    [radiance[0], radiance[1], radiance[2], 1.0],
                    *ground_lobe_vec4s(),
                )
            }
        };
        // The probes' bounce layer is lit by a unit sky (ADR-0054); this
        // frame's sky scales it.
        let (probe_count, probe_bounce) = match probes.len() {
            0 => ([0.0; 4], [0.0; 4]),
            n => {
                let [r, g, b] =
                    sky_irradiance(&lights.uniforms, self.ibl_sky_up, self.ibl_sky_up_b);
                ([n as f32, 0.0, 0.0, 0.0], [r, g, b, 0.0])
            }
        };
        let haze_sky = match &lights.haze {
            None => [[0.0; 4]; HAZE_SKY_VEC4S],
            Some(color) => haze_sky_table(
                color,
                &lights.uniforms,
                &self.ibl_haze_sky,
                &self.ibl_haze_sky_b,
            ),
        };
        let uniforms = LightingUniforms {
            irradiance_sh: self.ibl_irradiance_sh,
            irradiance_sh_b: self.ibl_irradiance_sh_b,
            ground,
            ground_lobe,
            probe_count,
            probe_bounce,
            haze_sky,
            ..lights.uniforms
        };
        self.core
            .queue
            .write_buffer(&self.lights_buffer, 0, bytemuck::bytes_of(&uniforms));
        // Only the live prefix; entries past `count` are never read.
        self.core.queue.write_buffer(
            &self.light_list_buffer,
            0,
            bytemuck::cast_slice(&lights.list),
        );

        let particle_draws =
            self.prepare_particles(particles, view_proj, &uniforms, &asset_store)?;

        let mut ui_buffers: Vec<(wgpu::Buffer, wgpu::Buffer, u32)> = Vec::new();
        let mut ui_uniform_state: Vec<(wgpu::Buffer, wgpu::BindGroup)> = Vec::new();

        {
            // With MSAA, draw into the multisampled target and resolve
            // (average each pixel's samples) into `hdr_view` at the end of
            // the pass, before tone mapping (ADR-0032). The samples
            // themselves are never read again, so they aren't stored.
            let (view, resolve_target, store) = match &msaa_view {
                Some(msaa_view) => (msaa_view, Some(&hdr_view), wgpu::StoreOp::Discard),
                None => (&hdr_view, None, wgpu::StoreOp::Store),
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("weft-render-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.05,
                            g: 0.05,
                            b: 0.08,
                            a: 1.0,
                        }),
                        store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            let mut state = PassState::default();
            for batch in &main_batches {
                let key = &tables.main_keys[batch.class as usize];
                state.pipeline(&mut pass, &key.pipeline);
                state.bind(&mut pass, 0, &draw_bind_group, &[main_view, key.material]);
                state.bind(&mut pass, 1, key.textures.as_ref().unwrap(), &[]);
                // A skinned draw's joints are group 2 and its lights group
                // 3 (ADR-0015). A `skin` with no `JointPalette` yet draws
                // static, in bind pose (`mesh_buffers_for`).
                match &key.joints {
                    Some(joints) => {
                        state.bind(&mut pass, 2, joints, &[]);
                        state.bind(&mut pass, 3, &self.lights_bind_group, &[]);
                    }
                    None => state.bind(&mut pass, 2, &self.lights_bind_group, &[]),
                }
                state.buffers(&mut pass, key);
                pass.draw_indexed(0..key.count, 0, batch.instance_range());
            }

            // Sky last, so the depth test rejects every pixel geometry
            // already covered (ADR-0025).
            if let Some(sky_bind_group) = &sky_bind_group {
                pass.set_pipeline(&main_pipelines.sky);
                pass.set_bind_group(0, sky_bind_group, &[]);
                pass.draw(0..3, 0..1);
            }

            // Particles after the sky (ADR-0039): the sky overwrites what's
            // at the far plane, and additive blending wants everything
            // opaque already in place. Into the multisampled target, so
            // the depth test is per sample like the meshes'.
            if let Some((instances, draws)) = &particle_draws {
                pass.set_pipeline(&main_pipelines.particles);
                pass.set_vertex_buffer(0, instances.slice(..));
                for (bind_group, range) in draws {
                    pass.set_bind_group(0, bind_group, &[]);
                    pass.draw(0..6, range.clone());
                }
            }
        }

        // Bloom (ADR-0038), only when it's on: downsample the resolved HDR
        // frame level by level, then upsample back to level 0, each step
        // adding onto the level's own downsample. Level 0 then holds the
        // sum of every level, which the tone-map pass averages and mixes in.
        let (bloom_levels, bloom_down, bloom_up) = bloom_chain;
        if tonemap.bloom > 0.0 {
            let mut pass = |label, target: &wgpu::TextureView, load, pipeline, source| {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some(label),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: target,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, source, &[]);
                pass.draw(0..3, 0..1);
            };
            for (level, (target, source)) in bloom_levels.iter().zip(&bloom_down).enumerate() {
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
            for (target, source) in bloom_levels.iter().zip(&bloom_up).rev() {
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

        // Tone-map pass: HDR radiance → `color_view`'s format. Every output
        // pixel is overwritten, so the clear value never shows.
        let params = TonemapParams {
            exposure_scale: tonemap.exposure.exp2(),
            curve: tonemap_shader_index(tonemap.operator),
            encode_srgb: u32::from(!color_format.is_srgb()),
            bloom_strength: tonemap.bloom,
            bloom_scale: 1.0 / bloom_levels.len() as f32,
            _pad: [0; 3],
        };
        self.core
            .queue
            .write_buffer(&self.tonemap_params_buffer, 0, bytemuck::bytes_of(&params));
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("weft-tonemap-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: color_view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&tonemap_pipeline);
            pass.set_bind_group(0, &tonemap_bind_group, &[]);
            pass.draw(0..3, 0..1);
        }

        // UI pass: drawn onto the tone-mapped output, so text colors land
        // exactly as authored (rendering design doc, step 7).
        if !texts.is_empty() {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("weft-ui-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: color_view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            {
                let screen_uniform = ScreenUniform {
                    size: [width as f32, height as f32],
                    _pad: [0.0, 0.0],
                };
                let screen_buffer =
                    self.core
                        .device
                        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                            label: Some("weft-ui-screen-uniform"),
                            contents: bytemuck::bytes_of(&screen_uniform),
                            usage: wgpu::BufferUsages::UNIFORM,
                        });
                let screen_bind_group =
                    self.core
                        .device
                        .create_bind_group(&wgpu::BindGroupDescriptor {
                            label: Some("weft-ui-screen-bind-group"),
                            layout: &self.ui_bind_group_layout,
                            entries: &[wgpu::BindGroupEntry {
                                binding: 0,
                                resource: screen_buffer.as_entire_binding(),
                            }],
                        });
                ui_uniform_state.push((screen_buffer, screen_bind_group));
                let (_, screen_bind_group) = ui_uniform_state.last().unwrap();

                pass.set_pipeline(&ui_pipeline);
                pass.set_bind_group(0, screen_bind_group, &[]);

                // Grouped by font (a `BTreeMap` for stable iteration order,
                // per ADR-0002) so a HUD using two fonts costs two draw
                // calls, not one per `Text` entity.
                let mut groups: std::collections::BTreeMap<Option<&str>, Vec<&TextDrawable>> =
                    std::collections::BTreeMap::new();
                for t in texts {
                    groups.entry(t.font.as_deref()).or_default().push(t);
                }

                for (font_key, group) in &groups {
                    if let Some(hash) = font_key {
                        if !self.font_cache.contains(*hash) {
                            let bytes = asset_store.get(hash)?;
                            let atlas = GlyphAtlas::build(
                                &self.core.device,
                                &self.core.queue,
                                &self.texture_bind_group_layout,
                                &self.ui_sampler,
                                &bytes,
                            )?;
                            self.font_cache.put((*hash).to_string(), atlas);
                        }
                    }
                    let atlas = match font_key {
                        None => &self.default_atlas,
                        Some(hash) => self.font_cache.get(*hash).unwrap(),
                    };

                    let mut vertices = Vec::new();
                    let mut indices = Vec::new();
                    for t in group {
                        text::layout(
                            atlas,
                            &t.content,
                            t.x,
                            t.y,
                            t.size,
                            t.color,
                            &mut vertices,
                            &mut indices,
                        );
                    }
                    if indices.is_empty() {
                        continue;
                    }

                    let vbuf =
                        self.core
                            .device
                            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                                label: Some("weft-ui-vertices"),
                                contents: bytemuck::cast_slice(&vertices),
                                usage: wgpu::BufferUsages::VERTEX,
                            });
                    let ibuf =
                        self.core
                            .device
                            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                                label: Some("weft-ui-indices"),
                                contents: bytemuck::cast_slice(&indices),
                                usage: wgpu::BufferUsages::INDEX,
                            });
                    ui_buffers.push((vbuf, ibuf, indices.len() as u32));
                    let (vbuf, ibuf, index_count) = ui_buffers.last().unwrap();

                    pass.set_bind_group(1, &atlas.bind_group, &[]);
                    pass.set_vertex_buffer(0, vbuf.slice(..));
                    pass.set_index_buffer(ibuf.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..*index_count, 0, 0..1);
                }
            }
        }

        // Evict pool entries for entities no longer in this frame's
        // drawable set (Phase 6) — an entity despawned since the last frame
        // shouldn't keep its GPU buffer alive forever. (Every other per-draw
        // value is in the frame's draw buffers, ADR-0055.)
        let live_skinned: std::collections::HashSet<hecs::Entity> = cache
            .drawables
            .iter()
            .filter(|d| {
                matches!(
                    (&d.mesh, &d.skin, &d.joint_matrices),
                    (MeshKind::Asset(_), Some(_), Some(_))
                )
            })
            .map(|d| d.entity)
            .collect();
        self.joint_pool.retain(|e, _| live_skinned.contains(e));
        // And the terrains no longer drawn (ADR-0070).
        let terrains: Vec<_> = cache
            .spans
            .iter()
            .filter_map(|s| cache.drawables.get(s.first as usize)?.terrain.as_ref())
            .collect();
        self.terrain.forget_unused(&terrains);

        // The frame is encoded: the layers it draws hold its views' depth.
        self.shadow_layers.extend(drawn_layers);
        Ok(())
    }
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
