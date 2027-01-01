use crate::gpu::GpuQueue;
use std::collections::HashMap;

use glam::{Mat4, Vec3, Vec4};

use super::frame::{candidates, depth_pass, lod_select, PassState};
use super::lighting::{light_direction, LightingBindings, Lights, SpotCone};
use super::uniforms::{GpuShadowView, LightingUniforms};
use super::DEPTH_FORMAT;
use crate::batch::{
    frustum_planes, Batch, DrawKey, FrameDraws, PassStats, ViewUniform, WindFrame, WorldBounds,
};
use crate::components::{Light, LightKind};
use crate::drawables::{
    count_view, encode_visible, CullInput, LodEye, ViewKey, ViewMemo, ViewSlot, WorldLod,
    INDEX_MASK,
};
use engine_core::Transform;

/// Every local light's shadow view is a square layer of this many texels
/// (ADR-0051), in one depth texture array shared by all of them.
pub const LOCAL_SHADOW_SIZE: u32 = 512;
/// The most shadow views a scene's spot and point lights may take in all
/// (ADR-0051): a spot takes one, or one per cube face its cone reaches when
/// it's wider than `MAX_SINGLE_VIEW_CONE_DEGREES`, and a point light six.
/// More is `RenderError::ShadowBudgetExceeded`, never a silent drop. At
/// `LOCAL_SHADOW_SIZE` that's 32 MiB of depth at most, and every view
/// draws the scene again (culled to its frustum).
pub const MAX_LOCAL_SHADOW_VIEWS: usize = 32;
/// A shadow-casting spot whose `outer_cone_degrees` is at most this gets
/// one perspective view down its axis (a 120-degree frustum at most);
/// a wider one gets the cube faces its cone reaches, like a point light
/// (ADR-0051).
pub const MAX_SINGLE_VIEW_CONE_DEGREES: f32 = 60.0;
/// Each local shadow view is rendered this many texels past the region its
/// receivers look up, on every side: the PCF kernel reaches 1.5 texels and
/// the normal offset up to 2.5 more (the depth bias moves a receiver along
/// its own ray, so not across the map), so a receiver at a cube face's
/// edge never reads past its layer's edge (ADR-0051). One texel spare.
const LOCAL_SHADOW_GUARD_TEXELS: f32 = 5.0;
/// A local shadow's normal offset (ADR-0051), in texels of the view at
/// the receiver's depth, times sin θ as the sun's (ADR-0033). A texel
/// more than the sun's 1.5: a perspective view's texels stretch across a
/// receiver at a grazing angle, and at 1.5 a floor lit from 0.4 m above
/// showed acne of up to 3 levels; 2 and 2.5 showed none (measured on
/// floors and walls lit by points and spots at grazing angles).
const LOCAL_SHADOW_NORMAL_OFFSET_TEXELS: f32 = 2.5;
/// A local shadow's depth bias (ADR-0051): the receiver moves this many
/// texels toward the light along its own ray, which lowers its reference
/// depth without moving its texel. Measured with the normal offset above:
/// 1 left one wall pixel of acne at 96²; 1.5 none.
const LOCAL_SHADOW_DEPTH_BIAS_TEXELS: f32 = 1.5;
/// Near plane of a local shadow view, in meters, or half the light's range
/// if that's shorter. Geometry nearer the light than this casts nothing.
const LOCAL_SHADOW_NEAR: f32 = 0.05;
/// Angular radius of a cube face's region, around its axis: the angle to a
/// corner, `acos(1 / √3)`, in degrees. A cone reaches a face when its axis
/// is within its outer angle plus this of the face's axis.
const CUBE_FACE_ANGULAR_RADIUS_DEGREES: f64 = 54.735_610_317_245_35;

/// The directional shadow caster's cascades (ADR-0052): this many square
/// orthographic views, each `SHADOW_MAP_SIZE`² in one layer of the sun's
/// depth array, covering consecutive slices of the camera's view out to
/// `Camera.shadow_distance`.
pub const SHADOW_CASCADES: usize = 4;
// The shaders' `cascades` array, `cascade_blend` and the cascade search
// in `shadow_visibility` are written for exactly four.
const _: () = assert!(SHADOW_CASCADES == 4);
/// Each cascade's resolution — independent of the output width/height a
/// given `draw()` call renders at, so (unlike the main depth buffer) the
/// array is built once in `ShadowResources::new`, not per frame.
pub(super) const SHADOW_MAP_SIZE: u32 = 2048;
/// The cascades' split scheme (ADR-0052): each split is this blend of the
/// logarithmic split (even texel density in screen space) and the uniform
/// one (which keeps the far cascades from being enormous). 1 is all
/// logarithmic. At 0.75, a 60° camera's four slices to 100 m end at 6.7,
/// 14.9, 32.1 and 100 m.
const SHADOW_CASCADE_LAMBDA: f32 = 0.75;
/// The fraction of each cascade's slice, at its far end, over which it
/// blends into the next cascade (or, for the last, fades to unshadowed),
/// so neither the change of texel size nor the end of the shadows shows
/// as a line. The next cascade is fitted to cover the band too.
const SHADOW_CASCADE_BLEND: f32 = 0.1;
/// How far toward the light, past a cascade's bounding sphere, its casters
/// are still drawn (ADR-0052): a caster outside the sphere can still
/// shadow a receiver inside it. A long shadow at a low sun reaches far;
/// at a 5° sun a 10 m wall's shadow is 115 m long. Ortho depth in
/// `Depth32Float` resolves far below a millimetre over the range.
pub(super) const SHADOW_CASTER_REACH: f32 = 200.0;
/// Each cascade is rendered this many texels past its bounding sphere on
/// every side, so a receiver at the sphere's edge, offset along its normal
/// and filtered by the PCF kernel, never reads past the layer's edge
/// (ADR-0052; the same margin as a local view's, ADR-0051).
pub(super) const SHADOW_CASCADE_GUARD_TEXELS: f32 = 5.0;
/// The sun's normal offset (ADR-0033), in texels of the receiver's
/// cascade, times sin θ.
pub(super) const SHADOW_NORMAL_OFFSET_TEXELS: f32 = 2.0;
/// The sun's depth bias (ADR-0052), in texels of the receiver's cascade:
/// the receiver moves this far toward the light, which lowers its
/// reference depth without moving its texel. Was a fixed 0.0015 of the old
/// volume's 60 m depth range (9 cm, 3.6 of its 2.5 cm texels).
pub(super) const SHADOW_DEPTH_BIAS_TEXELS: f32 = 2.0;

/// The local shadow maps' texture array (ADR-0051) with `layers` layers of
/// `LOCAL_SHADOW_SIZE`², as the array view the lighting group binds and one
/// render-target view per layer. `layers = 0` is the 1x1, one-layer
/// placeholder bound until a local light casts a shadow.
pub(super) fn local_shadow_maps(
    device: &wgpu::Device,
    layers: u32,
) -> (wgpu::TextureView, Vec<wgpu::TextureView>) {
    let size = if layers == 0 { 1 } else { LOCAL_SHADOW_SIZE };
    shadow_map_array(device, "weft-local-shadow-maps", size, layers)
}

/// A square `Depth32Float` texture array of `layers` layers (at least one)
/// of `size`², as the array view a shader samples and one render-target
/// view per layer: the sun's cascades (ADR-0052) and the local lights'
/// views (ADR-0051).
pub(super) fn shadow_map_array(
    device: &wgpu::Device,
    label: &str,
    size: u32,
    layers: u32,
) -> (wgpu::TextureView, Vec<wgpu::TextureView>) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: layers.max(1),
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: DEPTH_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let array = texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    });
    let targets = (0..layers)
        .map(|layer| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                label: Some("weft-shadow-layer"),
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_array_layer: layer,
                array_layer_count: Some(1),
                ..Default::default()
            })
        })
        .collect();
    (array, targets)
}

