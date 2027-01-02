//! What's drawn over the finished opaque scene (ADR-0107): `"blend"`
//! meshes and the particles that need it (ADR-0108), sorted back to front,
//! after ambient occlusion and before bloom. A frame with none of them
//! makes no list, and is drawn as if this didn't exist.
//!
//! The list is made on the CPU however the frame's opaque meshes are
//! culled, since drawing it in order takes one draw after another. Its
//! shaders may read the scene behind them: its depth in metres, and its
//! color, copied again between two of them that overlap.

use std::collections::HashMap;

use glam::{Mat4, Vec3};

use super::combustion::{FireDraw, Fires};
use super::extract::{ExtractedParticles, ExtractedScene};
use super::frame::{bind_mesh_draw, lod_select, PassState};
use super::lighting::LightingBindings;
use super::liquid::LiquidView;
use super::liquid_draw::{LiquidDraw, LiquidRenderer, Look};
use super::pipelines::{
    build_pipeline, fullscreen_pipeline, skinned_vertex_layout, vertex_layout, IndirectTarget,
    Overrides,
};
use super::post::FrameTargets;
use super::resources::SharedResources;
use super::ribbons::{RibbonVertex, VERTEX_ATTRIBUTES as RIBBON_ATTRIBUTES};
use super::timing::{GpuTimer, Mark};
use super::uniforms::SeeThroughParticle;
use super::water::{StreamDraw, WaterDraw, WaterRenderer};
use super::{GpuQueue, HDR_FORMAT};
use crate::batch::{
    frustum_planes, DrawBuffers, DrawKey, FrameDraws, PassStats, ViewUniform, WindFrame,
    WorldBounds,
};
use crate::drawables::{count_view, encode_visible, DrawableCache, LodEye, MainPass, INDEX_MASK};
use crate::sway::sway_vertex_layout;

/// Metres, `f32`, as ambient occlusion's.
const SCENE_DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;

/// The most times a frame copies the scene's color. Past it the farthest
/// surfaces go without what was drawn just behind them, and the nearest
/// keep theirs.
const MAX_COLOR_COPIES: usize = 8;

/// One thing to draw: a mesh's side, or a particle.
struct Item {
    /// Its center's distance along the view direction.
    depth: f32,
    /// From the camera to its center.
    way: Vec3,
    /// Where it is in the frame: `[min x, min y, max x, max y]` in clip
    /// space over `w`, at least as large as it.
    rect: [f32; 4],
    what: What,
}

#[derive(Clone, Copy, PartialEq)]
enum What {
    Mesh {
        drawable: usize,
        /// Its visible-list entry in the frame's tables.
        entry: u32,
        /// The face culled: a double-sided mesh is two items, its back
        /// faces and then its front ones.
        cull: wgpu::Face,
    },
    /// An instance of `ExtractedParticles` and its batch.
    Particle { instance: u32, batch: u32 },
    /// One of the scene's waters (ADR-0111), and what's between its
    /// surface and a camera under it.
    Water { index: usize },
    /// One of its streams (ADR-0113).
    Stream { index: usize },
    /// One of its ribbons (ADR-0114).
    Ribbon { index: usize },
    /// A liquid in three dimensions: its water's fall, or a box of it.
    Liquid(Liquid),
    /// A box of burning gas (ADR-0130).
    Fire { index: usize },
}

#[derive(Clone, Copy, PartialEq)]
enum Liquid {
    Foot { water: usize },
    Box { index: usize },
}

/// What a frame's pass reads of the scene behind it, which its targets
/// must then allow.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct SceneReads {
    pub(super) depth: bool,
    pub(super) color: bool,
}

/// A frame's see-through things, back to front.
pub(super) struct SeeThroughList {
    items: Vec<Item>,
    /// The items before which the scene's color is copied.
    copies: Vec<usize>,
    /// The fires that go over the view models, farthest first.
    foreground: Vec<usize>,
    pub(super) reads: SceneReads,
    /// What the meshes add to the camera's counts.
    stats: PassStats,
}

/// The camera as the list is made from it.
struct Eye {
    position: Vec3,
    forward: Vec3,
    view_proj: Mat4,
}

impl Eye {
    fn depth(&self, p: Vec3) -> f32 {
        (p - self.position).dot(self.forward)
    }

    /// The rectangle around a sphere in clip space over `w`; the whole
    /// frame when it reaches the camera's plane.
    fn rect(&self, (center, radius): (Vec3, f32)) -> [f32; 4] {
        let nearest = self.depth(center) - radius;
        if nearest.is_nan() || nearest <= 1e-3 {
            return WHOLE_FRAME;
        }
        let clip = self.view_proj * center.extend(1.0);
        // A metre across the view at the sphere's nearest, in either axis.
        let scale = |row: usize| self.view_proj.row(row).truncate().length() * radius / nearest;
        // The center's own place moves as the sphere comes nearer.
        let (x, y) = (clip.x / clip.w, clip.y / clip.w);
        let (sx, sy) = (scale(0) * (1.0 + x.abs()), scale(1) * (1.0 + y.abs()));
        [x - sx, y - sy, x + sx, y + sy]
    }

    /// The rectangle around a mesh: where its sphere's and its box's meet,
    /// tighter than either, so panes side by side in a wall needn't count
    /// as in front of each other.
    fn mesh_rect(&self, bounds: &WorldBounds) -> [f32; 4] {
        let [mut x0, mut y0, mut x1, mut y1] = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for corner in 0..8 {
            let side = |bit: u32| if corner >> bit & 1 == 1 { 1.0 } else { -1.0 };
            let p = bounds.center + bounds.extents * Vec3::new(side(0), side(1), side(2));
            let clip = self.view_proj * p.extend(1.0);
            if clip.w.is_nan() || clip.w <= 1e-3 {
                return self.rect(bounds.sphere);
            }
            let (x, y) = (clip.x / clip.w, clip.y / clip.w);
            (x0, y0) = (x0.min(x), y0.min(y));
            (x1, y1) = (x1.max(x), y1.max(y));
        }
        let sphere = self.rect(bounds.sphere);
        [
            x0.max(sphere[0]),
            y0.max(sphere[1]),
            x1.min(sphere[2]),
            y1.min(sphere[3]),
        ]
    }
}

const WHOLE_FRAME: [f32; 4] = [
    f32::NEG_INFINITY,
    f32::NEG_INFINITY,
    f32::INFINITY,
    f32::INFINITY,
];

fn overlap(a: &[f32; 4], b: &[f32; 4]) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

