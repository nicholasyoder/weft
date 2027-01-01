//! Glyph rasterization/atlas-packing/layout for the screen-space UI text
//! pass — kept hand-rolled on top of `fontdue` (which only rasterizes,
//! nothing more) rather than pulling in a full text-rendering framework
//! like `glyphon`, so the atlas/pipeline/draw-call integration stays in
//! this crate's existing style. See ADR-0014.

use crate::gpu::GpuQueue;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use engine_core::{Anchor, HudQuad, ViewportSize};
use fontdue::{Font, FontSettings};
use glam::Vec2;

use crate::error::RenderError;

/// The pixel size glyphs are rasterized at when building an atlas.
/// `Text.size` then scales the resulting quads geometrically at layout
/// time — no SDF, so quality softens the further a given `Text.size`
/// drifts from this base (an SDF atlas is a natural Tier 3 polish
/// upgrade, not built here).
const BASE_PX: f32 = 48.0;
const FIRST_CHAR: u32 = 0x20; // ' '
const LAST_CHAR: u32 = 0x7E; // '~': what every atlas has from the start.
/// An atlas's width with up to [`FEW`] characters besides those, and with
/// more.
const ATLAS_WIDTH: u32 = 512;
const WIDE_ATLAS: u32 = 4096;
const FEW: usize = 400;
/// The most characters besides those an atlas keeps: 4,096² has room for
/// them at `BASE_PX`. Past it, it's made again with what's on screen.
const MOST: usize = 4000;
const ATLAS_PADDING: u32 = 1;

/// The engine's embedded fallback font, used whenever a `Text` entity
/// doesn't name a custom font — see the `Text::font` doc comment. OFL
/// licensed; license text alongside it in `assets/fonts/`.
pub(crate) const DEFAULT_FONT_BYTES: &[u8] =
    include_bytes!("../assets/fonts/Inconsolata-Regular.ttf");

#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct UiVertex {
    pub position: [f32; 2],
    pub uv: [f32; 2],
    pub color: [f32; 4],
}

pub(crate) fn ui_vertex_layout() -> wgpu::VertexBufferLayout<'static> {
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<UiVertex>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &[
            wgpu::VertexAttribute {
                offset: 0,
                shader_location: 0,
                format: wgpu::VertexFormat::Float32x2,
            },
            wgpu::VertexAttribute {
                offset: std::mem::size_of::<[f32; 2]>() as wgpu::BufferAddress,
                shader_location: 1,
                format: wgpu::VertexFormat::Float32x2,
            },
            wgpu::VertexAttribute {
                offset: (std::mem::size_of::<[f32; 2]>() * 2) as wgpu::BufferAddress,
                shader_location: 2,
                format: wgpu::VertexFormat::Float32x4,
            },
        ],
    }
}

struct GlyphInfo {
    uv_min: [f32; 2],
    uv_max: [f32; 2],
    width: f32,
    height: f32,
    xmin: f32,
    ymin: f32,
    advance: f32,
}

/// Parses a font file's bytes.
pub(crate) fn parse(font_bytes: &[u8]) -> Result<Arc<Font>, RenderError> {
    Font::from_bytes(font_bytes, FontSettings::default())
        .map(Arc::new)
        .map_err(|e| RenderError::FontParseFailed(e.to_string()))
}

/// Whether `ch` has a place on screen: not a control character, nor one
/// that only tells a shaper how to treat its neighbours.
fn shows(ch: char) -> bool {
    !ch.is_control()
        && !matches!(ch, '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}' | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}')
}

/// What's drawn for a character no font has: a box, so it's seen to be
/// missing. Many fonts' own sign for it, the embedded one's too, is blank.
fn missing() -> (fontdue::Metrics, Vec<u8>) {
    let (width, height, line) = (18, 30, 3);
    let edge = |x, y| x < line || y < line || x >= width - line || y >= height - line;
    let pixels = (0..width * height).map(|i| edge(i % width, i / width));
    let metrics = fontdue::Metrics {
        xmin: 3,
        width,
        height,
        advance_width: BASE_PX / 2.0,
        ..fontdue::Metrics::default()
    };
    (metrics, pixels.map(|on| if on { 255 } else { 0 }).collect())
}

/// A font rasterized into a single-channel coverage-bitmap atlas covering
/// printable ASCII, and whatever else has been asked of it (ADR-0129): a
/// text with a new character makes the atlas again. Cached by content hash in
/// `UiResources::font_cache` exactly like `AssetCaches::texture_cache` caches
/// imported images — built lazily on first use of a `Text.font` hash, not
/// eagerly for every font a scene might ever reference.
pub(crate) struct GlyphAtlas {
    pub bind_group: wgpu::BindGroup,
    font: Arc<Font>,
    /// Asked for what `font` lacks.
    fallback: Arc<Font>,
    /// What it has besides printable ASCII.
    extra: BTreeSet<char>,
    glyphs: HashMap<char, GlyphInfo>,
    ascent: f32,
    line_height: f32,
}

