//! View models (ADR-0122): the meshes placed in the camera's own space,
//! drawn over the finished world (after ambient occlusion and everything
//! see-through, before bloom) with a cleared depth, so nothing in the
//! world cuts into them. A frame with none is drawn as if this didn't
//! exist.

use glam::Mat4;

use super::extract::ExtractedScene;
use super::frame::{bind_mesh_draw, PassState};
use super::optics::OpticDraws;
use super::pipelines::PipelineCache;
use super::post::FrameTargets;
use super::resources::SharedResources;
use super::timing::{GpuTimer, Mark};
use super::GpuQueue;
use crate::batch::{DrawBuffers, DrawKey, FrameDraws, PassStats, ViewUniform, WindFrame};
use crate::drawables::{encode_visible, DrawableCache, MainPass};

/// A frame's view models, ready to record: a draw each, since a weapon is
/// a handful of parts that share nothing.
pub(super) struct ViewModelDraws {
    keys: Vec<DrawKey>,
    bind_group: Option<wgpu::BindGroup>,
    view: u32,
    optics: Option<OpticDraws>,
}

impl ViewModelDraws {
    /// Readies the view models (and any `Optic` lenses) shown, `None` without
    /// any: their pipelines for `main_pass`, and `buffers` with where they are
    /// in the world now. They aren't culled: what's held up to the camera is in
    /// its view.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare(
        (device, queue): (&wgpu::Device, &GpuQueue),
        shared: &SharedResources,
        pipelines: &mut PipelineCache,
        buffers: &mut Option<DrawBuffers>,
        cache: &DrawableCache,
        (scene, main_pass): (&ExtractedScene, MainPass),
        optics: Option<OpticDraws>,
    ) -> Option<Self> {
        let listed = &cache
            .tables
            .as_ref()
            .expect("built by frame_tables")
            .view_models;
        let seen = scene
            .view_models
            .as_ref()
            .filter(|_| !listed.is_empty() || optics.is_some())?;
        if listed.is_empty() {
            return Some(Self {
                keys: Vec::new(),
                bind_group: None,
                view: 0,
                optics,
            });
        }
        let prepared = |i: u32| {
            cache.prepared[i as usize]
                .as_ref()
                .expect("prepared before the tables")
        };
        // Opaque and cutout view models first (writing depth), then blended
        // view models sorted back to front in camera space (reading depth).
        let mut ordered: Vec<u32> = listed.to_vec();
        ordered.sort_by(|&a, &b| {
            let (da, db) = (&cache.drawables[a as usize], &cache.drawables[b as usize]);
            let ba = da.alpha_mode == crate::components::AlphaMode::Blend;
            let bb = db.alpha_mode == crate::components::AlphaMode::Blend;
            ba.cmp(&bb).then_with(|| {
                if ba {
                    da.transform.position.z.total_cmp(&db.transform.position.z)
                } else {
                    a.cmp(&b)
                }
            })
        });
        let models: Vec<Mat4> = ordered
            .iter()
            .map(|&i| seen.to_world * prepared(i).model)
            .collect();
        let mut frame = FrameDraws::new(
            shared.draw_stride,
            models.iter().map(Mat4::to_cols_array_2d).collect(),
        );
        let view = frame.view(ViewUniform {
            view_proj: seen.view_proj.to_cols_array_2d(),
            camera_pos: scene.camera_pos.extend(scene.msaa as f32).to_array(),
            wind: WindFrame::default(),
        });
        let keys = ordered
            .iter()
            .enumerate()
            .map(|(at, &i)| {
                let (d, p) = (&cache.drawables[i as usize], prepared(i));
                frame.visible.push(encode_visible(at, 0));
                DrawKey {
                    pipeline: pipelines.view_model_pipeline(
                        device,
                        main_pass,
                        d,
                        p.joints.is_some(),
                    ),
                    vertex: p.vertex.clone(),
                    index: p.index.clone(),
                    count: p.count,
                    textures: Some(p.textures.clone()),
                    joints: p.joints.clone(),
                    material: frame.material(d.material_uniform(false)),
                    sway: None,
                }
            })
            .collect();
        Some(Self {
            keys,
            bind_group: Some(DrawBuffers::upload(
                buffers,
                device,
                queue,
                &shared.draw_layout,
                &frame,
            )),
            view,
            optics,
        })
    }

    /// What they add to the camera's counts.
    pub(super) fn stats(&self) -> PassStats {
        let drawn = self.keys.len() as u32 + self.optics.as_ref().map_or(0, OpticDraws::count);
        let mut stats = PassStats {
            draws: drawn,
            instances: drawn,
            ..PassStats::default()
        };
        stats.levels[0] = drawn;
        stats
    }

    /// Records their pass over `targets`' finished world. Their depth is
    /// kept when something is `drawn_over` them.
    pub(super) fn encode(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        targets: &FrameTargets,
        lights: &wgpu::BindGroup,
        drawn_over: bool,
        timer: &GpuTimer,
    ) {
        // The samples aren't read again once resolved.
        let (view, resolve_target, store) = match &targets.msaa_view {
            Some(msaa) => (msaa, Some(&targets.hdr_view), wgpu::StoreOp::Discard),
            None => (&targets.hdr_view, None, wgpu::StoreOp::Store),
        };
        let ops = wgpu::Operations {
            load: wgpu::LoadOp::Load,
            store,
        };
        // The world's depth has been read by all that reads it, so its
        // buffer, cleared, is theirs.
        let mut pass = super::frame::color_pass(
            encoder,
            "weft-view-model-pass",
            &[(view, resolve_target, ops)],
            Some((
                &targets.depth_view,
                match drawn_over {
                    true => wgpu::StoreOp::Store,
                    false => wgpu::StoreOp::Discard,
                },
            )),
            timer.pass(Mark::ViewModels),
        );
        if let Some(bind_group) = &self.bind_group {
            let mut state = PassState::default();
            for (at, key) in (0u32..).zip(&self.keys) {
                bind_mesh_draw(
                    &mut pass,
                    &mut state,
                    (key, &key.pipeline),
                    bind_group,
                    self.view,
                    lights,
                );
                pass.draw_indexed(0..key.count, 0, at..at + 1);
            }
        }
        if let Some(optics) = &self.optics {
            optics.encode(&mut pass);
        }
    }
}