impl SeeThroughList {
    /// The frame's see-through meshes in view, at the levels of detail
    /// seen, and, when there's any of them or a particle needs the pass,
    /// every live particle. `None` for nothing to draw.
    pub(super) fn of(
        cache: &DrawableCache,
        scene: &ExtractedScene,
        secondary: bool,
    ) -> Option<Self> {
        let tables = cache.tables.as_ref().expect("built by frame_tables");
        let particles = &scene.particles;
        let particles_need = particles.batches.iter().any(|b| b.mode.needs_see_through());
        let waters: Vec<usize> = (0..scene.waters.len())
            .filter(|&i| {
                // Live water is out of its volume too.
                let live = scene.live.as_ref().is_some_and(|l| l.water == i);
                live || scene.waters[i].in_view(scene.view_proj)
            })
            .collect();
        let streams: Vec<usize> = (0..scene.streams.len())
            .filter(|&i| scene.streams[i].in_view(scene.view_proj))
            .collect();
        let others = !(waters.is_empty()
            && streams.is_empty()
            && scene.ribbons.is_empty()
            && scene.boxes.is_empty()
            && scene.fires.is_empty());
        if tables.see_through.is_empty() && !particles_need && !others {
            return None;
        }
        let eye = Eye {
            position: scene.camera_pos,
            forward: Vec3::from_slice(&scene.lights.uniforms.shadow_forward[..3]),
            view_proj: scene.view_proj,
        };
        let lod_eye = LodEye {
            points: vec![scene.camera_pos],
            scale: scene.lod_scale,
            fade: true,
            limit: f32::INFINITY,
        };
        let planes = frustum_planes(scene.view_proj);
        let in_view = |b: &WorldBounds| b.in_frustum(&planes);

        let mut items = Vec::new();
        let mut reads = SceneReads::default();
        let mut seen = Vec::new();
        let mut candidates = 0;
        for &i in &tables.see_through {
            let i = i as usize;
            let d = &cache.drawables[i];
            candidates += u32::from(d.level == 0);
            let Some(fade) = lod_select(&tables.lod[i], &lod_eye) else {
                continue;
            };
            if !tables.bounds[i].as_ref().is_none_or(in_view) {
                continue;
            }
            let first = seen.len();
            match &tables.cluster[i] {
                None => seen.push(encode_visible(i, fade)),
                Some(cluster) => cluster.expand(&lod_eye, &in_view, &mut seen),
            }
            for &entry in &seen[first..] {
                let bounds = match &tables.cluster[i] {
                    None => tables.bounds[i],
                    Some(c) => c
                        .bounds
                        .as_ref()
                        .map(|b| b[((entry & INDEX_MASK) - c.first) as usize]),
                };
                let origin = || {
                    let m = tables.template.models[(entry & INDEX_MASK) as usize];
                    Vec3::new(m[3][0], m[3][1], m[3][2])
                };
                let center = bounds.map_or_else(origin, |b| b.center);
                let depth = eye.depth(center);
                let rect = bounds.map_or(WHOLE_FRAME, |b| eye.mesh_rect(&b));
                let sides: &[wgpu::Face] = match d.double_sided {
                    true => &[wgpu::Face::Front, wgpu::Face::Back],
                    false => &[wgpu::Face::Back],
                };
                items.extend(sides.iter().map(|&cull| Item {
                    depth,
                    way: center - eye.position,
                    rect,
                    what: What::Mesh {
                        drawable: i,
                        entry,
                        cull,
                    },
                }));
            }
            if seen.len() > first && d.transmission() > 0.0 {
                reads = SceneReads {
                    depth: true,
                    color: true,
                };
            }
        }
        if items.is_empty() && !particles_need && !others {
            return None;
        }
        for (batch, b) in particles.batches.iter().enumerate() {
            reads.depth |= b.mode.soft_distance > 0.0;
            items.extend(b.range.clone().map(|instance| {
                let [x, y, z, size] = particles.instances[instance as usize].center_size;
                let center = Vec3::new(x, y, z);
                Item {
                    depth: eye.depth(center),
                    way: center - eye.position,
                    // A square's corners are √2 of its half width away.
                    rect: eye.rect((center, size * 0.71)),
                    what: What::Particle {
                        instance,
                        batch: batch as u32,
                    },
                }
            }));
        }
        for (index, ribbon) in scene.ribbons.iter().enumerate() {
            reads.depth |= ribbon.soft;
            let (center, _) = ribbon.sphere;
            items.push(Item {
                depth: eye.depth(center),
                way: center - eye.position,
                rect: eye.rect(ribbon.sphere),
                what: What::Ribbon { index },
            });
        }
        for (index, b) in scene.boxes.iter().enumerate() {
            let center = b.center();
            let radius = Vec3::from(b.it.size).length() * 0.5;
            items.push(Item {
                depth: eye.depth(center),
                way: center - eye.position,
                rect: eye.rect((center, radius)),
                what: What::Liquid(Liquid::Box { index }),
            });
        }
        // Without a view model in view, one that goes over them is like any
        // other. In a secondary view (e.g. a PiP scope), skip view-model
        // foreground fires altogether.
        let held = !secondary
            && scene.view_models.is_some()
            && (!tables.view_models.is_empty() || !scene.optics.is_empty());
        let mut foreground = Vec::new();
        for (index, fire) in scene.fires.iter().enumerate() {
            if secondary && fire.it.over_view_models {
                continue;
            }
            reads.depth = true;
            if held && fire.it.over_view_models {
                foreground.push((eye.depth(fire.sphere().0), index));
                continue;
            }
            let sphere = fire.sphere();
            items.push(Item {
                depth: eye.depth(sphere.0),
                way: sphere.0 - eye.position,
                rect: eye.rect(sphere),
                what: What::Fire { index },
            });
        }
        foreground.sort_by(|a, b| b.0.total_cmp(&a.0));
        // Farthest first; what's as far as another stays in entity order.
        items.sort_by(|a, b| b.depth.total_cmp(&a.depth));
        // A surface of water lies between what's over it and what's under,
        // however far off either is: what's across it from the camera is
        // drawn before it, and the rest after.
        if !(waters.is_empty() && streams.is_empty() && scene.boxes.is_empty()) {
            reads = SceneReads {
                depth: true,
                color: true,
            };
        }
        // Streams go first of all and hide what's behind them: then a lake
        // mirrors the fall that runs into it, and the spray that stands
        // before it is drawn over it. They don't show in each other.
        let mut streams: Vec<(f32, usize)> = streams
            .into_iter()
            .map(|i| (eye.depth(scene.streams[i].bounds().center), i))
            .collect();
        streams.sort_by(|a, b| b.0.total_cmp(&a.0));
        let running = streams.into_iter().map(|(depth, index)| Item {
            depth,
            way: Vec3::ZERO,
            rect: WHOLE_FRAME,
            what: What::Stream { index },
        });
        items = running.chain(items).collect();
        let mut waters: Vec<(f32, usize)> = waters
            .into_iter()
            .map(|i| (eye.depth(scene.waters[i].center), i))
            .collect();
        waters.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (depth, index) in waters {
            let water = &scene.waters[index];
            let (mut ordered, beside): (Vec<Item>, Vec<Item>) =
                items.into_iter().partition(|item| match item.what {
                    What::Water { .. } | What::Stream { .. } => true,
                    // On the surface: after it from above, and seen through
                    // it from under.
                    What::Ribbon { index } if scene.ribbons[index].on_water => {
                        eye.position.y < water.center.y
                    }
                    _ => !water.beside(eye.position, eye.position + item.way),
                });
            ordered.push(Item {
                depth,
                way: water.center - eye.position,
                rect: WHOLE_FRAME,
                what: What::Water { index },
            });
            // What falls into it, over it: they're one surface.
            let foot = scene.live.as_ref();
            if foot.is_some_and(|l| l.water == index && l.has_foot()) {
                ordered.push(Item {
                    depth,
                    way: water.center - eye.position,
                    rect: WHOLE_FRAME,
                    what: What::Liquid(Liquid::Foot { water: index }),
                });
            }
            ordered.extend(beside);
            items = ordered;
        }

        let copies = match reads.color {
            true => color_copies(&items, |i| {
                let d = &cache.drawables[i];
                (d.transmission() > 0.0, d.thickness() > 0.0)
            }),
            false => Vec::new(),
        };
        let count = count_view(&seen, &tables.level, &tables.span, &tables.owners);
        Some(Self {
            items,
            copies,
            foreground: foreground.into_iter().map(|(_, i)| i).collect(),
            reads,
            stats: PassStats {
                instances: seen.len() as u32,
                culled: candidates.saturating_sub(count.entities),
                levels: count.levels,
                faded: count.faded,
                ..PassStats::default()
            },
        })
    }
}