impl GlyphAtlas {
    pub fn build(
        device: &wgpu::Device,
        queue: &GpuQueue,
        texture_bind_group_layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        (font, fallback): (Arc<Font>, Arc<Font>),
        extra: BTreeSet<char>,
    ) -> Self {
        let atlas_width = match extra.len() > FEW {
            true => WIDE_ATLAS,
            false => ATLAS_WIDTH,
        };

        struct Raster {
            ch: char,
            metrics: fontdue::Metrics,
            bitmap: Vec<u8>,
        }
        let rasters: Vec<Raster> = (FIRST_CHAR..=LAST_CHAR)
            .filter_map(char::from_u32)
            .chain(extra.iter().copied())
            .map(|ch| {
                let has = |f: &Font| f.lookup_glyph_index(ch) != 0;
                let (metrics, bitmap) = match (has(&font), has(&fallback)) {
                    (true, _) => font.rasterize(ch, BASE_PX),
                    (false, true) => fallback.rasterize(ch, BASE_PX),
                    (false, false) => missing(),
                };
                Raster {
                    ch,
                    metrics,
                    bitmap,
                }
            })
            .collect();

        // Simple shelf packing: a HUD's characters at one size are a
        // hundred small bitmaps or so, nowhere near enough to justify a
        // real bin-packer.
        let mut cursor_x = ATLAS_PADDING;
        let mut cursor_y = ATLAS_PADDING;
        let mut row_height = 0u32;
        let mut placements = Vec::with_capacity(rasters.len());
        for r in &rasters {
            let w = r.metrics.width as u32;
            let h = r.metrics.height as u32;
            if cursor_x + w + ATLAS_PADDING > atlas_width {
                cursor_x = ATLAS_PADDING;
                cursor_y += row_height + ATLAS_PADDING;
                row_height = 0;
            }
            placements.push((cursor_x, cursor_y));
            cursor_x += w + ATLAS_PADDING;
            row_height = row_height.max(h);
        }
        let atlas_height = (cursor_y + row_height + ATLAS_PADDING).max(1);

        let mut pixels = vec![0u8; (atlas_width * atlas_height) as usize];
        let mut glyphs = HashMap::with_capacity(rasters.len());
        for (r, &(x, y)) in rasters.iter().zip(placements.iter()) {
            let w = r.metrics.width as u32;
            let h = r.metrics.height as u32;
            for row in 0..h {
                let src_start = (row * w) as usize;
                let dst_start = ((y + row) * atlas_width + x) as usize;
                pixels[dst_start..dst_start + w as usize]
                    .copy_from_slice(&r.bitmap[src_start..src_start + w as usize]);
            }
            glyphs.insert(
                r.ch,
                GlyphInfo {
                    uv_min: [
                        x as f32 / atlas_width as f32,
                        y as f32 / atlas_height as f32,
                    ],
                    uv_max: [
                        (x + w) as f32 / atlas_width as f32,
                        (y + h) as f32 / atlas_height as f32,
                    ],
                    width: w as f32,
                    height: h as f32,
                    xmin: r.metrics.xmin as f32,
                    ymin: r.metrics.ymin as f32,
                    advance: r.metrics.advance_width,
                },
            );
        }

        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("weft-glyph-atlas"),
            size: wgpu::Extent3d {
                width: atlas_width,
                height: atlas_height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(atlas_width),
                rows_per_image: Some(atlas_height),
            },
            wgpu::Extent3d {
                width: atlas_width,
                height: atlas_height,
                depth_or_array_layers: 1,
            },
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("weft-glyph-atlas-bind-group"),
            layout: texture_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
                // Binding 2 (Phase 2's metallic-roughness slot) is unused
                // by the UI pass — `texture_bind_group_layout` is shared
                // with the 3D pass, so a bind group built against it still
                // needs an entry satisfying every layout binding. Reusing
                // the glyph atlas view itself is harmless: `ui_shader.wgsl`
                // never declares or reads this binding.
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                // Binding 3 (Phase 3's normal-map slot) is likewise unused
                // by the UI pass — same reasoning as binding 2 above.
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                // Binding 4 (ADR-0037's emissive slot), likewise unused.
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                // Binding 5 (ADR-0043's occlusion slot), likewise unused.
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
            ],
        });

        let line_metrics = font
            .horizontal_line_metrics(BASE_PX)
            .unwrap_or(fontdue::LineMetrics {
                ascent: BASE_PX * 0.8,
                descent: -BASE_PX * 0.2,
                line_gap: 0.0,
                new_line_size: BASE_PX,
            });

        Self {
            bind_group,
            font,
            fallback,
            extra,
            glyphs,
            ascent: line_metrics.ascent,
            line_height: line_metrics.new_line_size,
        }
    }

    /// Makes the atlas again if `texts` have a character it doesn't.
    pub fn cover<'a>(
        &mut self,
        device: &wgpu::Device,
        queue: &GpuQueue,
        texture_bind_group_layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        texts: impl Iterator<Item = &'a str>,
    ) {
        let asked: BTreeSet<char> = texts
            .flat_map(str::chars)
            .filter(|ch| !(FIRST_CHAR..=LAST_CHAR).contains(&u32::from(*ch)) && shows(*ch))
            .collect();
        if asked.is_subset(&self.extra) {
            return;
        }
        let mut extra = asked.clone();
        extra.extend(&self.extra);
        if extra.len() > MOST {
            extra = asked.into_iter().take(MOST).collect();
        }
        let fonts = (self.font.clone(), self.fallback.clone());
        *self = Self::build(
            device,
            queue,
            texture_bind_group_layout,
            sampler,
            fonts,
            extra,
        );
    }
}