/// The shadow maps (Phase 5, ADR-0051, ADR-0052) and what each layer
/// holds. The shadow pipelines are in `PipelineCache`.
pub(super) struct ShadowResources {
    /// The sun's cascades (ADR-0052): the array view the lighting group
    /// binds (binding 1), and one render target per cascade. Fixed
    /// resolution (`SHADOW_MAP_SIZE`): a shadow map's size never depends
    /// on the output's the way the main depth buffer does.
    pub(super) map_view: wgpu::TextureView,
    cascade_layers: Vec<wgpu::TextureView>,
    /// The comparison sampler every shadow lookup uses (binding 2).
    pub(super) sampler: wgpu::Sampler,
    /// Local lights' shadow maps (ADR-0051): a depth texture array, one
    /// `LOCAL_SHADOW_SIZE`² layer per view, allocated on first use and
    /// grown (never shrunk) to the most views a frame has needed, rounded
    /// up to a power of two. Until then binding 8 holds a 1x1 placeholder
    /// no light reads. `local_layers` are the per-layer render targets.
    pub(super) local_array_view: wgpu::TextureView,
    local_layers: Vec<wgpu::TextureView>,
    /// The local views' matrices and biases (binding 9), allocated once at
    /// `MAX_LOCAL_SHADOW_VIEWS`.
    pub(super) views_buffer: wgpu::Buffer,
    /// What each shadow map layer holds, by the frame that last drew it
    /// (ADR-0058): a pass whose key matches would draw the same depth
    /// again, so it's skipped. Cleared whenever anything else writes the
    /// layers (a probe capture) or they're reallocated.
    layers: HashMap<ShadowLayer, ShadowLayerKey>,
    /// The same with GPU-driven culling (ADR-0085): what a layer was drawn
    /// for, as the words of what decides it must be drawn again (its view,
    /// its casters' dirt and the wind its swaying casters bent in) and of
    /// what its culling depends on besides (where its levels and
    /// receivers are chosen from), which the GPU judges.
    gpu_layers: HashMap<ShadowLayer, GpuLayerKey>,
    /// How many of the last frame's shadow views were drawn, not kept.
    pub(super) passes_drawn: u32,
}

impl ShadowResources {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        // The sun's cascades (ADR-0052), one layer each.
        let (map_view, cascade_layers) = shadow_map_array(
            device,
            "weft-shadow-cascades",
            SHADOW_MAP_SIZE,
            SHADOW_CASCADES as u32,
        );
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("weft-shadow-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let (local_array_view, local_layers) = local_shadow_maps(device, 0);
        let views_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-shadow-views"),
            size: (MAX_LOCAL_SHADOW_VIEWS * std::mem::size_of::<GpuShadowView>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            map_view,
            cascade_layers,
            sampler,
            local_array_view,
            local_layers,
            views_buffer,
            layers: HashMap::new(),
            gpu_layers: HashMap::new(),
            passes_drawn: 0,
        }
    }

    /// Grows the local shadow maps (ADR-0051) to hold `views` layers, if
    /// they don't yet: to the next power of two, at most
    /// `MAX_LOCAL_SHADOW_VIEWS`, and marks the lighting bind group stale
    /// around the new texture. Never shrinks them.
    fn ensure_local_capacity(
        &mut self,
        device: &wgpu::Device,
        views: usize,
        lighting: &mut LightingBindings,
    ) {
        if views <= self.local_layers.len() {
            return;
        }
        let layers = views.next_power_of_two().min(MAX_LOCAL_SHADOW_VIEWS) as u32;
        let (array, targets) = local_shadow_maps(device, layers);
        self.local_array_view = array;
        self.local_layers = targets;
        self.layers.clear();
        self.gpu_layers.clear();
        lighting.mark_stale();
    }