/// Before which of `items` the scene's color is copied: the first clear
/// one, and each later one that something drawn since the last copy lies
/// behind, at most `MAX_COLOR_COPIES` in all, the nearest of them.
/// `clear` tells of a drawable whether it lets the scene through, and
/// whether it has a thickness: the far side of one without is the same
/// surface from within, which isn't seen through itself. Water always has
/// one of its own, over that many.
fn color_copies(items: &[Item], clear: impl Fn(usize) -> (bool, bool)) -> Vec<usize> {
    let wanted = |skip: usize| {
        let mut copies = Vec::new();
        let mut drawn: Vec<&Item> = Vec::new();
        let mut skipped = 0;
        for (k, item) in items.iter().enumerate() {
            if let What::Water { .. } | What::Liquid(_) = item.what {
                copies.push(k);
                drawn.clear();
            }
            // The streams share one: they're all there is yet.
            if matches!(item.what, What::Stream { .. }) && k == 0 {
                copies.push(k);
            }
            if let What::Mesh {
                drawable, entry, ..
            } = item.what
            {
                let (is_clear, solid) = clear(drawable);
                let own = |other: &Item| {
                    !solid && matches!(other.what, What::Mesh { entry: e, .. } if e == entry)
                };
                if is_clear
                    && (copies.is_empty() && skipped == 0
                        || drawn
                            .iter()
                            .any(|other| overlap(&other.rect, &item.rect) && !own(other)))
                {
                    if skipped < skip && !copies.is_empty() {
                        skipped += 1;
                    } else {
                        copies.push(k);
                        drawn.clear();
                    }
                }
            }
            drawn.push(item);
        }
        copies
    };
    let waters = items
        .iter()
        .filter(|i| matches!(i.what, What::Water { .. } | What::Liquid(_)));
    let running = matches!(items.first(), Some(i) if matches!(i.what, What::Stream { .. }));
    let most = MAX_COLOR_COPIES + waters.count() + usize::from(running);
    // A copy left out may be wanted by more of what follows, so leave out
    // more until few enough are left.
    let mut skip = 0;
    loop {
        let copies = wanted(skip);
        match copies.len().checked_sub(most) {
            None | Some(0) => return copies,
            Some(over) => skip += over,
        }
    }
}

/// One draw of the pass.
enum Draw {
    Mesh {
        key: DrawKey,
        instances: std::ops::Range<u32>,
    },
    Particles {
        /// The batch whose bind group it draws with.
        batch: usize,
        instances: std::ops::Range<u32>,
    },
    Water(WaterDraw),
    Stream(StreamDraw),
    Liquid(Box<LiquidDraw>),
    Fire(Box<FireDraw>),
    /// Vertices of the frame's ribbons.
    Ribbon(std::ops::Range<u32>),
}

/// A frame's pass, ready to record: its draws, each after whether the
/// scene's color is copied first, and what they bind.
pub(super) struct SeeThroughDraws {
    draws: Vec<(bool, Draw)>,
    /// Group 0 of the meshes.
    bind_group: Option<wgpu::BindGroup>,
    view: u32,
    /// The lighting group with the scene behind.
    lights: wgpu::BindGroup,
    particles: Option<(wgpu::Buffer, Vec<wgpu::BindGroup>, wgpu::RenderPipeline)>,
    ribbons: Option<(wgpu::Buffer, wgpu::BindGroup, wgpu::RenderPipeline)>,
    reads: SceneReads,
    /// The fires that go over the view models, and the lighting group with
    /// those's depth.
    foreground: Option<(Vec<FireDraw>, wgpu::BindGroup)>,
}

impl SeeThroughDraws {
    /// Whether anything goes over the view models.
    pub(super) fn has_foreground(&self) -> bool {
        self.foreground.is_some()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct PipelineKey {
    skinned: bool,
    cull: wgpu::Face,
    faded: bool,
    sway: bool,
    samples: u32,
    haze: bool,
    clustered: bool,
}

/// The copies of the scene behind, each the frame's size when it's read
/// and one texel otherwise.
struct SceneCopies {
    size: (u32, u32),
    color: wgpu::Texture,
    depth: wgpu::TextureView,
    reads: SceneReads,
    /// The scene's depth again with water's surface in it, where there's
    /// liquid.
    with_water: Option<wgpu::TextureView>,
    /// The bind group the depth is made with, and the depth buffer it's of.
    depth_source: Option<(wgpu::TextureView, wgpu::BindGroup)>,
    /// The view models' depth, and the bind group it's made with, where a
    /// fire goes over them.
    held: Option<(wgpu::TextureView, wgpu::BindGroup)>,
}

/// What the pass draws with, built by the first frame that has one.
struct Built {
    /// The lighting group's layout with the scene behind (bindings 12 and
    /// 13), read in the vertex stage too, where particles are lit.
    lights_layout: wgpu::BindGroupLayout,
    shader: wgpu::ShaderModule,
    layout: wgpu::PipelineLayout,
    skinned_shader: wgpu::ShaderModule,
    skinned_layout: wgpu::PipelineLayout,
    particle_layout: wgpu::PipelineLayout,
    meshes: HashMap<PipelineKey, wgpu::RenderPipeline>,
    /// By sample count and haze.
    particles: HashMap<(u32, bool), wgpu::RenderPipeline>,
    ribbons: HashMap<(u32, bool), wgpu::RenderPipeline>,
    /// The depth pass's, by whether the depth buffer is multisampled.
    scene_depth: [(wgpu::BindGroupLayout, wgpu::RenderPipeline); 2],
    near_far: wgpu::Buffer,
    /// The same of the view models.
    held_near_far: wgpu::Buffer,
    copies: Option<SceneCopies>,
    /// Once there's water.
    water: Option<WaterRenderer>,
    /// Once there's liquid.
    liquid: Option<LiquidRenderer>,
}

#[derive(Default)]
pub(super) struct SeeThrough {
    /// What draws the scene's live water this frame.
    pub(super) river: Option<super::rivers::RiverDraw>,
    /// The liquids it has: its fall's foot, and the scene's boxes'.
    pub(super) foot: Option<LiquidView>,
    pub(super) boxes: Vec<LiquidView>,
    built: Option<Built>,
    buffers: Option<DrawBuffers>,
    instances: Option<wgpu::Buffer>,
    ribbons: Option<wgpu::Buffer>,
}

/// Over what's behind, by a color already times its coverage; an additive
/// particle covers nothing. The target's alpha stays 1.
pub(super) const OVER: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::Zero,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    },
};