/// Lays out `content` at `size` pixels tall, appending one textured quad
/// per visible glyph to `vertices`/`indices` in pixels from the screen's
/// top left corner. The block hangs from `anchor` and is moved by `offset`
/// (ADR-0123); each line is placed across by its own width, so the lines of
/// a right-anchored block end together. `'\n'` starts a new line; no
/// word-wrapping.
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout(
    atlas: &GlyphAtlas,
    content: &str,
    viewport: ViewportSize,
    anchor: Anchor,
    offset: Vec2,
    size: f32,
    color: [f32; 4],
    vertices: &mut Vec<UiVertex>,
    indices: &mut Vec<u32>,
) {
    let scale = size / BASE_PX;
    let line_height = atlas.line_height * scale;
    let height = content.split('\n').count() as f32 * line_height;
    let mut pen_y = anchor.place(viewport, Vec2::new(0.0, height), offset).y;
    for line in content.split('\n') {
        let glyphs = || line.chars().filter_map(|ch| atlas.glyphs.get(&ch));
        let width = glyphs().map(|g| g.advance * scale).sum();
        let mut pen_x = anchor.place(viewport, Vec2::new(width, height), offset).x;
        for glyph in glyphs() {
            if glyph.width > 0.0 && glyph.height > 0.0 {
                let x = pen_x + glyph.xmin * scale;
                let y = pen_y + (atlas.ascent - glyph.ymin) * scale - glyph.height * scale;
                push_quad(
                    Vec2::new(x, y),
                    Vec2::new(glyph.width * scale, glyph.height * scale),
                    (glyph.uv_min, glyph.uv_max),
                    color,
                    vertices,
                    indices,
                );
            }
            pen_x += glyph.advance * scale;
        }
        pen_y += line_height;
    }
}

/// Appends a flat quad (ADR-0123).
pub(crate) fn quad(
    quad: &HudQuad,
    viewport: ViewportSize,
    vertices: &mut Vec<UiVertex>,
    indices: &mut Vec<u32>,
) {
    let size = Vec2::new(quad.width, quad.height);
    let at = quad.anchor.place(viewport, size, Vec2::new(quad.x, quad.y));
    let [r, g, b] = quad.color;
    let flat = ([-1.0; 2], [-1.0; 2]);
    push_quad(at, size, flat, [r, g, b, quad.alpha], vertices, indices);
}

fn push_quad(
    min: Vec2,
    size: Vec2,
    (uv_min, uv_max): ([f32; 2], [f32; 2]),
    color: [f32; 4],
    vertices: &mut Vec<UiVertex>,
    indices: &mut Vec<u32>,
) {
    let base = vertices.len() as u32;
    let max = min + size;
    vertices.extend(
        [
            ([min.x, min.y], [uv_min[0], uv_min[1]]),
            ([max.x, min.y], [uv_max[0], uv_min[1]]),
            ([max.x, max.y], [uv_max[0], uv_max[1]]),
            ([min.x, max.y], [uv_min[0], uv_max[1]]),
        ]
        .map(|(position, uv)| UiVertex {
            position,
            uv,
            color,
        }),
    );
    indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
}
