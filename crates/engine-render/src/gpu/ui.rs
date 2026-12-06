use super::pipelines::build_pipeline;
use super::RenderContext;
use crate::text;

pub(super) struct TextDrawable {
    pub(super) content: String,
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) size: f32,
    pub(super) color: [f32; 4],
    pub(super) font: Option<String>,
}

impl RenderContext {
    /// The UI/text pipeline variant: alpha-blended (the 3D pipeline never
    /// blends — `blend: None` there), with no depth attachment at all. It
    /// draws in its own pass after tone mapping, straight onto the output
    /// target, so HUD text always lands on top of the 3D scene and its
    /// colors are never run through the tone-map curve.
    pub(super) fn ui_pipeline_for(&mut self, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
        let device = &self.core.device;
        let shader = &self.ui_shader;
        let pipeline_layout = &self.ui_pipeline_layout;
        self.ui_pipelines
            .entry(format)
            .or_insert_with(|| {
                build_pipeline(
                    device,
                    "weft-ui-pipeline",
                    pipeline_layout,
                    shader,
                    "vs_main",
                    "fs_main",
                    text::ui_vertex_layout(),
                    format,
                    Some(wgpu::BlendState::ALPHA_BLENDING),
                    None,
                    None,
                    1,
                    false,
                )
            })
            .clone()
    }
}