    /// A frame's shadow targets (ADR-0051, ADR-0052): the sun's cascades,
    /// only when there's a directional caster (without one the shader never
    /// reads them), each into its own layer, then the local views
    /// (`push_local_targets`).
    pub(super) fn frame_targets(
        &mut self,
        device: &wgpu::Device,
        queue: &GpuQueue,
        lights: &Lights,
        lighting: &mut LightingBindings,
    ) -> Vec<ShadowTarget> {
        let mut targets = Vec::new();
        let sun_casts = lights.uniforms.shadow_caster_index >= 0;
        if sun_casts {
            targets.extend(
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
        self.push_local_targets(device, queue, lights, lighting, &mut targets);
        targets
    }

    /// The sun's one view in a light probe capture (ADR-0054), drawn into
    /// the first cascade's layer.
    pub(super) fn capture_sun_target(&self, view_proj: Mat4) -> ShadowTarget {
        (
            self.cascade_layers[0].clone(),
            view_proj,
            None,
            ShadowLayer::Cascade(0),
        )
    }

    /// Readies the local lights' shadow views (ADR-0051) for drawing: grows
    /// the local shadow maps to hold them, writes them to the shader, and
    /// appends a target per view to `targets`, after any of the sun's.
    pub(super) fn push_local_targets(
        &mut self,
        device: &wgpu::Device,
        queue: &GpuQueue,
        lights: &Lights,
        lighting: &mut LightingBindings,
        targets: &mut Vec<ShadowTarget>,
    ) {
        self.ensure_local_capacity(device, lights.shadow_views.len(), lighting);
        if !lights.shadow_views.is_empty() {
            queue.write_buffer(
                &self.views_buffer,
                0,
                bytemuck::cast_slice(&lights.shadow_views),
            );
        }
        targets.extend(
            lights
                .shadow_views
                .iter()
                .zip(&lights.shadow_cones)
                .zip(&self.local_layers)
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
    }

    /// The views of `views` (one per target of `targets`) whose layer
    /// doesn't already hold that view's depth of these casters, each as it
    /// was built (their stamps, ADR-0058): only those are drawn. Returns
    /// them, and what their layers hold once the frame is encoded
    /// (`remember`).
    pub(super) fn views_to_draw(
        &mut self,
        targets: &[ShadowTarget],
        views: Vec<(ShadowViewDraws, Vec<u64>)>,
    ) -> (Vec<ShadowViewDraws>, Vec<(ShadowLayer, ShadowLayerKey)>) {
        let mut drawn_layers = Vec::new();
        let draws: Vec<ShadowViewDraws> = targets
            .iter()
            .zip(views)
            .filter_map(|((_, view_proj, cone, layer), (draws, stamps))| {
                let key = (ViewKey::new(*view_proj, cone.map(|c| c.words())), stamps);
                if self.layers.get(layer) == Some(&key) {
                    return None;
                }
                drawn_layers.push((*layer, key));
                Some(draws)
            })
            .collect();
        self.passes_drawn = draws.len() as u32;
        (draws, drawn_layers)
    }

    /// Records what the layers a frame drew hold (`views_to_draw`).
    pub(super) fn remember(&mut self, drawn_layers: Vec<(ShadowLayer, ShadowLayerKey)>) {
        self.layers.extend(drawn_layers);
    }

    /// Forgets what every layer holds: something else (a probe capture)
    /// draws into them.
    pub(super) fn forget_layers(&mut self) {
        self.layers.clear();
        self.gpu_layers.clear();
    }

    /// How a GPU-culled frame treats `layer` (ADR-0085): drawn when what
    /// it was drawn for (`base`: its view and its casters' dirt) changed
    /// or it never was, or when the `wind` moved and it may hold a caster
    /// that sways (`may_sway`, asked only then); kept when nothing its
    /// culling reads (`cull`) changed either; and otherwise left to the
    /// GPU.
    pub(super) fn gpu_layer_mode(
        &self,
        layer: ShadowLayer,
        (base, wind, cull): (&[u32], &[u32], &[u32]),
        may_sway: impl FnOnce() -> bool,
    ) -> super::cull::LayerMode {
        use super::cull::LayerMode;
        match self.gpu_layers.get(&layer) {
            None => LayerMode::Draw,
            Some((b, _, _)) if b != base => LayerMode::Draw,
            Some((_, w, _)) if w != wind && may_sway() => LayerMode::Draw,
            Some((_, _, c)) if c == cull => LayerMode::Keep,
            Some(_) => LayerMode::Maybe,
        }
    }

    /// Records what a GPU-culled frame drew `layer` for (`gpu_layer_mode`).
    pub(super) fn remember_gpu(&mut self, layer: ShadowLayer, (base, wind, cull): GpuLayerKey) {
        self.gpu_layers.insert(layer, (base, wind, cull));
    }
}

/// What a GPU-culled shadow layer was drawn for: its view, the wind its
/// casters bent in, and what its culling read (`gpu_layer_mode`).
pub(super) type GpuLayerKey = (Vec<u32>, Vec<u32>, Vec<u32>);

/// Records one depth pass per shadow view (ADR-0051, ADR-0052), each
/// its batches' instanced draws (ADR-0055), from `shadow_view_batches`.
/// Each view's pass is timed by what `timestamps` gives for its index
/// among the frame's shadow targets (ADR-0075).
pub(super) fn encode_shadow_passes<'t>(
    encoder: &mut wgpu::CommandEncoder,
    bind_group: &wgpu::BindGroup,
    classes: &[DrawKey],
    views: &[ShadowViewDraws],
    timestamps: impl Fn(usize) -> Option<wgpu::RenderPassTimestampWrites<'t>>,
) {
    for (target, view, batches, index) in views {
        let mut pass = depth_pass(encoder, "weft-shadow-pass", target, timestamps(*index));
        let mut state = PassState::default();
        for batch in batches {
            let key = &classes[batch.class as usize];
            state.pipeline(&mut pass, &key.pipeline);
            state.bind(&mut pass, 0, bind_group, &[*view, key.material]);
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
            pass.draw_indexed(0..key.count, 0, batch.instance_range());
        }
    }
}

/// A shadow view's depth target, its view's dynamic offset, its batches
/// (ADR-0055), and its index among the frame's shadow targets.
pub(super) type ShadowViewDraws = (wgpu::TextureView, u32, Vec<Batch>, usize);

/// One layer of the shadow maps: a cascade of the sun's, or a local
/// light's view (ADR-0051, ADR-0052).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum ShadowLayer {
    Cascade(usize),
    Local(usize),
}

/// What a shadow layer holds (ADR-0058): one view's (and cone's) depth of
/// the casters it sees, each by its stamp, in drawable order. A depth-only
/// pass with a `Less` test keeps the nearest depth whatever order its
/// casters draw in, so this is all its content depends on.
pub(super) type ShadowLayerKey = (ViewKey, Vec<u64>);

/// A shadow view's target (ADR-0051, ADR-0052): its layer's render view,
/// its view-projection, a spot's cone, and which layer it is.
pub(super) type ShadowTarget = (wgpu::TextureView, Mat4, Option<SpotCone>, ShadowLayer);

/// The casters a set of shadow views draws from: each drawable's bounds
/// and class (`None` for one that casts no shadow), and its level of
/// detail's band, level and entity (ADR-0068), chosen from `eye`.
pub(super) struct ShadowCasters<'a> {
    pub(super) bounds: &'a [Option<WorldBounds>],
    pub(super) classes: &'a [Option<u32>],
    pub(super) class_count: usize,
    pub(super) lod: &'a [Option<WorldLod>],
    pub(super) level: &'a [u8],
    pub(super) span: &'a [u32],
    /// The drawable each scatter instance is of (`owner_of`, ADR-0078).
    pub(super) owners: &'a [u32],
    /// Whether any caster has levels of detail, a scatter's included: only
    /// then does a view's culling depend on its eye.
    pub(super) has_lod: bool,
    pub(super) eye: &'a LodEye,
    /// For each sun cascade, what its casters' shadows must reach to be
    /// seen (`cascade_receivers`, ADR-0076); empty to draw every caster in
    /// a cascade's frustum (a light probe's capture).
    pub(super) receivers: &'a [CascadeReceivers],
    /// The wind each target's swaying casters bend in (ADR-0082), by
    /// target; empty for none.
    pub(super) winds: &'a [WindFrame],
}

/// Every shadow view's batches (ADR-0051, ADR-0052, ADR-0055): each
/// target's view entry, and the casters whose bounds reach its own
/// frustum and, for a spot's view, its cone, at the level of detail the
/// casters' `eye` picks (ADR-0068), never finer than a sun cascade's
/// texels resolve (`cascade_eye`, ADR-0076). Never the camera's frustum:
/// a caster out of sight still shadows what's in it. With `memo`, the
/// views' memos and what they cull from (ADR-0058), each view is its memo
/// brought up to date, and comes with its casters' stamps.
pub(super) fn shadow_view_batches(
    casters: &ShadowCasters,
    targets: &[ShadowTarget],
    frame: &mut FrameDraws,
    stats: &mut PassStats,
    mut memo: Option<(&mut HashMap<ViewSlot, ViewMemo>, &CullInput)>,
) -> Vec<(ShadowViewDraws, Vec<u64>)> {
    let candidates = candidates(casters.classes, casters.level);
    let has_lod = casters.has_lod;
    targets
        .iter()
        .enumerate()
        .map(|(i, (target, view_proj, cone, layer))| {
            let view = frame.view(ViewUniform {
                view_proj: view_proj.to_cols_array_2d(),
                camera_pos: [0.0; 4],
                wind: casters.winds.get(i).copied().unwrap_or_default(),
            });
            let planes = frustum_planes(*view_proj);
            let receivers = match layer {
                ShadowLayer::Cascade(c) => casters.receivers.get(*c),
                ShadowLayer::Local(_) => None,
            };
            let test = |b: &WorldBounds| {
                b.in_frustum(&planes)
                    && cone.is_none_or(|cone| cone.reaches(b.sphere))
                    && receivers.is_none_or(|r| r.reached_by(b.sphere))
            };
            let eye = match layer {
                ShadowLayer::Cascade(_) => cascade_eye(casters.eye, *view_proj),
                ShadowLayer::Local(_) => casters.eye.clone(),
            };
            let select = |i: usize| {
                casters.classes[i]?;
                lod_select(&casters.lod[i], &eye)
            };
            let (batches, stamps, count) = match memo.as_mut() {
                Some((memos, input)) => {
                    let key = ViewKey::new(*view_proj, cone.map(|c| c.words()))
                        .with_lod(has_lod.then_some(&eye))
                        .with_region(receivers.map(CascadeReceivers::words));
                    let input = CullInput {
                        select: &select,
                        eye: &eye,
                        ..**input
                    };
                    let (batches, memo) =
                        ViewMemo::batches(memos, ViewSlot::Shadow(i), key, &input, test, frame);
                    let count = count_view(&memo.seen, casters.level, casters.span, casters.owners);
                    (batches, memo.stamps.clone(), count)
                }
                None => {
                    let seen: Vec<u32> = (0..casters.classes.len())
                        .filter_map(|i| {
                            let fade = select(i)?;
                            let shown = casters.bounds[i].is_none_or(|b| test(&b));
                            shown.then(|| encode_visible(i, fade))
                        })
                        .collect();
                    let items = seen.iter().map(|&v| {
                        let class = casters.classes[(v & INDEX_MASK) as usize];
                        (v, class.expect("selected only when cast"))
                    });
                    let batches = frame.batch(casters.class_count, items);
                    let count = count_view(&seen, casters.level, casters.span, casters.owners);
                    (batches, Vec::new(), count)
                }
            };
            stats.add_view(&batches, candidates, count);
            ((target.clone(), view, batches, i), stamps)
        })
        .collect()
}