const DEPTH_TEST: Option<(bool, wgpu::CompareFunction)> =
    Some((false, wgpu::CompareFunction::Less));

impl Built {
    fn new(
        device: &wgpu::Device,
        shared: &SharedResources,
        particle_layout: &wgpu::BindGroupLayout,
    ) -> Self {
        let texture = |binding, filterable| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let mut entries =
            super::lighting::layout_entries(wgpu::ShaderStages::VERTEX_FRAGMENT).to_vec();
        entries.extend([texture(12, true), texture(13, false)]);
        let lights_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("weft-see-through-lights-layout"),
            entries: &entries,
        });
        let module = |label, source: String| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            })
        };
        let see_through = include_str!("../see_through.wgsl");
        let shader = module(
            "weft-see-through-shader",
            [
                include_str!("../draw_bindings.wgsl"),
                include_str!("../shader.wgsl"),
                include_str!("../pbr_fragment.wgsl"),
                &see_through.replace("@group(LIGHTS_GROUP)", "@group(2)"),
                include_str!("../see_through_particles.wgsl"),
                include_str!("../ribbon.wgsl"),
            ]
            .concat(),
        );
        let skinned_shader = module(
            "weft-skinned-see-through-shader",
            [
                include_str!("../draw_bindings.wgsl"),
                include_str!("../skinned_shader.wgsl"),
                include_str!("../skin.wgsl"),
                include_str!("../pbr_fragment.wgsl"),
                &see_through.replace("@group(LIGHTS_GROUP)", "@group(3)"),
            ]
            .concat(),
        );
        let layout = |groups: &[Option<&wgpu::BindGroupLayout>]| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-see-through-pipeline-layout"),
                bind_group_layouts: groups,
                immediate_size: 0,
            })
        };
        let scene_depth = [false, true].map(|multisampled| {
            let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("weft-scene-depth-layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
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
                            sample_type: wgpu::TextureSampleType::Depth,
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled,
                        },
                        count: None,
                    },
                ],
            });
            let ty = match multisampled {
                false => "texture_depth_2d",
                true => "texture_depth_multisampled_2d",
            };
            let pipeline = fullscreen_pipeline(
                device,
                "weft-scene-depth-pipeline",
                &layout(&[Some(&bind_layout)]),
                &module(
                    "weft-scene-depth-shader",
                    include_str!("../scene_depth.wgsl")
                        .replace("var depth: DEPTH_TEXTURE", &format!("var depth: {ty}")),
                ),
                "fs_scene_depth",
                SCENE_DEPTH_FORMAT,
                None,
                None,
                1,
                IndirectTarget::None,
            );
            (bind_layout, pipeline)
        });
        let near_far = || {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("weft-scene-depth-near-far"),
                size: 16,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        Self {
            shader,
            skinned_shader,
            layout: layout(&[
                Some(&shared.draw_layout),
                Some(&shared.texture_layout),
                Some(&lights_layout),
            ]),
            skinned_layout: layout(&[
                Some(&shared.draw_layout),
                Some(&shared.texture_layout),
                Some(&shared.joint_layout),
                Some(&lights_layout),
            ]),
            particle_layout: layout(&[Some(particle_layout), None, Some(&lights_layout)]),
            lights_layout,
            meshes: HashMap::new(),
            particles: HashMap::new(),
            ribbons: HashMap::new(),
            scene_depth,
            near_far: near_far(),
            held_near_far: near_far(),
            copies: None,
            water: None,
            liquid: None,
        }
    }

    fn mesh_pipeline(&mut self, device: &wgpu::Device, key: PipelineKey) -> wgpu::RenderPipeline {
        if let Some(pipeline) = self.meshes.get(&key) {
            return pipeline.clone();
        }
        let (shader, layout, vertex) = match key.skinned {
            false => (&self.shader, &self.layout, vertex_layout()),
            true => (
                &self.skinned_shader,
                &self.skinned_layout,
                skinned_vertex_layout(),
            ),
        };
        let pipeline = build_pipeline(
            device,
            "weft-see-through-pipeline",
            layout,
            shader,
            match key.sway {
                true => "vs_main_sway",
                false => "vs_main",
            },
            match key.faded {
                true => "fs_see_through_faded",
                false => "fs_see_through",
            },
            &[Some(vertex), key.sway.then(sway_vertex_layout)],
            HDR_FORMAT,
            Some(OVER),
            Some(key.cull),
            DEPTH_TEST,
            key.samples,
            Overrides {
                haze: key.haze,
                wind: key.sway,
                see_through: true,
                clustered: key.clustered,
                ..Overrides::default()
            },
        );
        self.meshes.insert(key, pipeline.clone());
        pipeline
    }

    fn particle_pipeline(&mut self, device: &wgpu::Device, pass: MainPass) -> wgpu::RenderPipeline {
        let (shader, layout) = (&self.shader, &self.particle_layout);
        self.particles
            .entry((pass.samples, pass.haze))
            .or_insert_with(|| {
                const ATTRIBUTES: [wgpu::VertexAttribute; 4] = wgpu::vertex_attr_array![
                    0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4
                ];
                build_pipeline(
                    device,
                    "weft-see-through-particle-pipeline",
                    layout,
                    shader,
                    "vs_particle",
                    "fs_particle",
                    &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<SeeThroughParticle>() as u64,
                        step_mode: wgpu::VertexStepMode::Instance,
                        attributes: &ATTRIBUTES,
                    })],
                    HDR_FORMAT,
                    Some(OVER),
                    None,
                    DEPTH_TEST,
                    pass.samples,
                    Overrides {
                        haze: pass.haze,
                        ..Overrides::default()
                    },
                )
            })
            .clone()
    }

    fn ribbon_pipeline(&mut self, device: &wgpu::Device, pass: MainPass) -> wgpu::RenderPipeline {
        let (shader, layout) = (&self.shader, &self.particle_layout);
        self.ribbons
            .entry((pass.samples, pass.haze))
            .or_insert_with(|| {
                build_pipeline(
                    device,
                    "weft-ribbon-pipeline",
                    layout,
                    shader,
                    "vs_ribbon",
                    "fs_ribbon",
                    &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<RibbonVertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &RIBBON_ATTRIBUTES,
                    })],
                    HDR_FORMAT,
                    Some(OVER),
                    None,
                    DEPTH_TEST,
                    pass.samples,
                    Overrides {
                        haze: pass.haze,
                        ..Overrides::default()
                    },
                )
            })
            .clone()
    }

    /// A second depth for the copies, with water's surface in it.
    fn ensure_with_water(&mut self, device: &wgpu::Device) {
        let copies = self.copies.as_mut().expect("ensured");
        let depth = &copies.depth;
        copies
            .with_water
            .get_or_insert_with(|| another_depth(device, "weft-scene-depth-with-water", depth));
    }

    /// One for the view models', made from `targets`' once they're drawn.
    fn ensure_held(&mut self, device: &wgpu::Device, targets: &FrameTargets) {
        let (near_far, copies) = (&self.held_near_far, self.copies.as_mut().expect("ensured"));
        let layout = &self.scene_depth[usize::from(targets.msaa_view.is_some())].0;
        let depth = &copies.depth;
        copies.held.get_or_insert_with(|| {
            (
                another_depth(device, "weft-view-model-depth", depth),
                depth_source(device, layout, near_far, &targets.depth_view),
            )
        });
    }

    /// The copies for a frame of `targets`, kept while its size and what's
    /// read fit.
    fn ensure_copies(&mut self, device: &wgpu::Device, targets: &FrameTargets, reads: SceneReads) {
        let size = targets.size();
        let fits = self.copies.as_ref().is_some_and(|c| {
            c.size == size && (c.reads.color || !reads.color) && (c.reads.depth || !reads.depth)
        });
        if !fits {
            let make = |label, format, whole: bool, usage| {
                let (width, height) = if whole { size } else { (1, 1) };
                device.create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | usage,
                    view_formats: &[],
                })
            };
            let color = wgpu::TextureUsages::COPY_DST;
            let depth = wgpu::TextureUsages::RENDER_ATTACHMENT;
            self.copies = Some(SceneCopies {
                size,
                color: make("weft-scene-color", HDR_FORMAT, reads.color, color),
                depth: make("weft-scene-depth", SCENE_DEPTH_FORMAT, reads.depth, depth)
                    .create_view(&wgpu::TextureViewDescriptor::default()),
                reads,
                with_water: None,
                depth_source: None,
                held: None,
            });
        }
        let copies = self.copies.as_mut().expect("made above");
        let stale = copies
            .depth_source
            .as_ref()
            .is_none_or(|(of, _)| *of != targets.depth_view);
        if reads.depth && stale {
            let layout = &self.scene_depth[usize::from(targets.msaa_view.is_some())].0;
            let group = depth_source(device, layout, &self.near_far, &targets.depth_view);
            copies.held = None;
            copies.depth_source = Some((targets.depth_view.clone(), group));
        }
    }
}

