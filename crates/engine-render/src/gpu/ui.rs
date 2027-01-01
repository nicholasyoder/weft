use crate::gpu::GpuQueue;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use engine_core::{Anchor, HudQuad, ViewportSize};
use glam::Vec2;
use lru::LruCache;

use super::frame::color_pass;
use super::pipelines::{build_pipeline, Overrides};
use super::timing::{GpuTimer, Mark};
use super::uniforms::ScreenUniform;
use super::CACHE_CAPACITY;
use crate::error::RenderError;
use crate::text::{self, GlyphAtlas, UiVertex};

pub(super) struct TextDrawable {
    pub(super) content: String,
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) size: f32,
    pub(super) color: [f32; 4],
    pub(super) font: Option<String>,
    pub(super) anchor: Anchor,
}

/// The UI pass's resources (ADR-0014): a shader and pipelines
/// (alpha-blended, depth-always) cached per output format, since an
/// offscreen render and a windowed surface may use different formats, and
/// the glyph atlases. The atlases' textures use the material texture
/// layout, since an R8Unorm atlas fits that same layout shape. It has its
/// own `sampler`: glyphs draw at 1:1 in screen space, so the material
/// sampler's anisotropic filtering (ADR-0026) would only blur them,
/// differently per driver.
pub(super) struct UiResources {
    sampler: wgpu::Sampler,
    shader: wgpu::ShaderModule,
    bind_group_layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    default_font: Arc<fontdue::Font>,
    default_atlas: GlyphAtlas,
    /// Imported fonts' atlases, by content hash.
    font_cache: LruCache<String, GlyphAtlas>,
}