/// The eye a sun cascade's casters choose their levels from (ADR-0076):
/// `eye`, with screen sizes capped at what the cascade's texels resolve,
/// read from its orthographic `view_proj` (`SHADOW_MAP_SIZE` texels
/// across `2 / |row 0|` metres). A level whose triangles and error are
/// within a texel of the cascade draws the same shadow as a finer one, so
/// a near fir, which every cascade's sphere holds, isn't drawn whole four
/// times. The cap depends only on the cascade's size, never on where the
/// camera is, so it adds no switch as the camera moves.
pub(super) fn cascade_eye(eye: &LodEye, view_proj: Mat4) -> LodEye {
    let row = view_proj.row(0).truncate().length();
    let texel = 2.0 / (row * SHADOW_MAP_SIZE as f32);
    eye.limited_to_texel(texel)
}

/// What a sun cascade's casters must reach for their shadow to be seen
/// (ADR-0076): the part of the camera's view that samples the cascade
/// (its frustum's sides, between the view depths the cascade is read at),
/// grown by `CASCADE_RECEIVER_MARGIN_TEXELS` for the normal offset, the
/// bias and the filter, and the sweep a caster's shadow travels down the
/// light across the cascade's depth range. A caster whose sphere, swept
/// that far, stays outside one of the planes shadows nothing the camera
/// sees through this cascade, so leaving it out changes no pixel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct CascadeReceivers {
    pub(super) planes: [Vec4; 6],
    pub(super) sweep: Vec3,
}

/// How far past the camera's view of a cascade a receiver may still read
/// it, in its texels: the normal offset (`SHADOW_NORMAL_OFFSET_TEXELS`),
/// the depth bias (`SHADOW_DEPTH_BIAS_TEXELS`) and the PCF kernel, with
/// room to spare.
const CASCADE_RECEIVER_MARGIN_TEXELS: f32 = 10.0;

impl CascadeReceivers {
    /// Whether a caster's `sphere`, swept down the light, reaches the
    /// receivers: whether some point of the segment its centre sweeps is
    /// within `radius` of every plane at once. The segment is clipped by
    /// each plane in turn, so one that passes beside the region (inside
    /// one plane only before it, and another only after it) is left out.
    /// Conservative: every point of the swept sphere in the region has
    /// its centre within `radius` inside every plane.
    pub(super) fn reached_by(&self, (center, radius): (Vec3, f32)) -> bool {
        let end = center + self.sweep;
        let (mut from, mut to) = (0.0f32, 1.0f32);
        for p in &self.planes {
            let n = p.truncate();
            let a = n.dot(center) + p.w + radius;
            let b = n.dot(end) + p.w + radius;
            if a < 0.0 && b < 0.0 {
                return false;
            }
            // Where the segment crosses this plane, entering (`a < 0`) or
            // leaving (`b < 0`) its inside.
            if a < 0.0 {
                from = from.max(a / (a - b));
            } else if b < 0.0 {
                to = to.min(a / (a - b));
            }
            if from > to {
                return false;
            }
        }
        true
    }

    /// In bits, for a view's key (ADR-0058).
    pub(super) fn words(&self) -> Vec<u32> {
        self.planes
            .iter()
            .flat_map(|p| p.to_array())
            .chain(self.sweep.to_array())
            .map(f32::to_bits)
            .collect()
    }
}

/// Each sun cascade's receivers (`CascadeReceivers`) for the camera
/// `view_proj` and the cascades in `uniforms` (`cascades_for`): the
/// camera's side planes, and the view depths from where the cascade
/// starts being read (the previous one's blend band; the camera for the
/// first) to its split, each grown by the margin in the cascade's texels.
/// A caster's shadow travels down the light at most across the cascade's
/// depth range, `1 / |row 2|` of its orthographic matrix.
pub(super) fn cascade_receivers(
    view_proj: Mat4,
    uniforms: &LightingUniforms,
) -> [CascadeReceivers; SHADOW_CASCADES] {
    let sides = frustum_planes(view_proj);
    let camera = Vec3::from_slice(&uniforms.shadow_camera[..3]);
    let forward = Vec3::from_slice(&uniforms.shadow_forward[..3]);
    std::array::from_fn(|i| {
        let cascade = &uniforms.cascades[i];
        let matrix = Mat4::from_cols_array_2d(&cascade.view_proj);
        let margin = CASCADE_RECEIVER_MARGIN_TEXELS * cascade.params[0];
        let near = match i {
            0 => 0.0,
            i => uniforms.cascade_blend[i - 1],
        };
        let far = cascade.params[3];
        let depth = matrix.row(2).truncate();
        let grow = |p: Vec4| p + Vec4::W * margin;
        CascadeReceivers {
            planes: [
                grow(sides[0]),
                grow(sides[1]),
                grow(sides[2]),
                grow(sides[3]),
                grow(forward.extend(-forward.dot(camera) - near)),
                grow((-forward).extend(forward.dot(camera) + far)),
            ],
            sweep: depth / depth.length_squared(),
        }
    })
}

/// The camera's view as the sun's cascades are fitted to it (ADR-0052).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct CascadeCamera {
    pub(super) position: Vec3,
    /// Unit view direction.
    pub(super) forward: Vec3,
    /// `tan` of half the vertical field of view.
    pub(super) tan_half_fov_y: f32,
    /// Width over height.
    pub(super) aspect: f32,
    pub(super) near: f32,
    /// Where the shadows end: `Camera.shadow_distance`, or `far` if nearer.
    pub(super) distance: f32,
}

/// The view depths the cascades split the camera's view at (ADR-0052):
/// `near`, the three splits between cascades, then `distance`. Each split
/// is `SHADOW_CASCADE_LAMBDA` of the logarithmic split plus the rest of
/// the uniform one (the "practical" split scheme).
fn cascade_splits(near: f32, distance: f32) -> [f32; SHADOW_CASCADES + 1] {
    let mut splits = [near; SHADOW_CASCADES + 1];
    for (i, split) in splits.iter_mut().enumerate().skip(1) {
        let f = i as f32 / SHADOW_CASCADES as f32;
        let log = near * (distance / near).powf(f);
        let uniform = near + (distance - near) * f;
        *split = SHADOW_CASCADE_LAMBDA * log + (1.0 - SHADOW_CASCADE_LAMBDA) * uniform;
    }
    splits[SHADOW_CASCADES] = distance;
    splits
}