/// Another texture like the scene's `depth` in metres.
fn another_depth(
    device: &wgpu::Device,
    label: &str,
    depth: &wgpu::TextureView,
) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: depth.texture().size(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: SCENE_DEPTH_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

/// What a depth buffer is turned into metres with.
fn depth_source(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    near_far: &wgpu::Buffer,
    depth: &wgpu::TextureView,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("weft-scene-depth-bind-group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: near_far.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(depth),
            },
        ],
    })
}

impl SeeThrough {
    /// Makes what the scene's fires will be drawn with when the first of
    /// them wakes.
    pub(super) fn warm(
        &mut self,
        device: &wgpu::Device,
        shared: &SharedResources,
        particle_layout: &wgpu::BindGroupLayout,
        fires: &mut Fires,
        (main_pass, held): (MainPass, bool),
    ) {
        let built = self
            .built
            .get_or_insert_with(|| Built::new(device, shared, particle_layout));
        fires.warm(device, &built.lights_layout, main_pass, held);
    }

    /// Readies `list` to be recorded over a frame of `targets`: its
    /// pipelines, copies and buffers. `particles` are the frame's sprites'
    /// bind groups, by batch. The meshes' counts go into `stats`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare(
        &mut self,
        (device, queue): (&wgpu::Device, &GpuQueue),
        shared: &SharedResources,
        (particle_layout, particle_groups, ribbon_group): (
            &wgpu::BindGroupLayout,
            Vec<wgpu::BindGroup>,
            Option<wgpu::BindGroup>,
        ),
        cache: &DrawableCache,
        (scene, main_pass, wind): (&ExtractedScene, MainPass, WindFrame),
        targets: &FrameTargets,
        lights: impl Fn(&wgpu::BindGroupLayout, [&wgpu::TextureView; 2]) -> wgpu::BindGroup,
        (list, fires): (SeeThroughList, &mut Fires),
        secondary: bool,
    ) -> (SeeThroughDraws, PassStats) {
        let built = self
            .built
            .get_or_insert_with(|| Built::new(device, shared, particle_layout));
        built.ensure_copies(device, targets, list.reads);
        let [near, far] = scene.near_far;
        queue.write_buffer(
            &built.near_far,
            0,
            bytemuck::cast_slice(&[near, far, 0.0, 0.0]),
        );

        // The draws: neighbours in the order that share everything are one
        // instanced draw, whose instances are blended in order.
        let tables = cache.tables.as_ref().expect("built by frame_tables");
        let mut frame = FrameDraws::new(shared.draw_stride, Vec::new());
        let view = frame.view(ViewUniform {
            view_proj: scene.view_proj.to_cols_array_2d(),
            camera_pos: scene.camera_pos.extend(scene.msaa as f32).to_array(),
            wind,
        });
        let has_wind = scene.wind.is_some();
        let mut models = Vec::new();
        let mut instances: Vec<SeeThroughParticle> = Vec::new();
        let mut strips: Vec<RibbonVertex> = Vec::new();
        let mut draws: Vec<(bool, Draw)> = Vec::new();
        let mut copies = list.copies.iter().peekable();
        for (k, item) in list.items.iter().enumerate() {
            let copy = copies.next_if(|&&at| at == k).is_some();
            match item.what {
                What::Mesh {
                    drawable,
                    entry,
                    cull,
                } => {
                    let d = &cache.drawables[drawable];
                    let p = cache.prepared[drawable]
                        .as_ref()
                        .expect("prepared before the tables");
                    let fade = (entry >> 24) as u8;
                    let sway = d.sways(has_wind);
                    let key = DrawKey {
                        pipeline: built.mesh_pipeline(
                            device,
                            PipelineKey {
                                skinned: p.joints.is_some(),
                                cull,
                                faded: fade != 0,
                                sway,
                                samples: main_pass.samples,
                                haze: main_pass.haze,
                                clustered: main_pass.clustered,
                            },
                        ),
                        vertex: p.vertex.clone(),
                        index: p.index.clone(),
                        count: p.count,
                        textures: Some(p.textures.clone()),
                        joints: p.joints.clone(),
                        material: frame.material(d.material_uniform(has_wind)),
                        sway: p.sway.as_ref().filter(|_| sway).cloned(),
                    };
                    let at = models.len() as u32;
                    models.push(tables.template.models[(entry & INDEX_MASK) as usize]);
                    frame.visible.push(encode_visible(at as usize, fade));
                    match draws.last_mut() {
                        Some((
                            _,
                            Draw::Mesh {
                                key: last,
                                instances,
                            },
                        )) if !copy && *last == key => {
                            instances.end += 1;
                        }
                        _ => draws.push((
                            copy,
                            Draw::Mesh {
                                key,
                                instances: at..at + 1,
                            },
                        )),
                    }
                }
                What::Particle { instance, batch } => {
                    let at = instances.len() as u32;
                    instances.push(particle(&scene.particles, instance, batch));
                    let batch = batch as usize;
                    let sprite = |b: usize| &scene.particles.batches[b].texture;
                    match draws.last_mut() {
                        Some((
                            _,
                            Draw::Particles {
                                batch: last,
                                instances,
                            },
                        )) if sprite(*last) == sprite(batch) => {
                            instances.end += 1;
                        }
                        _ => draws.push((
                            false,
                            Draw::Particles {
                                batch,
                                instances: at..at + 1,
                            },
                        )),
                    }
                }
                What::Ribbon { index } => {
                    let from = strips.len() as u32;
                    strips.extend(&scene.ribbons[index].vertices);
                    draws.push((false, Draw::Ribbon(from..strips.len() as u32)));
                }
                What::Liquid(which) => {
                    let size = targets.size();
                    let (slot, liquid, uniform, look) = match which {
                        Liquid::Foot { water } => {
                            let Some(foot) = &self.foot else {
                                continue;
                            };
                            let water = &scene.waters[water];
                            let look = Look {
                                opacity: 0.0,
                                body: foot.low.y + foot.cell * 3.0 + super::liquid::FOOT_DEEP,
                                foam: 1.0,
                            };
                            (0, foot, water.uniform(scene, size.1), look)
                        }
                        Liquid::Box { index } => {
                            let fluid = &scene.boxes[index].fluid;
                            let look = Look {
                                opacity: fluid.opacity,
                                body: fluid.absorption_distance * 2.0,
                                foam: fluid.foam,
                            };
                            let uniform = super::water::fluid_uniform(fluid, scene, size.1);
                            (index + 1, &self.boxes[index], uniform, look)
                        }
                    };
                    built.ensure_with_water(device);
                    let layout = &built.lights_layout;
                    let renderer = built
                        .liquid
                        .get_or_insert_with(|| LiquidRenderer::new(device, layout));
                    let copies = built.copies.as_ref().expect("ensured above");
                    let with_water = copies.with_water.as_ref().expect("just made");
                    let draw = renderer.prepare(
                        (device, queue),
                        scene,
                        (slot, liquid),
                        &uniform,
                        &look,
                        size,
                        main_pass,
                        [with_water, &copies.depth],
                    );
                    draws.push((true, Draw::Liquid(Box::new(draw))));
                }
                What::Fire { index } => {
                    let layout = &built.lights_layout;
                    let gpu = (device, queue);
                    let height = targets.size().1;
                    let behind = &built.copies.as_ref().expect("ensured above").depth;
                    let how = (height, behind, false);
                    let draw = fires.prepare(gpu, layout, scene, index, main_pass, how, secondary);
                    if let Some(draw) = draw {
                        draws.push((copy, Draw::Fire(Box::new(draw))));
                    }
                }
                What::Stream { index } => {
                    let layout = &built.lights_layout;
                    let water = built
                        .water
                        .get_or_insert_with(|| WaterRenderer::new(device, queue, layout));
                    let height = targets.size().1;
                    let draw =
                        water.prepare_stream((device, queue), scene, index, main_pass, height);
                    draws.push((copy, Draw::Stream(draw)));
                }
                What::Water { index } => {
                    let layout = &built.lights_layout;
                    let water = built
                        .water
                        .get_or_insert_with(|| WaterRenderer::new(device, queue, layout));
                    let height = targets.size().1;
                    let live = scene.live.as_ref().is_some_and(|l| l.water == index);
                    let river = self.river.as_ref().filter(|_| live);
                    let draw =
                        water.prepare((device, queue), scene, index, main_pass, height, river);
                    draws.push((copy, Draw::Water(draw)));
                }
            }
        }

        let mut stats = list.stats;
        stats.draws = draws
            .iter()
            .filter(|(_, d)| matches!(d, Draw::Mesh { .. }))
            .count() as u32;
        let bind_group = (!models.is_empty()).then(|| {
            frame.models = std::sync::Arc::new(models);
            DrawBuffers::upload(
                &mut self.buffers,
                device,
                queue,
                &shared.draw_layout,
                &frame,
            )
        });
        let particles = (!instances.is_empty()).then(|| {
            let buffer = vertex_buffer(
                (device, queue),
                self.instances.take(),
                "weft-see-through-particles",
                bytemuck::cast_slice(&instances),
            );
            self.instances = Some(buffer.clone());
            (
                buffer,
                particle_groups,
                built.particle_pipeline(device, main_pass),
            )
        });
        let ribbons = ribbon_group.filter(|_| !strips.is_empty()).map(|group| {
            let buffer = vertex_buffer(
                (device, queue),
                self.ribbons.take(),
                "weft-ribbons",
                bytemuck::cast_slice(&strips),
            );
            self.ribbons = Some(buffer.clone());
            (buffer, group, built.ribbon_pipeline(device, main_pass))
        });
        let over = match &scene.view_models {
            Some(seen) if !list.foreground.is_empty() => {
                let [near, far] = seen.near_far;
                let planes = [near, far, 0.0, 0.0];
                queue.write_buffer(&built.held_near_far, 0, bytemuck::cast_slice(&planes));
                built.ensure_held(device, targets);
                let behind = &built.copies.as_ref().expect("ensured above").depth;
                let how = (targets.size().1, behind, true);
                let (gpu, layout) = ((device, queue), &built.lights_layout);
                let draw = |&i: &usize| fires.prepare(gpu, layout, scene, i, main_pass, how, false);
                list.foreground.iter().filter_map(draw).collect()
            }
            _ => Vec::new(),
        };
        let copies = built.copies.as_ref().expect("ensured above");
        let color = copies
            .color
            .create_view(&wgpu::TextureViewDescriptor::default());
        let foreground = copies
            .held
            .as_ref()
            .filter(|_| !over.is_empty())
            .map(|(depth, _)| (over, lights(&built.lights_layout, [&color, depth])));
        let draws = SeeThroughDraws {
            foreground,
            draws,
            bind_group,
            view,
            lights: lights(&built.lights_layout, [&color, &copies.depth]),
            particles,
            ribbons,
            reads: list.reads,
        };
        (draws, stats)
    }

    /// Records the pass over `targets`' finished opaque scene: its depth
    /// in metres if it's read, then the draws in order into the
    /// multisampled color, resolved again at the end of every stretch
    /// between two copies of it. Its samples are kept when something is
    /// `drawn_over` them after.
    pub(super) fn encode(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        targets: &FrameTargets,
        draws: &SeeThroughDraws,
        drawn_over: bool,
        mark: Mark,
        timer: &GpuTimer,
    ) {
        let built = self.built.as_ref().expect("prepared");
        let copies = built.copies.as_ref().expect("prepared");
        let measure = |encoder: &mut wgpu::CommandEncoder, into: &wgpu::TextureView, mark| {
            let Some((_, source)) = &copies.depth_source else {
                return;
            };
            let ops = wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            };
            let mut pass = super::frame::color_pass(
                encoder,
                "weft-scene-depth-pass",
                &[(into, None, ops)],
                None,
                timer.pass(mark),
            );
            pass.set_pipeline(&built.scene_depth[usize::from(targets.msaa_view.is_some())].1);
            pass.set_bind_group(0, source, &[]);
            pass.draw(0..3, 0..1);
        };
        if draws.reads.depth {
            measure(encoder, &copies.depth, mark);
        }
        let mut rest = &draws.draws[..];
        while let Some((copy, first)) = rest.first() {
            if let Draw::Liquid(draw) = first {
                let with_water = copies.with_water.as_ref().expect("prepared with it");
                measure(encoder, with_water, Mark::LiquidSurface);
                let liquid = built.liquid.as_ref().expect("prepared with it");
                liquid.find(encoder, draw, timer);
            }
            if *copy {
                encoder.copy_texture_to_texture(
                    targets.hdr_view.texture().as_image_copy(),
                    copies.color.as_image_copy(),
                    copies.color.size(),
                );
            }
            let n = rest[1..]
                .iter()
                .position(|(copy, _)| *copy)
                .map_or(rest.len(), |k| k + 1);
            let (stretch, after) = rest.split_at(n);
            let last = after.is_empty() && !drawn_over;
            self.encode_stretch(encoder, targets, draws, stretch, last, mark, timer);
            rest = after;
        }
    }

    /// Records the fires that go over the view models, which `targets`
    /// hold the depth and the resolved picture of.
    pub(super) fn encode_foreground(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        targets: &FrameTargets,
        draws: &SeeThroughDraws,
        timer: &GpuTimer,
    ) {
        let built = self.built.as_ref().expect("prepared");
        let held = built.copies.as_ref().and_then(|c| c.held.as_ref());
        let (Some((fires, lights)), Some((depth, source))) = (&draws.foreground, held) else {
            return;
        };
        let ops = |load| wgpu::Operations {
            load,
            store: wgpu::StoreOp::Store,
        };
        {
            let mut pass = super::frame::color_pass(
                encoder,
                "weft-view-model-depth-pass",
                &[(depth, None, ops(wgpu::LoadOp::Clear(wgpu::Color::BLACK)))],
                None,
                timer.pass(Mark::CombustionDraw),
            );
            pass.set_pipeline(&built.scene_depth[usize::from(targets.msaa_view.is_some())].1);
            pass.set_bind_group(0, source, &[]);
            pass.draw(0..3, 0..1);
        }
        let mut pass = super::frame::color_pass(
            encoder,
            "weft-foreground-fire-pass",
            &[(&targets.hdr_view, None, ops(wgpu::LoadOp::Load))],
            None,
            timer.pass(Mark::CombustionDraw),
        );
        for fire in fires {
            fire.encode(&mut pass, lights, None);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn encode_stretch(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        targets: &FrameTargets,
        draws: &SeeThroughDraws,
        stretch: &[(bool, Draw)],
        last: bool,
        mark: Mark,
        timer: &GpuTimer,
    ) {
        let (view, resolve_target) = match &targets.msaa_view {
            Some(msaa) => (msaa, Some(&targets.hdr_view)),
            None => (&targets.hdr_view, None),
        };
        // The samples aren't read again once resolved for the last time.
        let store = match last && resolve_target.is_some() {
            true => wgpu::StoreOp::Discard,
            false => wgpu::StoreOp::Store,
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("weft-see-through-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store,
                },
            })],
            // Tested against, and written only by water, whose waves hide
            // each other and what's behind them.
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &targets.depth_view,
                depth_ops: stretch
                    .iter()
                    .any(|(_, d)| matches!(d, Draw::Water(_) | Draw::Stream(_) | Draw::Liquid(_)))
                    .then_some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    }),
                stencil_ops: None,
            }),
            timestamp_writes: timer.pass(mark),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let mut state = PassState::default();
        for (_, draw) in stretch {
            match draw {
                Draw::Mesh { key, instances } => {
                    bind_mesh_draw(
                        &mut pass,
                        &mut state,
                        (key, &key.pipeline),
                        draws.bind_group.as_ref().expect("uploaded for the meshes"),
                        draws.view,
                        &draws.lights,
                    );
                    pass.draw_indexed(0..key.count, 0, instances.clone());
                }
                Draw::Water(draw) => {
                    state = PassState::default();
                    let built = self.built.as_ref().expect("prepared");
                    let water = built.water.as_ref().expect("prepared with it");
                    water.encode(&mut pass, draw, &draws.lights, timer);
                }
                Draw::Stream(draw) => {
                    state = PassState::default();
                    WaterRenderer::encode_stream(&mut pass, draw, &draws.lights);
                }
                Draw::Liquid(draw) => {
                    state = PassState::default();
                    LiquidRenderer::shade(&mut pass, draw, &draws.lights);
                }
                Draw::Fire(draw) => {
                    state = PassState::default();
                    draw.encode(&mut pass, &draws.lights, Some(timer));
                }
                Draw::Ribbon(vertices) => {
                    let (buffer, group, pipeline) =
                        draws.ribbons.as_ref().expect("uploaded for the ribbons");
                    state = PassState::default();
                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(0, group, &[]);
                    pass.set_bind_group(2, &draws.lights, &[]);
                    pass.set_vertex_buffer(0, buffer.slice(..));
                    pass.draw(vertices.clone(), 0..1);
                }
                Draw::Particles { batch, instances } => {
                    let (buffer, groups, pipeline) = draws
                        .particles
                        .as_ref()
                        .expect("uploaded for the particles");
                    // Everything a mesh draw had bound may be replaced.
                    state = PassState::default();
                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(0, &groups[*batch], &[]);
                    pass.set_bind_group(2, &draws.lights, &[]);
                    pass.set_vertex_buffer(0, buffer.slice(..));
                    pass.draw(0..6, instances.clone());
                }
            }
        }
    }
}