impl UiResources {
    /// Builds the UI pass's resources and the default font's atlas, whose
    /// textures `texture_layout` (the material textures' layout) binds.
    pub(super) fn new(
        device: &wgpu::Device,
        queue: &GpuQueue,
        texture_layout: &wgpu::BindGroupLayout,
    ) -> Result<Self, RenderError> {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("weft-ui-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../ui_shader.wgsl").into()),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("weft-ui-uniform-layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("weft-ui-pipeline-layout"),
            bind_group_layouts: &[Some(&bind_group_layout), Some(texture_layout)],
            immediate_size: 0,
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("weft-ui-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let default_font = text::parse(text::DEFAULT_FONT_BYTES)?;
        let default_atlas = GlyphAtlas::build(
            device,
            queue,
            texture_layout,
            &sampler,
            (default_font.clone(), default_font.clone()),
            BTreeSet::new(),
        );
        Ok(Self {
            sampler,
            shader,
            bind_group_layout,
            pipeline_layout,
            pipelines: HashMap::new(),
            default_font,
            default_atlas,
            font_cache: LruCache::new(CACHE_CAPACITY),
        })
    }

    /// The UI/text pipeline variant: alpha-blended (the 3D pipeline never
    /// blends — `blend: None` there), with no depth attachment at all. It
    /// draws in its own pass after tone mapping, straight onto the output
    /// target, so HUD text always lands on top of the 3D scene and its
    /// colors are never run through the tone-map curve.
    pub(super) fn pipeline_for(
        &mut self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
    ) -> wgpu::RenderPipeline {
        let shader = &self.shader;
        let pipeline_layout = &self.pipeline_layout;
        self.pipelines
            .entry(format)
            .or_insert_with(|| {
                build_pipeline(
                    device,
                    "weft-ui-pipeline",
                    pipeline_layout,
                    shader,
                    "vs_main",
                    "fs_main",
                    &[Some(text::ui_vertex_layout())],
                    format,
                    Some(wgpu::BlendState::ALPHA_BLENDING),
                    None,
                    None,
                    1,
                    Overrides::default(),
                )
            })
            .clone()
    }

    /// Records the UI pass: `quads` in their order (ADR-0123) and then
    /// `texts`, drawn with `pipeline` onto `color_view` (`width`x`height`),
    /// loading each imported font's atlas on first use. Records nothing
    /// without either.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn encode(
        &mut self,
        device: &wgpu::Device,
        queue: &GpuQueue,
        texture_layout: &wgpu::BindGroupLayout,
        encoder: &mut wgpu::CommandEncoder,
        color_view: &wgpu::TextureView,
        pipeline: &wgpu::RenderPipeline,
        (quads, texts): (&[HudQuad], &[TextDrawable]),
        (width, height): (u32, u32),
        asset_store: &engine_assets::AssetStore,
        timer: &GpuTimer,
    ) -> Result<(), RenderError> {
        if texts.is_empty() && quads.is_empty() {
            return Ok(());
        }
        let ops = wgpu::Operations {
            load: wgpu::LoadOp::Load,
            store: wgpu::StoreOp::Store,
        };
        let timestamps = timer.pass(Mark::Ui);
        let targets = [(color_view, None, ops)];
        let mut pass = color_pass(encoder, "weft-ui-pass", &targets, None, timestamps);

        let screen_uniform = ScreenUniform {
            size: [width as f32, height as f32],
            _pad: [0.0, 0.0],
        };
        let screen_buffer = queue.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("weft-ui-screen-uniform"),
            contents: bytemuck::bytes_of(&screen_uniform),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let screen_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("weft-ui-screen-bind-group"),
            layout: &self.bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: screen_buffer.as_entire_binding(),
            }],
        });

        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &screen_bind_group, &[]);

        let viewport = ViewportSize::new(width, height);
        if !quads.is_empty() {
            let mut vertices = Vec::new();
            let mut indices = Vec::new();
            for quad in quads {
                text::quad(quad, viewport, &mut vertices, &mut indices);
            }
            draw(&mut pass, queue, &self.default_atlas, &vertices, &indices);
        }

        // Grouped by font (a `BTreeMap` for stable iteration order, per
        // ADR-0002) so a HUD using two fonts costs two draw calls, not one
        // per `Text` entity.
        let mut groups: std::collections::BTreeMap<Option<&str>, Vec<&TextDrawable>> =
            std::collections::BTreeMap::new();
        for t in texts {
            groups.entry(t.font.as_deref()).or_default().push(t);
        }

        for (font_key, group) in &groups {
            if let Some(hash) = font_key {
                if !self.font_cache.contains(*hash) {
                    let bytes = asset_store.get(hash)?;
                    let fonts = (text::parse(&bytes)?, self.default_font.clone());
                    let atlas = GlyphAtlas::build(
                        device,
                        queue,
                        texture_layout,
                        &self.sampler,
                        fonts,
                        BTreeSet::new(),
                    );
                    self.font_cache.put((*hash).to_string(), atlas);
                }
            }
            let atlas = match font_key {
                None => &mut self.default_atlas,
                Some(hash) => self.font_cache.get_mut(*hash).unwrap(),
            };
            let contents = group.iter().map(|t| t.content.as_str());
            atlas.cover(device, queue, texture_layout, &self.sampler, contents);
            let atlas = &*atlas;

            let mut vertices = Vec::new();
            let mut indices = Vec::new();
            for t in group {
                text::layout(
                    atlas,
                    &t.content,
                    viewport,
                    t.anchor,
                    Vec2::new(t.x, t.y),
                    t.size,
                    t.color,
                    &mut vertices,
                    &mut indices,
                );
            }
            draw(&mut pass, queue, atlas, &vertices, &indices);
        }
        Ok(())
    }
}

/// Draws `vertices` with `atlas` bound, if there are any.
fn draw(
    pass: &mut wgpu::RenderPass,
    queue: &GpuQueue,
    atlas: &GlyphAtlas,
    vertices: &[UiVertex],
    indices: &[u32],
) {
    if indices.is_empty() {
        return;
    }
    let vbuf = queue.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("weft-ui-vertices"),
        contents: bytemuck::cast_slice(vertices),
        usage: wgpu::BufferUsages::VERTEX,
    });
    let ibuf = queue.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("weft-ui-indices"),
        contents: bytemuck::cast_slice(indices),
        usage: wgpu::BufferUsages::INDEX,
    });
    pass.set_bind_group(1, &atlas.bind_group, &[]);
    pass.set_vertex_buffer(0, vbuf.slice(..));
    pass.set_index_buffer(ibuf.slice(..), wgpu::IndexFormat::Uint32);
    pass.draw_indexed(0..indices.len() as u32, 0, 0..1);
}