/// The sun's cascades (ADR-0052), for a light travelling along
/// `direction`: each cascade's matrix and parameters, and the view depth
/// at which each starts blending into the next.
///
/// Each cascade is an orthographic view down the light, fitted to the
/// bounding sphere of its slice of the camera's frustum (from the previous
/// cascade's blend band to its own split). A sphere's size depends only on
/// the slice and the camera's field of view, not on where the camera looks,
/// so a cascade's texel size never changes as the camera turns; a box
/// fitted to the slice would grow and shrink, and every shadow edge would
/// swim. The sphere's centre is then snapped to whole texels in light space
/// (as the single volume's was, campsite P29), so the texel grid stays
/// fixed in the world and moving the camera moves it only by whole
/// texels, leaving every edge where it was. Depth is snapped too, so a
/// camera move that crosses no texel leaves the matrix bit for bit as it
/// was. The view reaches `SHADOW_CASTER_REACH` toward the light past the
/// sphere, for casters outside it.
pub(super) fn cascades_for(
    direction: Vec3,
    camera: &CascadeCamera,
) -> ([GpuShadowView; SHADOW_CASCADES], [f32; 4]) {
    let dir = direction.normalize();
    // A light-space rotation needs an up vector not parallel to `dir` —
    // `Y` fails for a near-straight-down/up light, so fall back to `X`.
    let up = if dir.dot(Vec3::Y).abs() > 0.99 {
        Vec3::X
    } else {
        Vec3::Y
    };
    // The light's rotation alone (no translation): light space looks down
    // -Z along `dir`.
    let rotation = glam::camera::rh::view::look_at_mat4(Vec3::ZERO, dir, up);
    let splits = cascade_splits(camera.near, camera.distance);
    let k2 = camera.tan_half_fov_y.powi(2) * (1.0 + camera.aspect.powi(2));
    let size = SHADOW_MAP_SIZE as f32;
    let widen = size / (size - 2.0 * SHADOW_CASCADE_GUARD_TEXELS);
    let mut views = [GpuShadowView {
        view_proj: [[0.0; 4]; 4],
        params: [0.0; 4],
    }; SHADOW_CASCADES];
    let mut blend = [0.0; 4];
    for (i, view) in views.iter_mut().enumerate() {
        let far = splits[i + 1];
        let band = |i: usize| SHADOW_CASCADE_BLEND * (splits[i + 1] - splits[i]);
        // From the previous cascade's blend band, which this one fades in
        // over, to its own split.
        let near = if i == 0 {
            splits[0]
        } else {
            splits[i] - band(i - 1)
        };
        blend[i] = far - band(i);
        // The smallest sphere through the slice's near and far corners,
        // centred on the view axis, or around the far cap alone when that
        // already holds the near one.
        let center_depth = (0.5 * (far + near) * (1.0 + k2)).min(far);
        let radius = ((far - center_depth).powi(2) + far * far * k2).sqrt();
        let half = radius * widen;
        let texel = 2.0 * half / size;
        let center = rotation.transform_point3(camera.position + camera.forward * center_depth);
        let snapped = (center / texel).round() * texel;
        let reach = radius + SHADOW_CASTER_REACH;
        let light_view = Mat4::from_translation(-(snapped + Vec3::Z * reach)) * rotation;
        let proj = glam::camera::rh::proj::directx::orthographic(
            -half,
            half,
            -half,
            half,
            0.0,
            reach + radius,
        );
        *view = GpuShadowView {
            view_proj: (proj * light_view).to_cols_array_2d(),
            params: [
                texel,
                SHADOW_NORMAL_OFFSET_TEXELS,
                SHADOW_DEPTH_BIAS_TEXELS,
                far,
            ],
        };
    }
    (views, blend)
}

/// A shadow-casting spot or point light's views (ADR-0051).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct LocalShadow {
    /// `GpuLight::spot_dir.w`: 0 for a spot's one view down its axis,
    /// else bit `f` set for each cube face `f` (+X, −X, +Y, −Y, +Z, −Z)
    /// that has a view.
    pub(super) mask: u8,
    /// One view per set bit, in face order, or the spot's one view.
    pub(super) views: Vec<GpuShadowView>,
    /// A spot's cone, which every one of its views also culls by.
    pub(super) cone: Option<SpotCone>,
}

/// Each cube face's axis and the up vector its view is built with, in
/// `LocalShadow::mask`'s bit order. The shader picks a receiver's face by
/// its direction's major axis, so any up vector works.
const CUBE_FACES: [(Vec3, Vec3); 6] = [
    (Vec3::X, Vec3::Y),
    (Vec3::NEG_X, Vec3::Y),
    (Vec3::Y, Vec3::Z),
    (Vec3::NEG_Y, Vec3::Z),
    (Vec3::Z, Vec3::Y),
    (Vec3::NEG_Z, Vec3::Y),
];