/// A particle as the pass draws it.
/// `kept` with `bytes` in it, or a larger one.
fn vertex_buffer(
    (device, queue): (&wgpu::Device, &GpuQueue),
    kept: Option<wgpu::Buffer>,
    label: &str,
    bytes: &[u8],
) -> wgpu::Buffer {
    let needed = bytes.len() as u64;
    let buffer = match kept.filter(|b| b.size() >= needed) {
        Some(buffer) => buffer,
        None => device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: needed.next_power_of_two().max(4096),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }),
    };
    queue.write_buffer(&buffer, 0, bytes);
    buffer
}

fn particle(particles: &ExtractedParticles, instance: u32, batch: u32) -> SeeThroughParticle {
    let p = particles.instances[instance as usize];
    let mode = particles.batches[batch as usize].mode;
    SeeThroughParticle {
        center_size: p.center_size,
        color_textured: p.color_textured,
        mode: [
            particles.opacities[instance as usize],
            mode.soft_distance,
            f32::from(u8::from(mode.lit)),
            f32::from(u8::from(mode.alpha)),
        ],
        streak: particles.streaks[instance as usize],
    }
}

/// The lighting group for the pass: `lighting`'s, with the scene behind.
pub(super) fn lights_group<'a>(
    device: &'a wgpu::Device,
    lighting: &'a LightingBindings,
    shadows: &'a super::shadows::ShadowResources,
    ibl: &'a super::lighting::IblResources,
    probes: &'a super::probes::ProbeResources,
) -> impl Fn(&wgpu::BindGroupLayout, [&wgpu::TextureView; 2]) -> wgpu::BindGroup + 'a {
    move |layout, [color, depth]| {
        let extra = [(12, color), (13, depth)].map(|(binding, view)| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(view),
        });
        lighting.bind_group_with(device, layout, (shadows, ibl, probes), &extra)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mesh(entry: u32, cull: wgpu::Face, rect: [f32; 4]) -> Item {
        Item {
            depth: 0.0,
            way: Vec3::ZERO,
            rect,
            what: What::Mesh {
                drawable: entry as usize,
                entry,
                cull,
            },
        }
    }

    const LEFT: [f32; 4] = [-1.0, -1.0, -0.1, 1.0];
    const RIGHT: [f32; 4] = [0.1, -1.0, 1.0, 1.0];

    #[test]
    fn the_scene_is_copied_again_only_where_something_was_drawn_behind() {
        let front = wgpu::Face::Back;
        let items = [
            mesh(0, front, LEFT),
            mesh(1, front, RIGHT),
            mesh(2, front, LEFT),
            mesh(3, front, LEFT),
        ];
        // All clear: 1 has nothing behind it, 2 has 0, 3 has 2.
        assert_eq!(color_copies(&items, |_| (true, true)), [0, 2, 3]);
        // 2 isn't clear: 3 sees 0 and 2 in one copy.
        assert_eq!(color_copies(&items, |i| (i != 2, true)), [0, 3]);
        // Nothing clear before 3: one copy, of everything.
        assert_eq!(color_copies(&items, |i| (i == 3, true)), [3]);
        assert!(color_copies(&items, |_| (false, true)).is_empty());
    }

    #[test]
    fn a_body_isnt_seen_through_its_own_far_side() {
        let items = [
            mesh(0, wgpu::Face::Front, LEFT),
            mesh(0, wgpu::Face::Back, LEFT),
        ];
        assert_eq!(color_copies(&items, |_| (true, false)), [0]);
        assert_eq!(color_copies(&items, |_| (true, true)), [0, 1]);
    }

    #[test]
    fn past_the_most_copies_the_nearest_surfaces_keep_theirs() {
        let items: Vec<Item> = (0..20).map(|i| mesh(i, wgpu::Face::Back, LEFT)).collect();
        let copies = color_copies(&items, |_| (true, true));
        assert_eq!(copies.len(), MAX_COLOR_COPIES);
        assert_eq!(copies[0], 0, "the first always has the opaque scene");
        assert_eq!(copies[1..], [13, 14, 15, 16, 17, 18, 19]);
    }

    #[test]
    fn a_spheres_rectangle_holds_it_from_any_side() {
        let view = glam::camera::rh::view::look_at_mat4(Vec3::ZERO, Vec3::NEG_Z, Vec3::Y);
        let proj = glam::camera::rh::proj::directx::perspective(1.2, 1.5, 0.1, 100.0);
        let eye = Eye {
            position: Vec3::ZERO,
            forward: Vec3::NEG_Z,
            view_proj: proj * view,
        };
        for center in [
            Vec3::new(0.0, 0.0, -5.0),
            Vec3::new(3.0, -2.0, -4.0),
            Vec3::new(-6.0, 1.0, -9.0),
        ] {
            let rect = eye.rect((center, 1.5));
            for k in 0..200 {
                let a = k as f32 * 2.4;
                let y = 1.0 - 2.0 * (k as f32 + 0.5) / 200.0;
                let r = (1.0 - y * y).sqrt();
                let p = center + 1.5 * Vec3::new(r * a.cos(), y, r * a.sin());
                let c = eye.view_proj * p.extend(1.0);
                let (x, y) = (c.x / c.w, c.y / c.w);
                assert!(
                    x >= rect[0] && y >= rect[1] && x <= rect[2] && y <= rect[3],
                    "{center}: ({x}, {y}) outside {rect:?}"
                );
            }
        }
        assert_eq!(eye.rect((Vec3::new(0.0, 0.0, -1.0), 2.0)), WHOLE_FRAME);

        // Two panes side by side: their spheres overlap, their boxes don't.
        let pane = |x: f32| {
            let center = Vec3::new(x, 0.5, -6.0);
            let extents = Vec3::new(0.4, 1.5, 0.05);
            let sphere = (center, extents.length());
            eye.mesh_rect(&WorldBounds {
                sphere,
                center,
                extents,
            })
        };
        let (left, right) = (pane(-0.5), pane(0.5));
        assert!(!overlap(&left, &right), "{left:?} {right:?}");
        assert!(overlap(&left, &pane(-0.2)));
    }
}