/// The shadow views of `light`, at `transform`, if it's a spot or point
/// light with `casts_shadow` (ADR-0051); `None` otherwise. A spot no wider
/// than `MAX_SINGLE_VIEW_CONE_DEGREES` gets one square perspective view down
/// its axis, wide enough for its outer cone; a wider spot, and a point
/// light, get 90-degree views down the cube faces, a spot only those its
/// cone reaches. Each view is widened by `LOCAL_SHADOW_GUARD_TEXELS` on
/// every side and reaches out to the light's range. Expects a light that
/// passed `validate_light`.
pub(super) fn local_shadow(transform: &Transform, light: &Light) -> Option<LocalShadow> {
    if !light.casts_shadow {
        return None;
    }
    let (range, spot) = match light.kind {
        LightKind::Directional { .. } => return None,
        LightKind::Point { range } => (range, None),
        LightKind::Spot {
            direction,
            range,
            outer_cone_degrees,
            ..
        } => (
            range,
            Some((
                light_direction(transform, direction).normalize(),
                outer_cone_degrees,
            )),
        ),
    };
    let position = transform.position;
    let cone = spot.map(|(axis, outer)| SpotCone {
        apex: position,
        axis,
        outer: outer.to_radians(),
    });
    let size = LOCAL_SHADOW_SIZE as f32;
    let widen = size / (size - 2.0 * LOCAL_SHADOW_GUARD_TEXELS);
    let near = LOCAL_SHADOW_NEAR.min(range * 0.5);
    let view = |forward: Vec3, up: Vec3, tan_half: f32| {
        let tan_half = tan_half * widen;
        let proj =
            glam::camera::rh::proj::directx::perspective(2.0 * tan_half.atan(), 1.0, near, range);
        let view = glam::camera::rh::view::look_at_mat4(position, position + forward, up);
        GpuShadowView {
            view_proj: (proj * view).to_cols_array_2d(),
            params: [
                2.0 * tan_half / size,
                LOCAL_SHADOW_NORMAL_OFFSET_TEXELS,
                LOCAL_SHADOW_DEPTH_BIAS_TEXELS,
                0.0,
            ],
        }
    };
    match spot {
        Some((direction, outer)) if outer <= MAX_SINGLE_VIEW_CONE_DEGREES => {
            let up = if direction.dot(Vec3::Y).abs() > 0.99 {
                Vec3::X
            } else {
                Vec3::Y
            };
            let tan_half = f64::from(outer).to_radians().tan() as f32;
            Some(LocalShadow {
                mask: 0,
                views: vec![view(direction, up, tan_half)],
                cone,
            })
        }
        _ => {
            let mut mask = 0u8;
            let mut views = Vec::new();
            for (face, (axis, up)) in CUBE_FACES.iter().enumerate() {
                let reached = match spot {
                    None => true,
                    Some((direction, outer)) => {
                        let angle = f64::from(direction.dot(*axis).clamp(-1.0, 1.0))
                            .acos()
                            .to_degrees();
                        angle <= f64::from(outer) + CUBE_FACE_ANGULAR_RADIUS_DEGREES + 1e-3
                    }
                };
                if reached {
                    mask |= 1 << face;
                    views.push(view(*axis, *up, 1.0));
                }
            }
            Some(LocalShadow { mask, views, cone })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    use glam::{Mat4, Vec2, Vec3};

    use crate::components::{Light, LightKind, Material, MeshKind, MeshRef};
    use crate::gpu::test_support::{camera_at, point_light, spot};
    use crate::gpu::uniforms::GpuShadowView;
    use crate::gpu::{render_scene_with_context, RenderContext};
    use engine_core::{EnvironmentSettings, Transform};

    /// A camera like the alley's: 60° at 16:9, near 0.1 m, shadows to
    /// 100 m.
    fn cascade_camera(position: Vec3, forward: Vec3) -> CascadeCamera {
        CascadeCamera {
            position,
            forward: forward.normalize(),
            tan_half_fov_y: 30f32.to_radians().tan(),
            aspect: 16.0 / 9.0,
            near: 0.1,
            distance: 100.0,
        }
    }

    /// The splits run from the near plane to the shadow distance, each
    /// further than the last, and blend the logarithmic and uniform
    /// schemes (ADR-0052).
    #[test]
    fn cascade_splits_grow_from_near_to_the_shadow_distance() {
        let splits = cascade_splits(0.1, 100.0);
        assert_eq!((splits[0], splits[SHADOW_CASCADES]), (0.1, 100.0));
        for pair in splits.windows(2) {
            assert!(pair[0] < pair[1], "{splits:?}");
        }
        // λ = 0.75: 6.7, 14.9, 32.1 m.
        for (split, expected) in splits[1..SHADOW_CASCADES].iter().zip([6.7, 14.9, 32.1]) {
            assert!((split - expected).abs() < 0.05, "{splits:?}");
        }
    }

    /// Every point of each cascade's slice of the view, from the previous
    /// cascade's blend band to its own split, lands inside the cascade's
    /// map with the guard band to spare, and inside its depth range, for
    /// a camera looking any way the sun could come from.
    #[test]
    fn each_cascade_holds_its_slice_of_the_view_inside_its_guard_band() {
        let guard = SHADOW_CASCADE_GUARD_TEXELS / SHADOW_MAP_SIZE as f32;
        for (direction, forward) in [
            (Vec3::new(-0.4, -1.0, -0.3), Vec3::new(0.0, -0.1, -1.0)),
            (Vec3::new(0.45, -0.64, -0.62), Vec3::new(0.0, 0.05, -1.0)),
            (Vec3::new(-0.705, -0.05, -0.517), Vec3::new(0.7, -0.3, 0.2)),
            (Vec3::new(0.0, -1.0, 0.0), Vec3::new(0.0, -1.0, 0.01)),
        ] {
            let camera = cascade_camera(Vec3::new(3.0, 1.7, 12.0), forward);
            let (views, blend) = cascades_for(direction, &camera);
            let splits = cascade_splits(camera.near, camera.distance);
            let right = camera.forward.cross(Vec3::Y).normalize_or(Vec3::X);
            let up = right.cross(camera.forward);
            for (i, view) in views.iter().enumerate() {
                let far = view.params[3];
                assert_eq!(far, splits[i + 1]);
                assert!(blend[i] < far && blend[i] > splits[i], "{blend:?}");
                let near = if i == 0 { camera.near } else { blend[i - 1] };
                let matrix = Mat4::from_cols_array_2d(&view.view_proj);
                for depth in [near, 0.5 * (near + far), far] {
                    for (sx, sy) in [
                        (-1.0, -1.0),
                        (1.0, -1.0),
                        (-1.0, 1.0),
                        (1.0, 1.0),
                        (0.0, 0.0),
                    ] {
                        let h = depth * camera.tan_half_fov_y;
                        let point = camera.position
                            + camera.forward * depth
                            + right * (sx * h * camera.aspect)
                            + up * (sy * h);
                        let clip = matrix.project_point3(point);
                        let uv = Vec2::new(clip.x * 0.5 + 0.5, 0.5 - clip.y * 0.5);
                        assert!(
                            uv.min_element() >= guard && uv.max_element() <= 1.0 - guard,
                            "cascade {i}, depth {depth}: uv {uv}"
                        );
                        assert!(
                            clip.z > 0.0 && clip.z < 1.0,
                            "cascade {i}: depth {}",
                            clip.z
                        );
                    }
                }
            }
        }
    }

    /// A cascade's texel size depends only on its slice and the camera's
    /// field of view, so it stays put as the camera moves and turns (a
    /// changing size would make every shadow edge swim), and grows from
    /// the nearest cascade to the farthest.
    #[test]
    fn cascade_texels_keep_their_size_as_the_camera_turns() {
        let direction = Vec3::new(0.45, -0.64, -0.62);
        let texels = |position: Vec3, forward: Vec3| {
            cascades_for(direction, &cascade_camera(position, forward))
                .0
                .map(|view| view.params[0])
        };
        let reference = texels(Vec3::ZERO, Vec3::NEG_Z);
        for pair in reference.windows(2) {
            assert!(pair[0] < pair[1], "{reference:?}");
        }
        for (position, forward) in [
            (Vec3::new(4.0, 2.0, -9.0), Vec3::NEG_Z),
            (Vec3::ZERO, Vec3::new(1.0, -0.4, 0.3)),
            (Vec3::new(-20.0, 1.7, 33.0), Vec3::new(-0.2, 0.9, 0.1)),
        ] {
            let moved = texels(position, forward);
            for (a, b) in reference.iter().zip(moved) {
                assert!((a - b).abs() <= a * 1e-5, "{reference:?} vs {moved:?}");
            }
        }
    }

    /// A fixed world point must land at the same sub-texel position in
    /// every cascade however the camera moves and turns (campsite P29,
    /// ADR-0052). If it didn't, shadow edges would be rasterized onto
    /// different texels each frame and crawl as the player walked.
    #[test]
    fn cascade_texel_grids_stay_fixed_in_the_world_as_the_camera_moves() {
        let direction = Vec3::new(-0.4, -1.0, -0.3);
        let point = Vec3::new(1.3, 0.2, -2.7);
        let texels = |position: Vec3, forward: Vec3| {
            let (views, _) = cascades_for(direction, &cascade_camera(position, forward));
            views.map(|view| {
                let clip = Mat4::from_cols_array_2d(&view.view_proj).project_point3(point);
                // NDC x/y in [-1, 1] → texel coordinates.
                let half = SHADOW_MAP_SIZE as f32 / 2.0;
                (clip.x * half, clip.y * half)
            })
        };
        let frac = |v: f32| v - v.floor();
        let reference = texels(Vec3::new(0.0, 1.7, 3.0), Vec3::NEG_Z);
        for i in 1..200 {
            let t = i as f32 * 0.0137;
            let moved = texels(
                Vec3::new(t, 1.7 + 0.3 * t, 3.0 - 0.7 * t),
                Vec3::new((t * 0.4).sin(), -0.1, -(t * 0.4).cos()),
            );
            for (c, ((x0, y0), (x, y))) in reference.iter().zip(moved).enumerate() {
                let dx = (frac(x) - frac(*x0)).abs();
                let dy = (frac(y) - frac(*y0)).abs();
                // Allow wrap-around at the texel boundary plus f32 noise
                // (cascade 3's centre is ~100 m out, where an f32 holds
                // ~4 µm, against a 9 cm texel).
                assert!(
                    dx.min(1.0 - dx) < 1e-2,
                    "cascade {c}: x drifted {dx} texels at step {i}"
                );
                assert!(
                    dy.min(1.0 - dy) < 1e-2,
                    "cascade {c}: y drifted {dy} texels at step {i}"
                );
            }
        }
    }

    /// Each cascade's casters choose their levels no finer than its
    /// texels resolve (ADR-0076): a sphere covers `2r / texel` texels,
    /// read as that many pixels of the 1,080-pixel reference height. The
    /// cap depends on the cascade's size only, so it's the same wherever
    /// the camera stands, and nearer cascades allow finer levels.
    #[test]
    fn cascades_cap_their_casters_levels_at_their_texels_wherever_the_camera_is() {
        let direction = Vec3::new(-0.55, -0.74, -0.38);
        let radius = 10.5;
        let caps = |position: Vec3| -> Vec<f32> {
            let (views, _) = cascades_for(direction, &cascade_camera(position, Vec3::NEG_Z));
            views
                .iter()
                .map(|v| {
                    let view_proj = Mat4::from_cols_array_2d(&v.view_proj);
                    let eye = LodEye {
                        points: vec![position],
                        scale: 1.0 / 30f32.to_radians().tan(),
                        fade: false,
                        limit: f32::INFINITY,
                    };
                    let capped = cascade_eye(&eye, view_proj);
                    // Read from the matrix, the cascade's own texel.
                    let expected = 2.0 * radius / (v.params[0] * 1080.0);
                    let got = capped.screen_size(position + Vec3::new(0.0, 0.0, -1.0), radius);
                    assert!(
                        (got - expected).abs() < 1e-3 * expected,
                        "{got} vs {expected}"
                    );
                    // A sphere far off keeps the camera's own, smaller size.
                    let far = position + Vec3::new(0.0, 0.0, -2000.0);
                    assert_eq!(
                        capped.screen_size(far, radius),
                        eye.screen_size(far, radius)
                    );
                    got
                })
                .collect()
        };
        let here = caps(Vec3::new(0.0, 1.7, 0.0));
        let there = caps(Vec3::new(37.3, 12.0, -81.9));
        for (a, b) in here.iter().zip(&there) {
            assert!((a - b).abs() < 1e-4 * a, "{here:?} vs {there:?}");
        }
        for pair in here.windows(2) {
            assert!(pair[0] > pair[1], "{here:?}");
        }
    }

    /// The camera's view of a frame's cascades (`cascade_receivers`), as
    /// `extract_scene` would build it: the camera at `position` looking
    /// down -Z, the sun travelling along `direction`.
    fn receivers(position: Vec3, direction: Vec3) -> [CascadeReceivers; SHADOW_CASCADES] {
        let camera = cascade_camera(position, Vec3::NEG_Z);
        let (cascades, blend) = cascades_for(direction, &camera);
        let mut uniforms: LightingUniforms = bytemuck::Zeroable::zeroed();
        uniforms.cascades = cascades;
        uniforms.cascade_blend = blend;
        uniforms.shadow_camera = position.extend(0.0).to_array();
        uniforms.shadow_forward = camera.forward.extend(0.0).to_array();
        let projection = glam::camera::rh::proj::directx::perspective(
            60f32.to_radians(),
            16.0 / 9.0,
            0.1,
            500.0,
        );
        let view = glam::camera::rh::view::look_at_mat4(position, position + Vec3::NEG_Z, Vec3::Y);
        cascade_receivers(projection * view, &uniforms)
    }

    /// A caster is drawn into a cascade only if its shadow, swept down the
    /// light, can reach what the camera sees through that cascade
    /// (ADR-0076): a tree behind the camera with the sun ahead throws its
    /// shadow away from the view and is left out of every cascade, the
    /// same tree with the sun behind throws it into the view and is kept,
    /// and a tree in view is kept in the cascade its depth falls in.
    #[test]
    fn a_caster_is_drawn_only_where_its_shadow_can_be_seen() {
        let camera = Vec3::new(0.0, 1.7, 0.0);
        let tree = (Vec3::new(0.0, 8.0, 6.0), 5.0);
        let sun_ahead = Vec3::new(0.0, -0.7, 0.7);
        let sun_behind = Vec3::new(0.0, -0.7, -0.7);
        let ahead = receivers(camera, sun_ahead);
        assert!(ahead.iter().all(|r| !r.reached_by(tree)));
        let behind = receivers(camera, sun_behind);
        assert!(behind[0].reached_by(tree) && behind[1].reached_by(tree));
        // A tree 50 m ahead stands in the last cascade's slice; with the
        // sun behind, its shadow runs on away from the camera, so the
        // nearest cascade's slice never sees it.
        let ahead_tree = (Vec3::new(0.0, 8.0, -50.0), 5.0);
        assert!(behind[SHADOW_CASCADES - 1].reached_by(ahead_tree));
        assert!(!behind[0].reached_by(ahead_tree));
        // Off to the side, far out of the camera's frustum, with the sun
        // overhead: nothing sees its shadow.
        let side = (Vec3::new(120.0, 8.0, -20.0), 5.0);
        let overhead = receivers(camera, Vec3::new(0.01, -1.0, 0.0));
        assert!(overhead.iter().all(|r| !r.reached_by(side)));
    }

    /// A caster just ahead of the camera, its shadow thrown forward and
    /// steeply down (a third-person character under a high sun), passes
    /// under the far cascades' slices: by the time its sweep is as far
    /// ahead as they start, it's far below the view. Each plane alone
    /// has the sweep inside it at one end, so only clipping the sweep by
    /// every plane at once leaves it out (hiker P16), and it stays out of
    /// those cascades however it moves.
    #[test]
    fn a_caster_whose_sweep_passes_under_a_slice_does_not_reach_it() {
        let camera = Vec3::new(0.0, 1.7, 0.0);
        let sun = Vec3::new(-0.5548, -0.7420, -0.3775);
        let regions = receivers(camera, sun);
        let character = (Vec3::new(0.0, 0.9, -3.6), 0.95);
        assert!(regions[0].reached_by(character));
        for (i, region) in regions.iter().enumerate().skip(2) {
            assert!(!region.reached_by(character), "cascade {i}");
            // Inside every plane at its start or its end, one plane at a
            // time: what the test was before.
            let end = character.0 + region.sweep;
            assert!(region.planes.iter().all(|p| {
                let n = p.truncate();
                n.dot(character.0).max(n.dot(end)) + p.w >= -character.1
            }));
        }
    }

    /// Leaving out casters whose shadows can't be seen changes no pixel
    /// (ADR-0076): a cube behind the camera, its shadow thrown away from
    /// the view, isn't drawn into any cascade, and the frame is exactly
    /// the one without it; a cube whose shadow falls into view is drawn.
    #[test]
    fn casters_whose_shadows_cant_be_seen_are_left_out_and_change_no_pixel() {
        let scene = |extra: Option<Vec3>, direction: Vec3| {
            let mut world = hecs::World::new();
            let (t, mut camera) = camera_at(Vec3::new(0.0, 2.0, 6.0));
            camera.target = Vec3::new(0.0, 0.5, 0.0);
            world.spawn((t, camera));
            world.spawn((
                Transform {
                    position: Vec3::ZERO,
                    scale: Vec3::new(40.0, 1.0, 40.0),
                    ..Transform::default()
                },
                MeshRef {
                    mesh: MeshKind::Plane,
                    ..crate::gpu::test_support::cube_at(Vec3::ZERO).1
                },
                Material::default(),
            ));
            world.spawn(crate::gpu::test_support::cube_at(Vec3::new(0.0, 0.5, 0.0)));
            if let Some(at) = extra {
                world.spawn(crate::gpu::test_support::cube_at(at));
            }
            world.spawn((
                Transform::default(),
                Light {
                    kind: LightKind::Directional { direction },
                    color: [1.0; 3],
                    intensity: 2.0,
                    casts_shadow: true,
                },
            ));
            world
        };
        let render = |world: &hecs::World| {
            let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
            let image = render_scene_with_context(
                &mut ctx,
                world,
                64,
                64,
                Path::new("."),
                EnvironmentSettings::default(),
            )
            .unwrap();
            (image, ctx.last_stats())
        };
        // Above and behind the camera, the sun ahead of it: its shadow
        // falls further behind.
        let behind = Vec3::new(0.0, 4.0, 8.0);
        let sun_ahead = Vec3::new(0.0, -0.6, 0.8);
        let (with, with_stats) = render(&scene(Some(behind), sun_ahead));
        let (without, without_stats) = render(&scene(None, sun_ahead));
        assert!(with == without);
        assert_eq!(with_stats.shadow.instances, without_stats.shadow.instances);
        // The sun behind the camera throws the same cube's shadow forward,
        // toward the view: it's drawn.
        let sun_behind = Vec3::new(0.0, -0.6, -0.8);
        let (_, kept) = render(&scene(Some(behind), sun_behind));
        let (_, base) = render(&scene(None, sun_behind));
        assert!(kept.shadow.instances > base.shadow.instances);
    }

    /// A camera move smaller than a texel that doesn't take a cascade's
    /// centre across a texel boundary leaves that cascade's matrix bit for
    /// bit as it was, so its shadow map is redrawn identically.
    #[test]
    fn a_sub_texel_camera_move_leaves_most_cascades_bit_identical() {
        let direction = Vec3::new(0.45, -0.64, -0.62);
        let at = |x: f32| {
            cascades_for(
                direction,
                &cascade_camera(Vec3::new(x, 1.7, 0.0), Vec3::NEG_Z),
            )
            .0
        };
        let reference = at(0.0);
        let moved = at(0.0005);
        let same = reference.iter().zip(&moved).filter(|(a, b)| a == b).count();
        assert!(
            same >= SHADOW_CASCADES - 1,
            "only {same} cascades unchanged by a 0.5 mm move"
        );
    }

    /// A shadow map already holding its view's depth of the casters it
    /// sees isn't drawn again (ADR-0058): a frame where nothing changed
    /// draws no shadow pass, and a caster that moves redraws only the
    /// views that see it, before or after.
    #[test]
    fn kept_shadow_maps_are_drawn_again_only_when_their_casters_change() {
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(3.0, 4.0, 8.0)));
        let cube = |position: Vec3| {
            (
                Transform::from_position(position),
                MeshRef {
                    mesh: MeshKind::Cube,
                    skin: None,
                    tangent: None,
                    casts_shadow: true,
                    two_sided_shadow: false,
                    in_light_probes: true,
                    receives_decals: true,
                    visible: true,
                    lod: None,
                },
                Material::default(),
            )
        };
        // Beside the point light on +x only: one of its six faces sees it.
        let mover = world.spawn(cube(Vec3::new(3.0, 1.0, 0.0)));
        world.spawn(cube(Vec3::new(3.0, 1.0, 2.0)));
        world.spawn((
            Transform::from_position(Vec3::new(0.0, 1.0, 0.0)),
            Light {
                kind: LightKind::Point { range: 10.0 },
                color: [1.0; 3],
                intensity: 5.0,
                casts_shadow: true,
            },
        ));
        world.spawn((
            Transform::default(),
            Light {
                kind: LightKind::Directional {
                    direction: Vec3::new(-0.3, -1.0, -0.4),
                },
                color: [1.0; 3],
                intensity: 1.0,
                casts_shadow: true,
            },
        ));
        let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
        let mut frame = |world: &hecs::World| {
            render_scene_with_context(
                &mut ctx,
                world,
                32,
                32,
                Path::new("."),
                EnvironmentSettings::default(),
            )
            .unwrap();
            (ctx.shadows.passes_drawn, ctx.last_stats().shadow.views)
        };
        let (drawn, views) = frame(&world);
        assert_eq!((drawn, views), (10, 10), "four cascades and six faces");
        assert_eq!(frame(&world).0, 0, "nothing changed");
        world.get::<&mut Transform>(mover).unwrap().position.y += 0.25;
        let drawn = frame(&world).0;
        assert!((1..10).contains(&drawn), "{drawn} redrawn");
        assert_eq!(frame(&world).0, 0, "nothing changed again");
        // A mesh that casts no shadow, or is hidden, draws into no layer:
        // moving it (an animated character without a shadow) redraws
        // none (hiker P16).
        let mut no_shadow = cube(Vec3::new(3.0, 1.0, 1.0));
        no_shadow.1.casts_shadow = false;
        let no_shadow = world.spawn(no_shadow);
        let mut hidden = cube(Vec3::new(3.0, 1.0, -1.0));
        hidden.1.visible = false;
        let hidden = world.spawn(hidden);
        frame(&world);
        assert_eq!(frame(&world).0, 0, "nothing changed");
        for entity in [no_shadow, hidden] {
            world.get::<&mut Transform>(entity).unwrap().position.y += 0.25;
            assert_eq!(frame(&world).0, 0, "a mesh without a shadow moved");
        }
        // One that stops casting leaves the layers it was in.
        world.get::<&mut MeshRef>(mover).unwrap().casts_shadow = false;
        let drawn = frame(&world).0;
        assert!((1..10).contains(&drawn), "{drawn} redrawn");
        assert_eq!(frame(&world).0, 0, "nothing changed again");
    }

    /// A spot's one view looks down its axis and holds its whole outer
    /// cone inside the guard band; a cube face's view holds its 90-degree
    /// region the same way, so the PCF kernel never reads past a layer's
    /// edge (ADR-0051).
    #[test]
    fn local_views_hold_their_cone_or_face_inside_the_guard_band() {
        let position = Vec3::new(1.0, 3.0, -2.0);
        let transform = Transform::from_position(position);
        let guard = LOCAL_SHADOW_GUARD_TEXELS / LOCAL_SHADOW_SIZE as f32;
        let uv = |view: &GpuShadowView, point: Vec3| {
            let clip = Mat4::from_cols_array_2d(&view.view_proj) * point.extend(1.0);
            let ndc = clip.truncate() / clip.w;
            (
                Vec3::new(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5, ndc.z),
                clip.w,
            )
        };
        let direction = Vec3::new(0.3, -1.0, 0.4).normalize();
        let shadow = local_shadow(
            &transform,
            &Light {
                casts_shadow: true,
                ..spot(direction, 10.0, 40.0)
            },
        )
        .unwrap();
        assert_eq!((shadow.mask, shadow.views.len()), (0, 1));
        let (center, depth) = uv(&shadow.views[0], position + direction * 4.0);
        assert!((center.x - 0.5).abs() < 1e-5 && (center.y - 0.5).abs() < 1e-5);
        assert!((depth - 4.0).abs() < 1e-4 && center.z > 0.0 && center.z < 1.0);
        // A ray at the outer cone, in any direction around the axis.
        let side = direction.cross(Vec3::Y).normalize();
        for k in 0..16 {
            let around =
                glam::Quat::from_axis_angle(direction, k as f32 * std::f32::consts::FRAC_PI_8);
            let edge = glam::Quat::from_axis_angle(around * side, 40f32.to_radians()) * direction;
            let (p, _) = uv(&shadow.views[0], position + edge * 3.0);
            for c in [p.x, p.y] {
                assert!(c > guard * 0.99 && c < 1.0 - guard * 0.99, "{k}: {p:?}");
            }
        }
        // A point light's faces: each face's corner direction lands just
        // inside its guard band.
        let shadow = local_shadow(
            &transform,
            &Light {
                casts_shadow: true,
                ..point_light(1.0, false)
            },
        )
        .unwrap();
        assert_eq!((shadow.mask, shadow.views.len()), (63, 6));
        for (view, (axis, up)) in shadow.views.iter().zip(CUBE_FACES) {
            let right = axis.cross(up);
            for corner in [right + up, right - up, -right + up, -right - up] {
                let (p, depth) = uv(view, position + (axis + corner) * 2.0);
                assert!((depth - 2.0).abs() < 1e-4);
                for c in [p.x, p.y] {
                    assert!(
                        (c - guard).abs() < 1e-4 || (c - (1.0 - guard)).abs() < 1e-4,
                        "{p:?}"
                    );
                }
            }
        }
    }
}
