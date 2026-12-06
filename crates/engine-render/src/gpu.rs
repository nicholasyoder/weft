use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::Arc;

use glam::{Mat4, Vec3};
use lru::LruCache;
use wgpu::util::DeviceExt;

use crate::batch::{
    draw_bind_group_layout, frustum_planes, Aabb, Batch, Classes, DrawBuffers, DrawKey, FrameDraws,
    MaterialUniform, PassStats, RenderStats, SkinBounds, ViewUniform, WorldBounds,
};
use crate::components::{
    AlphaMode, Camera, Light, LightKind, LightProbe, Material, MeshKind, Text, Tonemap,
};
use crate::drawables::{
    count_view, encode_visible, expand_levels, fresh_generation, part_numbers, CullInput, DrawIds,
    Drawable, DrawableCache, FrameTables, Item, LodEye, Prepared, ViewKey, ViewMemo, ViewSlot,
    WorldLod, INDEX_MASK, NO_MATERIAL,
};
use crate::error::RenderError;
use crate::ibl;
use crate::mesh::{self, SkinnedVertex, Vertex};
use crate::mipmap;
use crate::particles::{ParticleEmitter, MAX_PARTICLES};
use crate::terrain::{terrain_drawables, validate_terrain, TerrainGeometries, TerrainGpu};
use crate::text::{self, GlyphAtlas};
use engine_core::{EnvironmentSettings, Haze, HazeColor, Transform};

/// The offscreen output format `render_scene` reads back. The 3D passes
/// never write it directly — see `HDR_FORMAT`.
const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// The main pass's color target: linear scene radiance, unclamped, so
/// values above 1.0 survive until the tone-map pass maps them into the
/// output format (rendering design doc, step 1). `Rgba16Float` is
/// renderable, blendable, and sampleable in WebGPU core, so it needs no
/// optional feature — lavapipe included.
const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// Fixed capacity for the mesh/texture/skin/font caches below — bounds
/// long-running `engine play`/`--watch` sessions with hot-reloaded assets
/// (previously unbounded `HashMap`s, a real leak risk). Revisit if a real
/// workload needs tuning; no fixture today approaches this many distinct
/// live assets, so eviction never triggers in tests.
const CACHE_CAPACITY: NonZeroUsize = NonZeroUsize::new(256).unwrap();
/// Uploaded sky equirects kept by hash and clamp: a crossfade's pair
/// (ADR-0040).
const SKY_VIEW_CAPACITY: NonZeroUsize = NonZeroUsize::new(2).unwrap();

/// Largest angular diameter `sun_disc_size` may set, in degrees (ADR-0042).
/// Far past any sun worth drawing; it only rules out a "disc" that's most
/// of the sky.
const MAX_SUN_DISC_SIZE: f32 = 90.0;

/// The fallback directional light synthesized when a scene has zero `Light`
/// entities — matches the pre-Phase-4 hardcoded look exactly (see
/// `extract_scene`), so no existing scene file needs updating.
const LIGHT_DIR: Vec3 = Vec3::new(-0.4, -1.0, -0.3);

/// Up to this many `Light` entities may exist in one scene (ADR-0030). The
/// light list is a storage buffer allocated once at this capacity: 1024 ×
/// 64 bytes = 64 KiB (48 bytes a light until spot lights, ADR-0050), far inside even downlevel adapters' 128 MiB
/// `max_storage_buffer_binding_size`. The cap is about shading cost, not
/// GPU limits: until clustered culling lands, every fragment loops over
/// every light, so a scene anywhere near this many is already unusably
/// slow. Exceeding it is `RenderError::TooManyLights`, never truncation.
pub(crate) const MAX_LIGHTS: usize = 1024;

/// One light's GPU-side representation, laid out as four `vec4<f32>`s —
/// a 64-byte stride that matches WGSL's `array<GpuLight>` layout with no
/// manual padding. The fourth vec4 came with spot lights (ADR-0050).
#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuLight {
    /// xyz: direction the light travels (directional) or world-space
    /// position (point, spot). w: the kind, `LIGHT_DIRECTIONAL`,
    /// `LIGHT_POINT` or `LIGHT_SPOT` — the shader reads this tag to pick
    /// which falloff to apply.
    pos_or_dir: [f32; 4],
    /// rgb: light color. w: intensity multiplier.
    color_intensity: [f32; 4],
    /// x: point or spot range (unused for directional). y, z: a spot's
    /// cone as glTF's `lightAngleScale` and `lightAngleOffset` (see
    /// `spot_cone`); zero otherwise. w: a spot or point light's shadow
    /// slot (ADR-0051): 0 for none, else its first view in the shadow-view
    /// list plus 1.
    range: [f32; 4],
    /// xyz: the unit direction a spot's light travels, in world space
    /// (zero for other kinds). w: a local shadow's cube-face mask
    /// (ADR-0051, `LocalShadow::mask`): 0 for a spot's one view.
    spot_dir: [f32; 4],
}

/// `GpuLight::pos_or_dir.w` for each kind (ADR-0050). The shader tests
/// `< 0.5` for directional and `> 1.5` for spot.
const LIGHT_DIRECTIONAL: f32 = 0.0;
const LIGHT_POINT: f32 = 1.0;
const LIGHT_SPOT: f32 = 2.0;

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

/// One light probe as `probes` holds it (binding 10 of the lighting group,
/// ADR-0054): `GpuProbe` in the shaders.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuProbe {
    /// xyz: the box's least corner. w: 1 for box projection.
    box_min: [f32; 4],
    /// xyz: the box's greatest corner. w: zero.
    box_max: [f32; 4],
    /// xyz: the capture point, the box's centre. w: zero.
    position: [f32; 4],
    /// xyz: the blend distance along each axis. w: zero.
    blend: [f32; 4],
    /// `ibl::ProbeIbl::sh_local`: local radiance (rgb), sky visibility (w).
    sh_local: [[f32; 4]; 9],
    /// `ibl::ProbeIbl::sh_bounce`.
    sh_bounce: [[f32; 4]; 9],
}

/// A validated `LightProbe` (ADR-0054), in entity order.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ProbeVolume {
    /// The capture point and the box's centre.
    center: Vec3,
    /// Half the box's size.
    half: Vec3,
    /// Per axis.
    blend_distance: Vec3,
    box_projection: bool,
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

/// Angular radius of a cube face's region, around its axis: the angle to a
/// corner, `acos(1 / √3)`, in degrees. A cone reaches a face when its axis
/// is within its outer angle plus this of the face's axis.
const CUBE_FACE_ANGULAR_RADIUS_DEGREES: f64 = 54.735_610_317_245_35;

/// One local shadow view as `shadow_views` holds it (binding 9 of the
/// lighting group, ADR-0051).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuShadowView {
    view_proj: [[f32; 4]; 4],
    /// x: one texel's world size per meter of view depth. y, z: the
    /// normal offset and depth bias, in those texels. w: zero.
    params: [f32; 4],
}

/// One frame's lights: the fixed-size uniform plus the variable-length
/// list that goes in the storage buffer (ADR-0030).
#[derive(Debug, Clone)]
struct Lights {
    uniforms: LightingUniforms,
    /// Every light, in entity-id order. Never longer than `MAX_LIGHTS`.
    list: Vec<GpuLight>,
    /// Every local light's shadow views (ADR-0051), in light order, each
    /// light's faces in mask order. Never longer than
    /// `MAX_LOCAL_SHADOW_VIEWS`.
    shadow_views: Vec<GpuShadowView>,
    /// Each shadow view's spot cone, for culling (`None` for a point
    /// light's faces): parallel to `shadow_views`.
    shadow_cones: Vec<Option<SpotCone>>,
    /// The ground standing in below the horizon (ADR-0045), when
    /// `ground_albedo` is set.
    ground: Option<GroundLighting>,
    /// What the haze scatters toward the eye (ADR-0071), when there's
    /// haze. The sky's color depends on the prefiltered maps, so `draw()`
    /// builds the table.
    haze: Option<HazeColor>,
}

/// What a frame's ground radiance is made of (ADR-0045). The sky's share
/// depends on the prefiltered maps, which `extract_scene` doesn't load, so
/// `draw()` finishes it: radiance = `albedo × (direct + sky)`.
#[derive(Debug, Clone, Copy)]
struct GroundLighting {
    /// `[environment] ground_albedo`.
    albedo: [f32; 3],
    /// Irradiance over π that every directional light gives an open,
    /// upward-facing plane: `Σ color × intensity × max(−direction.y, 0) / π`.
    direct: [f32; 3],
}

/// The lighting bind group's uniform (binding 0): per-frame lighting state
/// other than the light list itself.
#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct LightingUniforms {
    /// The directional shadow caster's cascades (ADR-0052), nearest first:
    /// each one's light-space view-projection matrix and, in `params`, x
    /// its texel's world size, y and z the normal offset and depth bias in
    /// those texels, w the view depth its slice ends at. Meaningless when
    /// `shadow_caster_index < 0`.
    cascades: [GpuShadowView; SHADOW_CASCADES],
    /// The view depth at which each cascade starts blending into the next
    /// (or, for the last, fading out), one per lane.
    cascade_blend: [f32; 4],
    /// xyz: the camera's position, from which the shader measures a
    /// receiver's view depth to pick its cascade. w: unused.
    shadow_camera: [f32; 4],
    /// xyz: the camera's unit view direction. w: unused.
    shadow_forward: [f32; 4],
    /// Number of entries in `Lights::list` (the storage buffer is larger).
    count: u32,
    /// Index into `Lights::list` of the scene's directional shadow caster,
    /// or `-1` if none. `extract_scene` guarantees at most one; a local
    /// caster's shadow is its slot in `GpuLight` instead (ADR-0051).
    shadow_caster_index: i32,
    _pad: [u32; 2],
    /// Image-based lighting (ADR-0031). x: environment intensity (the
    /// map's `map_intensity`, or the fallback's `intensity`). y, z:
    /// cos/sin of the map's rotation around +Y. w: the prefiltered
    /// specular cube's last mip (roughness 1).
    ibl: [f32; 4],
    /// Diffuse irradiance (E/π) as 9 SH coefficients, rgb — see
    /// `ibl::Ibl::irradiance_sh`. Filled in by `draw()` from the cached
    /// environment, since `extract_scene` doesn't load assets.
    irradiance_sh: [[f32; 4]; 9],
    /// The crossfade's second environment, `map_b` (ADR-0040). x: its
    /// intensity. y, z: cos/sin of its rotation. w: `map_blend`, the
    /// weight of `map_b`; at 0 the shader never reads the rest.
    ibl_b: [f32; 4],
    /// `map_b`'s irradiance SH, like `irradiance_sh`.
    irradiance_sh_b: [[f32; 4]; 9],
    /// The ground below the horizon (ADR-0045). rgb: its radiance. w: 1
    /// when there is one; at 0 the shader never reads it or the lobe.
    ground: [f32; 4],
    /// `ibl::ground_lobe()`, four entries per vec4: the share of each
    /// prefiltered level's lobe below the horizon. Zero without a ground.
    ground_lobe: [[f32; 4]; GROUND_LOBE_VEC4S],
    /// Light probes (ADR-0054). x: how many of `probes` are live; at 0
    /// the shader reads nothing of them. y, z, w: zero.
    probe_count: [f32; 4],
    /// rgb: the scale on the probes' bounce layer, the sky's irradiance
    /// on an upward plane over π (`sky_irradiance`). w: zero.
    probe_bounce: [f32; 4],
    /// Distance haze (ADR-0071). x: the extinction per metre at the
    /// camera's height. y: `height_falloff`. z: `start_distance`. w: 1
    /// with haze. Only the pipelines built with the shaders' `HAZE`
    /// override read this and what follows.
    haze: [f32; 4],
    /// xyz: the camera's position, where every view ray starts. w: zero.
    haze_origin: [f32; 4],
    /// rgb: the sun's irradiance times `sun_scatter`. w: `sun_anisotropy`.
    haze_sun: [f32; 4],
    /// xyz: the unit direction toward the sun. w: zero.
    haze_sun_dir: [f32; 4],
    /// The inscattered color by direction, in the world's frame:
    /// `HAZE_AZIMUTHS` entries per row of `ibl::HAZE_ELEVATIONS`, rgb.
    /// Built by `haze_sky_table` each frame.
    haze_sky: [[f32; 4]; HAZE_SKY_VEC4S],
}

/// Entries per row of the frame's haze table (ADR-0071), every 15°.
const HAZE_AZIMUTHS: usize = 24;
/// `haze_sky`'s length in vec4s.
const HAZE_SKY_VEC4S: usize = HAZE_AZIMUTHS * ibl::HAZE_ELEVATIONS.len();

/// `ground_lobe`'s length in vec4s.
const GROUND_LOBE_VEC4S: usize = ibl::SPECULAR_LEVELS as usize * ibl::GROUND_LOBE_ENTRIES / 4;

/// Which environment the IBL resources were built from. When a frame's key
/// matches the cached one, nothing is recomputed or re-uploaded.
#[derive(Debug, Clone, PartialEq)]
enum IblSource {
    /// An imported map (by content hash), its `map_lighting_clamp`, and
    /// whether its lower half is zeroed for a ground (ADR-0045).
    Map {
        hash: String,
        clamp: f32,
        ground: bool,
    },
    /// The hemisphere sky/ground fallback.
    Gradient { sky: [f32; 3], ground: [f32; 3] },
}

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
/// array is built once in `RenderContext::from_core`, not per frame.
const SHADOW_MAP_SIZE: u32 = 2048;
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
const SHADOW_CASTER_REACH: f32 = 200.0;
/// Each cascade is rendered this many texels past its bounding sphere on
/// every side, so a receiver at the sphere's edge, offset along its normal
/// and filtered by the PCF kernel, never reads past the layer's edge
/// (ADR-0052; the same margin as a local view's, ADR-0051).
const SHADOW_CASCADE_GUARD_TEXELS: f32 = 5.0;
/// The sun's normal offset (ADR-0033), in texels of the receiver's
/// cascade, times sin θ.
const SHADOW_NORMAL_OFFSET_TEXELS: f32 = 2.0;
/// The sun's depth bias (ADR-0052), in texels of the receiver's cascade:
/// the receiver moves this far toward the light, which lowers its
/// reference depth without moving its texel. Was a fixed 0.0015 of the old
/// volume's 60 m depth range (9 cm, 3.6 of its 2.5 cm texels).
const SHADOW_DEPTH_BIAS_TEXELS: f32 = 2.0;

struct TextDrawable {
    content: String,
    x: f32,
    y: f32,
    size: f32,
    color: [f32; 4],
    font: Option<String>,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ScreenUniform {
    size: [f32; 2],
    _pad: [f32; 2],
}

/// `tonemap_shader.wgsl`'s uniform — see that file for each field.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct TonemapParams {
    exposure_scale: f32,
    curve: u32,
    encode_srgb: u32,
    bloom_strength: f32,
    bloom_scale: f32,
    _pad: [u32; 3],
}

/// The scene camera's tone-mapping inputs, extracted from `Camera`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct TonemapSettings {
    /// Stops (EV); the shader multiplies radiance by `2^exposure`.
    exposure: f32,
    operator: Tonemap,
    /// `Camera.bloom`, validated to `[0, 1]`; `0` skips the bloom passes.
    bloom: f32,
}

/// The most levels a bloom chain has (ADR-0038). Only very large frames
/// reach it: `bloom_level_count` stops the chain when its smallest level's
/// short side is 4–7 texels, which takes 8 levels at 1024 px and up.
const MAX_BLOOM_LEVELS: u32 = 8;

/// How many levels the bloom chain has for a `width`x`height` frame. Level
/// `i` is the frame halved `i + 1` times (`bloom_level_size`). The chain
/// stops two halvings short of 1 texel on the short side, so its last level
/// is 4–7 texels across: the glow's reach is then a fixed fraction of the
/// frame, whatever its resolution. Never 0, so a 1x1 or 3x2 frame still
/// gets a valid (if pointless) one-level chain rather than a panic.
fn bloom_level_count(width: u32, height: u32) -> u32 {
    width
        .min(height)
        .max(1)
        .ilog2()
        .saturating_sub(2)
        .clamp(1, MAX_BLOOM_LEVELS)
}

/// The size of bloom level `level`: the frame halved `level + 1` times,
/// rounding down, but never below 1 texel on either axis.
fn bloom_level_size(width: u32, height: u32, level: u32) -> (u32, u32) {
    (
        (width >> (level + 1)).max(1),
        (height >> (level + 1)).max(1),
    )
}

/// One particle as `particle_shader.wgsl` reads it, per instance.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct ParticleInstance {
    /// xyz: world-space center. w: billboard width in meters.
    center_size: [f32; 4],
    /// rgb: linear radiance. w: 1 if the emitter has a sprite texture.
    color_textured: [f32; 4],
}

/// `particle_shader.wgsl`'s per-frame uniform — see that file.
#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ParticleFrameUniform {
    view_proj: [[f32; 4]; 4],
    right: [f32; 4],
    up: [f32; 4],
    /// `LightingUniforms::haze` and `haze_origin` (ADR-0071): a particle's
    /// light is dimmed by the haze between it and the camera.
    haze: [f32; 4],
    haze_origin: [f32; 4],
}

/// Every live particle in the scene this frame (ADR-0039), evaluated on
/// the CPU by `extract_scene`: one instance array, split into one batch per
/// emitter (entity order) so each draw binds that emitter's sprite.
#[derive(Debug, Default)]
struct ExtractedParticles {
    instances: Vec<ParticleInstance>,
    /// `(sprite texture hash, instance range)`, one per emitter with live
    /// particles.
    batches: Vec<(Option<String>, std::ops::Range<u32>)>,
    /// The camera's world-space right and up vectors (`w` unused): the
    /// view matrix's first two rows, so each quad lies in the view plane.
    right: [f32; 4],
    up: [f32; 4],
}

/// `sky_shader.wgsl`'s uniform — see that file for each field.
#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct SkyParams {
    inv_view_proj: [[f32; 4]; 4],
    params: [f32; 4],
    params_b: [f32; 4],
    sun: [f32; 4],
    sun_radiance: [f32; 4],
}

/// A sky equirect as uploaded: the map's hash and the clamp its texels
/// were cut to (ADR-0042).
type SkyKey = (String, u32);

/// The scene's HDR environment map, when `[environment] map` is set: drawn
/// as the sky behind all geometry (ADR-0025).
#[derive(Debug, Clone)]
struct SkySettings {
    /// Content hash of the stored `WEFTENV1` blob, and its
    /// `map_lighting_clamp`: the visible sky is clamped like the lighting,
    /// so the map's own sun never shows (ADR-0042).
    map: (String, f32),
    /// The crossfade's second map (ADR-0040) and its clamp, when there is
    /// one.
    map_b: Option<(String, f32)>,
    params: SkyParams,
}

/// The per-size render targets one frame needs: a depth buffer and the HDR
/// color target, plus the tone-map bind group that samples the latter.
/// With MSAA (ADR-0032) the main pass draws into `msaa_view` and resolves
/// into `hdr_view`, and the depth buffer has the same sample count.
/// Cached in `RenderContext::targets` and rebuilt only when the output size
/// or sample count changes, so a live window doesn't allocate full-size
/// textures every frame.
struct FrameTargets {
    width: u32,
    height: u32,
    samples: u32,
    depth_view: wgpu::TextureView,
    /// The multisampled HDR color target; `None` when `samples == 1`, in
    /// which case the main pass draws straight into `hdr_view`.
    msaa_view: Option<wgpu::TextureView>,
    hdr_view: wgpu::TextureView,
    tonemap_bind_group: wgpu::BindGroup,
    /// One render-target view per bloom level, largest (half the frame)
    /// first — see `bloom_level_count`. Allocated with the other targets
    /// even when bloom is off, so the tone-map bind group always has a
    /// level 0 to bind.
    bloom_levels: Vec<wgpu::TextureView>,
    /// `bloom_down[i]` samples what downsample pass `i` reads to write
    /// level `i`: the resolved HDR frame for level 0, else level `i - 1`.
    bloom_down: Vec<wgpu::BindGroup>,
    /// `bloom_up[i]` samples level `i + 1`, which upsample pass `i` adds
    /// onto level `i`. One shorter than `bloom_levels`.
    bloom_up: Vec<wgpu::BindGroup>,
}

/// The pipelines that draw into the main HDR pass, built for one MSAA
/// sample count — a pipeline's sample count must match its attachments'.
#[derive(Clone)]
struct MainPipelines {
    static_mesh: wgpu::RenderPipeline,
    skinned: wgpu::RenderPipeline,
    /// The same two, for `alpha_mode = "mask"` and `"blend"` materials
    /// (ADR-0048): only the fragment entry point differs.
    static_mask: wgpu::RenderPipeline,
    skinned_mask: wgpu::RenderPipeline,
    static_blend: wgpu::RenderPipeline,
    skinned_blend: wgpu::RenderPipeline,
    /// Double-sided materials' pipelines (ADR-0049), keyed by alpha mode
    /// and skinning: the same as the six above with no culling. Built on
    /// first use, since most scenes have no double-sided material.
    two_sided: HashMap<(AlphaMode, bool), wgpu::RenderPipeline>,
    /// Levels of detail while they crossfade (ADR-0068), keyed by alpha
    /// mode and double-sidedness: the same pipelines with a dithered
    /// fragment entry point. Built on first use, for the scenes that have
    /// levels. Never skinned.
    faded: HashMap<(AlphaMode, bool), wgpu::RenderPipeline>,
    /// Impostors (ADR-0069): a card facing the camera, coverage and
    /// crossfade as sample masks. Built on first use.
    impostor: Option<wgpu::RenderPipeline>,
    /// Terrain chunks (ADR-0070), whole and crossfading. Built on first
    /// use.
    terrain: Option<wgpu::RenderPipeline>,
    terrain_faded: Option<wgpu::RenderPipeline>,
    sky: wgpu::RenderPipeline,
    /// Additive billboards (ADR-0039), drawn after the sky.
    particles: wgpu::RenderPipeline,
}

/// The MSAA sample counts the main pass can use on this device: those both
/// `HDR_FORMAT` (rendered *and* resolved) and `DEPTH_FORMAT` support. Uses
/// the adapter's own answer when the device enabled adapter-specific format
/// features, WebGPU's guaranteed set (1 and 4) otherwise.
fn supported_msaa_counts(adapter: &wgpu::Adapter, device: &wgpu::Device) -> Vec<u32> {
    let flags = |format: wgpu::TextureFormat| {
        if device
            .features()
            .contains(wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES)
        {
            adapter.get_texture_format_features(format).flags
        } else {
            format.guaranteed_format_features(device.features()).flags
        }
    };
    let (hdr, depth) = (flags(HDR_FORMAT), flags(DEPTH_FORMAT));
    let resolvable = hdr.contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_RESOLVE);
    [1, 2, 4, 8, 16]
        .into_iter()
        .filter(|&n| {
            n == 1
                || (resolvable && hdr.sample_count_supported(n) && depth.sample_count_supported(n))
        })
        .collect()
}

/// `Camera.msaa` must be a power of two from 1 to 16 (ADR-0032). Checked at
/// extraction, before any GPU work; whether the adapter supports the count
/// is checked separately in `RenderContext::draw`.
fn validate_msaa(samples: u32) -> Result<u32, RenderError> {
    match samples {
        1 | 2 | 4 | 8 | 16 => Ok(samples),
        n => Err(RenderError::InvalidMsaa(n)),
    }
}

/// `samples` against the counts both the HDR color and depth formats
/// support, and (past 1) can resolve.
fn check_msaa_supported(samples: u32, supported: &[u32]) -> Result<(), RenderError> {
    if supported.contains(&samples) {
        Ok(())
    } else {
        Err(RenderError::MsaaUnsupported {
            requested: samples,
            supported: supported.to_vec(),
        })
    }
}

/// A mesh's vertex and index buffers, its index count, and its box in its
/// own space, which every pass culls with (ADR-0055); `None` for a mesh
/// with no vertices.
type MeshBuffers = (wgpu::Buffer, wgpu::Buffer, u32, Option<Aabb>);

/// A skinned mesh's vertex and index buffers, its index count, and its
/// bounds per joint (ADR-0065), which its `JointPalette` poses into its
/// box each frame.
type SkinnedBuffers = (wgpu::Buffer, wgpu::Buffer, u32, Arc<SkinBounds>);

/// Instance/adapter/device/queue — the part of the GPU setup that a live
/// windowed loop and a one-shot offscreen render share identically.
/// Vulkan/Metal/DX12 (this engine's only targeted backends, per
/// ADR-0004/ADR-0010) don't need `InstanceDescriptor::display` pre-set —
/// `Instance::create_surface` derives both window and display handles from
/// the window value itself (wgpu's `SurfaceTarget::DisplayAndWindow`), so
/// headless and windowed instance construction share this one path; only
/// `compatible_surface` on the adapter request differs.
pub(crate) struct GraphicsCore {
    // Kept alive even though nothing reads it after adapter creation, out
    // of caution: an adapter/device are generally expected to be used
    // alongside the instance that created them, and keeping it costs
    // nothing. (The actual root cause of a SIGSEGV hit while debugging this
    // phase turned out to be unrelated — see the `InstanceFlags::empty()`
    // comment in `make_instance` and ADR-0010 — but there's no reason to
    // reintroduce an early drop this crate never needed in the first
    // place.)
    #[allow(dead_code)]
    instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
}

impl GraphicsCore {
    pub(crate) fn new_headless(backends: wgpu::Backends) -> Result<Self, RenderError> {
        let instance = Self::make_instance(backends);
        pollster::block_on(Self::request(instance, None))
    }

    /// Builds a core plus a `Surface` for `window`. Returns the surface
    /// separately (rather than storing it here) since `RenderContext` — the
    /// type built from this core — has no notion of a presentation target;
    /// only `WindowRenderer` (which owns this surface) does.
    pub(crate) fn new_windowed(
        window: std::sync::Arc<winit::window::Window>,
        backends: wgpu::Backends,
    ) -> Result<(Self, wgpu::Surface<'static>), RenderError> {
        let instance = Self::make_instance(backends);
        let surface = instance
            .create_surface(window)
            .map_err(|e| RenderError::SurfaceCreateFailed(e.to_string()))?;
        let core = pollster::block_on(Self::request(instance, Some(&surface)))?;
        Ok((core, surface))
    }

    fn make_instance(backends: wgpu::Backends) -> wgpu::Instance {
        wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends,
            // Explicitly no DEBUG/VALIDATION (wgpu's debug-build default,
            // via `InstanceFlags::from_build_config`) — with it on, wgpu-hal
            // tags every resource via `VK_EXT_debug_utils`
            // `set_object_name`, which was root-caused (via gdb) to
            // segfault inside `libvulkan.so.1` under concurrent Vulkan
            // instance creation from multiple threads (this project's own
            // test suite; see ADR-0010). Not needed at runtime regardless.
            flags: wgpu::InstanceFlags::empty(),
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        })
    }

    async fn request(
        instance: wgpu::Instance,
        compatible_surface: Option<&wgpu::Surface<'_>>,
    ) -> Result<Self, RenderError> {
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::None,
                compatible_surface,
                force_fallback_adapter: false,
                ..Default::default()
            })
            .await
            .map_err(|e| RenderError::AdapterRequestFailed(e.to_string()))?;

        // Adapter-specific format features unlock the MSAA counts beyond
        // WebGPU's guaranteed 1 and 4 (radv adds 2 and 8, lavapipe adds 8)
        // for a `Camera.msaa` that asks for them (ADR-0032). Requested only
        // when offered, so no adapter is turned away for lacking it.
        let required_features =
            adapter.features() & wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("weft-render-device"),
                required_features,
                ..Default::default()
            })
            .await
            .map_err(|e| RenderError::DeviceRequestFailed(e.to_string()))?;

        Ok(Self {
            instance,
            adapter,
            device,
            queue,
        })
    }
}

/// Everything device-dependent: shaders, bind group layouts, the 3D
/// pipelines (which always target `HDR_FORMAT`), UI/tone-map pipeline
/// caches (keyed by output format, since an offscreen render and a
/// windowed surface may use different formats), size-keyed frame targets,
/// and every mesh/texture/sampler resource — built once and reused across
/// frames. Persisting this (instead of rebuilding it on every call, as the
/// pre-Phase-8 code did) is what makes a real-time loop viable: mesh and
/// texture uploads stop happening every single frame.
pub struct RenderContext {
    // Rust drops struct fields in declaration order (top to bottom) — the
    // opposite of local-variable drop order (reverse declaration), which is
    // what the pre-Phase-8 single-function `render()` relied on implicitly
    // (device/instance declared first, so dropped last). `core` is
    // declared *last* here purely as a defensive precaution so every GPU
    // resource below (which depends on `core.device`) is still dropped
    // before it, matching that same safe ordering — not a confirmed fix for
    // any specific bug (the actual SIGSEGV root-caused during this phase
    // was the `set_object_name`/debug-labels issue fixed in
    // `make_instance`; see ADR-0010), just no reason to risk the opposite.
    // Group 0 of every mesh pipeline (ADR-0055, `draw_bindings.wgsl`): the
    // view and material uniforms at dynamic offsets `draw_stride` apart,
    // the frame's model matrices and visible lists. `main_draws` holds the
    // frame's, `capture_draws` the light probes' captures'; each grows and
    // is never shrunk. `stats` is what the last frame drew.
    draw_layout: wgpu::BindGroupLayout,
    draw_stride: usize,
    main_draws: Option<DrawBuffers>,
    capture_draws: Option<DrawBuffers>,
    stats: RenderStats,
    // What the last frames drew from, kept across frames (ADR-0058): the
    // drawables, their GPU state, the frame's tables and each view's
    // batches. Taken out of `self` while a frame draws from it.
    drawable_cache: DrawableCache,
    // Set by the mesh and texture caches when they evict an entry, which a
    // cached drawable may still hold (`prepare_cached`).
    assets_evicted: bool,
    // What each shadow map layer holds, by the frame that last drew it
    // (ADR-0058): a pass whose key matches would draw the same depth again,
    // so it's skipped. Cleared whenever anything else writes the layers (a
    // probe capture) or they're reallocated.
    shadow_layers: HashMap<ShadowLayer, ShadowLayerKey>,
    // How many of the last frame's shadow views were drawn, not kept.
    shadow_passes_drawn: u32,
    texture_bind_group_layout: wgpu::BindGroupLayout,
    // The 3D pipelines always target `HDR_FORMAT`, whatever the output
    // format, but their sample count follows `Camera.msaa` (ADR-0032), so
    // they're cached per sample count, and with or without haze, and built
    // on first use from these shaders and layouts. `main_pipelines` holds
    // the static, skinned, and sky pipelines for each pair seen; `msaa_supported` is what this
    // device can do, checked before any of them is built.
    shader: wgpu::ShaderModule,
    pipeline_layout: wgpu::PipelineLayout,
    skinned_shader: wgpu::ShaderModule,
    skinned_pipeline_layout: wgpu::PipelineLayout,
    sky_shader: wgpu::ShaderModule,
    sky_pipeline_layout: wgpu::PipelineLayout,
    main_pipelines: HashMap<(u32, bool), MainPipelines>,
    msaa_supported: Vec<u32>,
    sampler: wgpu::Sampler,
    // Shared 1x1 white view — the "no texture here" default for *any* of
    // the texture bind group's slots (base color, and since Phase 2,
    // metallic-roughness too): white is simultaneously a no-op color tint
    // and a no-op rough/metal multiplier, so one texture covers both.
    white_view: wgpu::TextureView,
    // Shared 1x1 flat-tangent-space-normal view `(128,128,255)` — decodes to
    // `(0,0,1)`, the "no perturbation" default for the normal-map slot
    // (Phase 3). Plain white would decode to an out-of-range direction, so
    // this can't reuse `white_view`.
    flat_normal_view: wgpu::TextureView,
    white_bind_group: wgpu::BindGroup,
    cube_buffers: MeshBuffers,
    /// An impostor's card (ADR-0069): four corners whose UVs place them on
    /// the card, at corners of the unit sphere's box, which bounds it.
    impostor_buffers: MeshBuffers,
    plane_buffers: MeshBuffers,
    sphere_buffers: MeshBuffers,
    // Keyed by (mesh_hash, tangent_hash) — Phase 3 lets a `MeshRef`
    // reference an independent tangent-data asset, so the bare mesh hash no
    // longer uniquely identifies the vertex buffer a drawable needs (same
    // reasoning `texture_cache`/`skin_cache` already apply).
    mesh_cache: LruCache<(String, Option<String>), MeshBuffers>,
    // Keyed by every texture slot a material can fill (`MaterialTextures`):
    // since Phase 2 a material references several independent textures, so
    // no one hash alone identifies the bind group a drawable needs.
    texture_cache: LruCache<MaterialTextures, wgpu::BindGroup>,
    // Skinned mesh pass — a second shader/pipeline (opaque, same depth
    // settings as the 3D pipeline; not alpha-blended like the UI pass
    // below) with a third bind group carrying a per-draw joint-matrix
    // storage buffer. See ADR-0015.
    joint_bind_group_layout: wgpu::BindGroupLayout,
    // Keyed by (mesh_hash, skin_hash) — a mesh could in principle be
    // referenced with different skins, though `engine import` never
    // produces that today.
    skin_cache: LruCache<(String, String, Option<String>), SkinnedBuffers>,
    // The skinned meshes' joint matrices, one buffer per entity (Phase 6),
    // updated in place each frame and evicted at the end of `draw()` once
    // its entity is gone. Shared by the main, shadow and capture passes,
    // which all fill it from the same `JointPalette` matrices.
    joint_pool: HashMap<hecs::Entity, (wgpu::Buffer, wgpu::BindGroup)>,
    // UI/text pass — a second shader/pipeline (alpha-blended, depth-always)
    // reusing `texture_bind_group_layout` above for its glyph atlas
    // textures, since an R8Unorm atlas fits that same layout shape. See
    // ADR-0014. It has its own `ui_sampler`: glyphs draw at 1:1 in screen
    // space, so the material sampler's anisotropic filtering (ADR-0026)
    // would only blur them, differently per driver.
    ui_sampler: wgpu::Sampler,
    ui_shader: wgpu::ShaderModule,
    ui_bind_group_layout: wgpu::BindGroupLayout,
    ui_pipeline_layout: wgpu::PipelineLayout,
    ui_pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    default_atlas: GlyphAtlas,
    font_cache: LruCache<String, GlyphAtlas>,
    // Lights (Phase 4) — one shared bind group carrying every light in the
    // scene. Shared by both the plain and skinned pipelines. Since Phase 5
    // this layout also carries the shadow map texture/sampler (bindings
    // 1/2) — adding a fourth bind group for them would exceed wgpu's
    // confirmed default `max_bind_groups` limit on the skinned pipeline,
    // already at 4. Built once here, not per `draw()` call (Phase 6) —
    // `shadow_map_view` was already stable across frames, and
    // `lights_buffer` now is too (updated via `queue.write_buffer` each
    // frame instead of recreated), so the bind group itself never needs to
    // change shape frame to frame.
    //
    // Since ADR-0030 the light list itself is a separate storage buffer
    // (binding 3), allocated once at `MAX_LIGHTS` capacity so the bind
    // group still never changes shape; `lights_buffer` holds the rest.
    lights_buffer: wgpu::Buffer,
    light_list_buffer: wgpu::Buffer,
    lights_bind_group: wgpu::BindGroup,
    // Kept to rebuild `lights_bind_group` when the local shadow maps grow
    // (ADR-0051), the one time its shape changes.
    lights_bind_group_layout: wgpu::BindGroupLayout,
    shadow_sampler: wgpu::Sampler,
    brdf_lut_view: wgpu::TextureView,
    ibl_sampler: wgpu::Sampler,
    // Local lights' shadow maps (ADR-0051): a depth texture array, one
    // `LOCAL_SHADOW_SIZE`² layer per view, allocated on first use and
    // grown (never shrunk) to the most views a frame has needed, rounded
    // up to a power of two. Until then binding 8 holds a 1x1 placeholder
    // no light reads. `local_shadow_layers` are the per-layer render
    // targets; `shadow_views_buffer` (binding 9) is allocated once at
    // `MAX_LOCAL_SHADOW_VIEWS`.
    local_shadow_layers: Vec<wgpu::TextureView>,
    local_shadow_array_view: wgpu::TextureView,
    shadow_views_buffer: wgpu::Buffer,
    // Shadow map render pass (Phase 5) — depth-only, fixed resolution
    // (`SHADOW_MAP_SIZE`): built once here, not per `draw()` call (the
    // shadow map's size never depends on the output surface's width/height
    // the way the main depth buffer does). The shader/pipeline-layouts that
    // build these pipelines aren't kept — nothing rebuilds a shadow
    // pipeline lazily, so once built there's no further use for them.
    //
    // Indexed `[two_sided][cutout][skinned]`. Cutouts (ADR-0048) have a
    // fragment stage that drops texels under the material's cutoff, so
    // they need the material textures too; every other drawable is
    // depth-only. Double-sided materials (ADR-0049) and meshes with
    // `MeshRef.two_sided_shadow` (ADR-0053) draw with no culling.
    shadow_pipelines: [[[wgpu::RenderPipeline; 2]; 2]; 2],
    /// Impostors' shadows (ADR-0069): their cards facing the light.
    impostor_shadow_pipeline: wgpu::RenderPipeline,
    // The sun's cascades (ADR-0052): the array view the lighting group
    // binds (binding 1) and one render target per cascade.
    shadow_map_view: wgpu::TextureView,
    cascade_layers: Vec<wgpu::TextureView>,
    // Tone-map pass (rendering design doc, step 1) — a fullscreen triangle
    // reading `FrameTargets::hdr_view` and writing the output format, so
    // its pipeline is cached per output format like the UI pipeline's.
    tonemap_shader: wgpu::ShaderModule,
    tonemap_bind_group_layout: wgpu::BindGroupLayout,
    tonemap_pipeline_layout: wgpu::PipelineLayout,
    tonemap_pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    tonemap_params_buffer: wgpu::Buffer,
    // Bloom (ADR-0038): fullscreen passes between the main pass and the
    // tone map, all writing `HDR_FORMAT`, so built once here. The chain's
    // textures and bind groups are per size, in `FrameTargets`.
    bloom_bind_group_layout: wgpu::BindGroupLayout,
    bloom_sampler: wgpu::Sampler,
    bloom_downsample_karis: wgpu::RenderPipeline,
    bloom_downsample: wgpu::RenderPipeline,
    bloom_upsample: wgpu::RenderPipeline,
    // Sky pass (ADR-0025) — a fullscreen triangle at the far plane, drawn
    // last in the main pass. Its bind group holds the environment map and
    // the crossfade's second map (ADR-0040; the first again when there's
    // none), so it's rebuilt only when either hash changes. Uploaded maps
    // are kept by hash, two at most, so changing one map of the pair
    // doesn't re-upload the other.
    sky_bind_group_layout: wgpu::BindGroupLayout,
    sky_sampler: wgpu::Sampler,
    sky_params_buffer: wgpu::Buffer,
    sky_views: LruCache<SkyKey, wgpu::TextureView>,
    sky_cache: Option<((SkyKey, Option<SkyKey>), wgpu::BindGroup)>,
    // Particles (ADR-0039): additive billboards drawn last in the main
    // pass. One bind group per sprite texture (`None` binds 1x1 white and
    // the shader draws a soft disc), sharing one per-frame uniform. The
    // instance buffer grows to the largest frame seen and is rewritten
    // each frame.
    particle_shader: wgpu::ShaderModule,
    particle_bind_group_layout: wgpu::BindGroupLayout,
    particle_pipeline_layout: wgpu::PipelineLayout,
    particle_sampler: wgpu::Sampler,
    particle_frame_buffer: wgpu::Buffer,
    particle_bind_groups: LruCache<Option<String>, wgpu::BindGroup>,
    particle_instances: Option<wgpu::Buffer>,
    // Image-based lighting (ADR-0031). The prefiltered specular cube is
    // allocated once at a fixed size and bound once in `lights_bind_group`
    // (bindings 4-6, with the BRDF LUT and sampler); a new environment
    // only rewrites its texels, so the bind group never changes shape.
    //
    // The crossfade (ADR-0040) has a second, identical cube for `map_b`
    // at binding 7, always allocated so the bind group keeps one shape.
    // Each slot is rebuilt only when its own source changes, so ramping
    // `map_blend` never prefilters anything.
    ibl_specular: wgpu::Texture,
    ibl_source: Option<IblSource>,
    ibl_irradiance_sh: [[f32; 4]; 9],
    /// The sky's irradiance on an upward plane (`ibl::Ibl::sky_up`), for
    /// the ground's radiance (ADR-0045).
    ibl_sky_up: [f32; 3],
    /// The sky's color for haze, in the map's frame (`ibl::Ibl::haze_sky`,
    /// ADR-0071).
    ibl_haze_sky: Vec<[f32; 3]>,
    ibl_specular_b: wgpu::Texture,
    ibl_source_b: Option<IblSource>,
    ibl_irradiance_sh_b: [[f32; 4]; 9],
    ibl_sky_up_b: [f32; 3],
    ibl_haze_sky_b: Vec<[f32; 3]>,
    // Light probes (ADR-0054). `probe_buffer` (binding 10) holds every
    // probe's box and SH, allocated once at `MAX_LIGHT_PROBES`;
    // `probe_cubes` (binding 11) is a cube array, two cubes per probe,
    // grown (never shrunk) to a power of two of probes, a 1x1 placeholder
    // until a scene has one, which rebuilds the lighting bind group.
    // `probe_key` is everything the last capture saw, byte for byte; a
    // frame whose probes would see anything else recaptures them, so a
    // reused context renders exactly what a fresh one would.
    probe_buffer: wgpu::Buffer,
    probe_cubes: wgpu::Texture,
    probe_capacity: usize,
    probe_key: Option<Vec<u8>>,
    // The capture's pipelines: the mesh shaders' `fs_capture*` entry
    // points into two `PROBE_FORMAT` targets, with group 0 the shadow
    // passes' dynamic-offset uniforms. Keyed by alpha mode, skinning and
    // double-sidedness, and built on first use.
    capture_pipeline_layout: wgpu::PipelineLayout,
    skinned_capture_pipeline_layout: wgpu::PipelineLayout,
    capture_pipelines: HashMap<(AlphaMode, bool, bool), wgpu::RenderPipeline>,
    // Heightmap terrain (ADR-0070): its layout, shader, textures, chunk
    // meshes and geometries.
    terrain: TerrainGpu,
    targets: Option<FrameTargets>,
    core: GraphicsCore,
}

fn vertex_layout() -> wgpu::VertexBufferLayout<'static> {
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<Vertex>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &[
            wgpu::VertexAttribute {
                offset: 0,
                shader_location: 0,
                format: wgpu::VertexFormat::Float32x3,
            },
            wgpu::VertexAttribute {
                offset: std::mem::size_of::<[f32; 3]>() as wgpu::BufferAddress,
                shader_location: 1,
                format: wgpu::VertexFormat::Float32x3,
            },
            wgpu::VertexAttribute {
                offset: (std::mem::size_of::<[f32; 3]>() * 2) as wgpu::BufferAddress,
                shader_location: 2,
                format: wgpu::VertexFormat::Float32x2,
            },
            wgpu::VertexAttribute {
                offset: (std::mem::size_of::<[f32; 3]>() * 2 + std::mem::size_of::<[f32; 2]>())
                    as wgpu::BufferAddress,
                shader_location: 3,
                format: wgpu::VertexFormat::Float32x4,
            },
        ],
    }
}

/// `ParticleInstance`, stepped once per instance: the six vertices of a
/// particle's quad come from `vertex_index` (ADR-0039).
fn particle_instance_layout() -> wgpu::VertexBufferLayout<'static> {
    const ATTRIBUTES: [wgpu::VertexAttribute; 2] =
        wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4];
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<ParticleInstance>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &ATTRIBUTES,
    }
}

fn skinned_vertex_layout() -> wgpu::VertexBufferLayout<'static> {
    const JOINTS_OFFSET: wgpu::BufferAddress = (std::mem::size_of::<[f32; 3]>() * 2
        + std::mem::size_of::<[f32; 2]>())
        as wgpu::BufferAddress;
    const TANGENT_OFFSET: wgpu::BufferAddress = JOINTS_OFFSET
        + std::mem::size_of::<[u32; 4]>() as wgpu::BufferAddress
        + std::mem::size_of::<[f32; 4]>() as wgpu::BufferAddress;
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<SkinnedVertex>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &[
            wgpu::VertexAttribute {
                offset: 0,
                shader_location: 0,
                format: wgpu::VertexFormat::Float32x3,
            },
            wgpu::VertexAttribute {
                offset: std::mem::size_of::<[f32; 3]>() as wgpu::BufferAddress,
                shader_location: 1,
                format: wgpu::VertexFormat::Float32x3,
            },
            wgpu::VertexAttribute {
                offset: (std::mem::size_of::<[f32; 3]>() * 2) as wgpu::BufferAddress,
                shader_location: 2,
                format: wgpu::VertexFormat::Float32x2,
            },
            wgpu::VertexAttribute {
                offset: JOINTS_OFFSET,
                shader_location: 3,
                format: wgpu::VertexFormat::Uint32x4,
            },
            wgpu::VertexAttribute {
                offset: JOINTS_OFFSET + std::mem::size_of::<[u32; 4]>() as wgpu::BufferAddress,
                shader_location: 4,
                format: wgpu::VertexFormat::Float32x4,
            },
            wgpu::VertexAttribute {
                offset: TANGENT_OFFSET,
                shader_location: 5,
                format: wgpu::VertexFormat::Float32x4,
            },
        ],
    }
}

/// Shared by the static, skinned, and UI pipelines — those three
/// `RenderPipelineDescriptor`s are ~95% identical, differing only in the
/// params below. `depth` is `Some((write_enabled, compare))` for a pass with
/// a depth attachment, `None` for one without (the UI pass, which runs
/// after tone mapping against the output target alone). `sample_count` is
/// the main pass's MSAA count for the 3D pipelines and 1 for the UI pass
/// (ADR-0032). `fragment_entry_point` picks the alpha mode's entry point
/// for the 3D pipelines (ADR-0048). Everything else (the vertex entry point, `compilation_options`,
/// `write_mask`, `topology`/`front_face`, `depth_stencil.format`,
/// `stencil`/`bias` defaults, `multiview_mask`/`cache`) is the same across
/// all three call sites.
#[allow(clippy::too_many_arguments)]
fn build_pipeline(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    fragment_entry_point: &str,
    vertex_buffer_layout: wgpu::VertexBufferLayout,
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
    cull_mode: Option<wgpu::Face>,
    depth: Option<(bool, wgpu::CompareFunction)>,
    sample_count: u32,
    haze: bool,
) -> wgpu::RenderPipeline {
    // A main-pass pipeline that draws haze (ADR-0071) sets the shaders'
    // `HAZE` override; without it they compile as if haze didn't exist.
    let constants: &[(&str, f64)] = if haze { &[("HAZE", 1.0)] } else { &[] };
    let options = || wgpu::PipelineCompilationOptions {
        constants,
        ..Default::default()
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            // An impostor's card (ADR-0069) has its own vertex stage.
            entry_point: Some(match fragment_entry_point {
                "fs_impostor" => "vs_impostor",
                "fs_terrain" | "fs_terrain_faded" | "fs_capture_terrain" => "vs_terrain",
                _ => "vs_main",
            }),
            buffers: &[Some(vertex_buffer_layout)],
            compilation_options: options(),
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(fragment_entry_point),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: options(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode,
            ..Default::default()
        },
        depth_stencil: depth.map(|(write_enabled, compare)| wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(write_enabled),
            depth_compare: Some(compare),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState {
            count: sample_count,
            ..Default::default()
        },
        multiview_mask: None,
        cache: None,
    })
}

/// Depth-only twin of `build_pipeline` (Phase 5): no fragment stage at all
/// (`fragment: None` — valid per `RenderPipelineDescriptor`, confirmed for a
/// pass with no color attachments), so it can't share `build_pipeline`
/// itself without several dead parameters (format/blend/cull_mode all stop
/// applying to a shadow pass).
///
/// `fragment_entry_point` is `None` for every drawable but a cutout, whose
/// shadow pipeline has a fragment stage that discards texels under the
/// material's cutoff (ADR-0048).
#[allow(clippy::too_many_arguments)]
fn build_shadow_pipeline(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    entry_point: &str,
    fragment_entry_point: Option<&str>,
    vertex_buffer_layout: wgpu::VertexBufferLayout,
    bias: wgpu::DepthBiasState,
    cull_mode: Option<wgpu::Face>,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(entry_point),
            buffers: &[Some(vertex_buffer_layout)],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: fragment_entry_point.map(|entry_point| wgpu::FragmentState {
            module: shader,
            entry_point: Some(entry_point),
            targets: &[],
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
            bias,
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

/// Every resource in the lighting bind group (see its layout in
/// `RenderContext::from_core`).
struct LightsBindings<'a> {
    lights_buffer: &'a wgpu::Buffer,
    shadow_map_view: &'a wgpu::TextureView,
    shadow_sampler: &'a wgpu::Sampler,
    light_list_buffer: &'a wgpu::Buffer,
    ibl_specular: &'a wgpu::Texture,
    brdf_lut_view: &'a wgpu::TextureView,
    ibl_sampler: &'a wgpu::Sampler,
    ibl_specular_b: &'a wgpu::Texture,
    local_shadow_maps: &'a wgpu::TextureView,
    shadow_views_buffer: &'a wgpu::Buffer,
    probe_buffer: &'a wgpu::Buffer,
    probe_cubes: &'a wgpu::Texture,
}

fn build_lights_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    b: &LightsBindings,
) -> wgpu::BindGroup {
    let cube_view = |texture: &wgpu::Texture| {
        texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::Cube),
            ..Default::default()
        })
    };
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("weft-lights-bind-group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: b.lights_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(b.shadow_map_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(b.shadow_sampler),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: b.light_list_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(&cube_view(b.ibl_specular)),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: wgpu::BindingResource::TextureView(b.brdf_lut_view),
            },
            wgpu::BindGroupEntry {
                binding: 6,
                resource: wgpu::BindingResource::Sampler(b.ibl_sampler),
            },
            wgpu::BindGroupEntry {
                binding: 7,
                resource: wgpu::BindingResource::TextureView(&cube_view(b.ibl_specular_b)),
            },
            wgpu::BindGroupEntry {
                binding: 8,
                resource: wgpu::BindingResource::TextureView(b.local_shadow_maps),
            },
            wgpu::BindGroupEntry {
                binding: 9,
                resource: b.shadow_views_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 10,
                resource: b.probe_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 11,
                resource: wgpu::BindingResource::TextureView(&b.probe_cubes.create_view(
                    &wgpu::TextureViewDescriptor {
                        dimension: Some(wgpu::TextureViewDimension::CubeArray),
                        ..Default::default()
                    },
                )),
            },
        ],
    })
}

/// The light probes' cube array (ADR-0054) for `probes` probes, two cubes
/// each, `PROBE_SIZE`² with every prefiltered level; zero probes is the
/// 1x1, one-cube placeholder bound until a scene has one.
fn probe_cube_array(device: &wgpu::Device, probes: usize) -> wgpu::Texture {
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

/// The local shadow maps' texture array (ADR-0051) with `layers` layers of
/// `LOCAL_SHADOW_SIZE`², as the array view the lighting group binds and one
/// render-target view per layer. `layers = 0` is the 1x1, one-layer
/// placeholder bound until a local light casts a shadow.
fn local_shadow_maps(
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
fn shadow_map_array(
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

/// Looks up `entity` in `pool`, updating its buffer's contents in place via
/// `queue.write_buffer` when it already exists and is the right size, or
/// creating a fresh buffer+bind-group (mirroring the pre-Phase-6
/// `create_buffer_init`+`create_bind_group` shape exactly) when it doesn't —
/// the mechanism the skinned joint-matrix pool uses (every other per-draw
/// value is in the frame's draw buffers, ADR-0055).
/// A size mismatch is never expected in practice (a skinned entity's joint
/// count is fixed by its skin, which doesn't change frame to frame) but
/// falls back
/// to a fresh allocation rather than risking a `write_buffer` panic.
#[allow(clippy::too_many_arguments)]
fn write_pooled_buffer<'a, K: std::hash::Hash + Eq + Copy>(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    pool: &'a mut HashMap<K, (wgpu::Buffer, wgpu::BindGroup)>,
    entity: K,
    label: &str,
    contents: &[u8],
    usage: wgpu::BufferUsages,
) -> &'a wgpu::BindGroup {
    let needs_new = match pool.get(&entity) {
        Some((buffer, _)) => buffer.size() != contents.len() as u64,
        None => true,
    };
    if needs_new {
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(label),
            contents,
            usage: usage | wgpu::BufferUsages::COPY_DST,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        });
        pool.insert(entity, (buffer, bind_group));
    } else {
        let (buffer, _) = pool.get(&entity).unwrap();
        queue.write_buffer(buffer, 0, contents);
    }
    &pool.get(&entity).unwrap().1
}

impl RenderContext {
    pub fn new_headless(backends: wgpu::Backends) -> Result<Self, RenderError> {
        Self::from_core(GraphicsCore::new_headless(backends)?)
    }

    pub(crate) fn from_core(core: GraphicsCore) -> Result<Self, RenderError> {
        let device = &core.device;

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("weft-shader"),
            // The fragment stage is shared with the skinned shader, which
            // declares the same bindings (ADR-0031).
            source: wgpu::ShaderSource::Wgsl(
                concat!(
                    include_str!("draw_bindings.wgsl"),
                    include_str!("shader.wgsl"),
                    include_str!("pbr_fragment.wgsl"),
                    include_str!("impostor_common.wgsl"),
                    include_str!("impostor.wgsl")
                )
                .into(),
            ),
        });

        // Group 0 of every mesh pipeline (ADR-0055).
        let draw_layout = draw_bind_group_layout(device);
        let draw_stride = std::mem::size_of::<ViewUniform>()
            .max(std::mem::size_of::<MaterialUniform>())
            .next_multiple_of(device.limits().min_uniform_buffer_offset_alignment as usize);

        let texture_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("weft-texture-layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                    // Metallic-roughness texture (Phase 2) — reuses the
                    // same sampler at binding 1, glTF's own base-color and
                    // metallic-roughness textures are required to be
                    // sampler-compatible, and this engine already has
                    // exactly one shared sampler.
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    // Normal map (Phase 3) — reuses the same shared sampler
                    // too, same reasoning as binding 2 above.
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
                    // Emissive texture (ADR-0037) — a slot in this group,
                    // not a new group: the skinned pipeline is already at
                    // wgpu's default 4. Same shared sampler.
                    wgpu::BindGroupLayoutEntry {
                        binding: 4,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    // Occlusion map (ADR-0043), R channel, linear. Often
                    // the same texture as binding 2 (an ORM/ARM map), in
                    // which case it's the same view, not a second upload.
                    wgpu::BindGroupLayoutEntry {
                        binding: 5,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                ],
            });

        // The lighting group, fragment-only (no vertex-stage light math).
        // Shared by the plain and skinned pipelines; the skinned pipeline
        // lands at exactly 4 bind groups with this added, wgpu's default
        // `max_bind_groups`, so new per-frame lighting resources go in here
        // as more bindings rather than as a 5th group (ADR-0030):
        //   0  `LightingUniforms` (cascades, light count, ambient)
        //   1  the sun's cascades (depth array, ADR-0052)
        //   2  shadow comparison sampler
        //   3  light list (read-only storage, `array<GpuLight>`)
        //   4  prefiltered specular cube   5  BRDF LUT
        //   6  IBL filtering sampler (ADR-0031; irradiance is SH in 0)
        //   7  `map_b`'s specular cube (ADR-0040)
        //   8  local shadow maps (depth array)   9  their views (ADR-0051)
        //  10  light probes (storage)  11  their cubes (cube array, ADR-0054)
        let lights_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("weft-lights-layout"),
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
                            view_dimension: wgpu::TextureViewDimension::D2Array,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 3,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: wgpu::BufferSize::new(
                                std::mem::size_of::<GpuLight>() as u64,
                            ),
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 4,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::Cube,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 5,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 6,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 7,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::Cube,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 8,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Depth,
                            view_dimension: wgpu::TextureViewDimension::D2Array,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 9,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: wgpu::BufferSize::new(
                                std::mem::size_of::<GpuShadowView>() as u64,
                            ),
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 10,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: wgpu::BufferSize::new(
                                std::mem::size_of::<GpuProbe>() as u64,
                            ),
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 11,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::CubeArray,
                            multisampled: false,
                        },
                        count: None,
                    },
                ],
            });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("weft-pipeline-layout"),
            bind_group_layouts: &[
                Some(&draw_layout),
                Some(&texture_bind_group_layout),
                Some(&lights_bind_group_layout),
            ],
            immediate_size: 0,
        });

        let skinned_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("weft-skinned-shader"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(
                    include_str!("draw_bindings.wgsl"),
                    include_str!("skinned_shader.wgsl"),
                    include_str!("pbr_fragment.wgsl")
                )
                .into(),
            ),
        });

        let joint_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("weft-joint-layout"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                }],
            });

        let skinned_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-skinned-pipeline-layout"),
                bind_group_layouts: &[
                    Some(&draw_layout),
                    Some(&texture_bind_group_layout),
                    Some(&joint_bind_group_layout),
                    Some(&lights_bind_group_layout),
                ],
                immediate_size: 0,
            });

        // Shadow map render pass (Phase 5). Group 0 is the main pass's
        // (ADR-0055), with a shadow view's matrix in place of the camera's.
        let shadow_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("weft-shadow-shader"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(
                    include_str!("draw_bindings.wgsl"),
                    include_str!("shadow_shader.wgsl")
                )
                .into(),
            ),
        });
        let shadow_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-shadow-pipeline-layout"),
                bind_group_layouts: &[Some(&draw_layout)],
                immediate_size: 0,
            });
        let skinned_shadow_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-skinned-shadow-pipeline-layout"),
                bind_group_layouts: &[Some(&draw_layout), Some(&joint_bind_group_layout)],
                immediate_size: 0,
            });
        // No rasterization-level depth bias here — deliberately. A
        // shadow-pass `DepthBiasState` shifts every occluder's *stored*
        // depth uniformly (in NDC units, translated to a comparatively huge
        // world-space offset by a shadow view's wide depth range), which
        // erodes genuinely-shadowed regions where a grazing light ray only
        // clips a shallow depth of the occluder (confirmed empirically: even
        // wgpu's small default-scale bias values washed out most of a test
        // shadow's silhouette). The receiver's own biases, in texels of its
        // view, applied once in the fragment stage (ADR-0033, ADR-0051,
        // ADR-0052), are the only bias needed against acne here.
        let shadow_bias = wgpu::DepthBiasState::default();
        // Cutouts (ADR-0048): their own module, with the material textures
        // as group 1 and (skinned) the joint matrices as group 2.
        let shadow_cutout_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("weft-shadow-cutout-shader"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(
                    include_str!("draw_bindings.wgsl"),
                    include_str!("shadow_cutout_shader.wgsl"),
                    include_str!("impostor_common.wgsl")
                )
                .into(),
            ),
        });
        let shadow_cutout_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-shadow-cutout-pipeline-layout"),
                bind_group_layouts: &[Some(&draw_layout), Some(&texture_bind_group_layout)],
                immediate_size: 0,
            });
        let skinned_shadow_cutout_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-skinned-shadow-cutout-pipeline-layout"),
                bind_group_layouts: &[
                    Some(&draw_layout),
                    Some(&texture_bind_group_layout),
                    Some(&joint_bind_group_layout),
                ],
                immediate_size: 0,
            });
        // Every combination of sidedness, cutout and skinning, indexed
        // `[two_sided][cutout][skinned]`: a single-sided drawable culls
        // back faces, as before ADR-0049, a double-sided one (ADR-0049) or
        // one with `MeshRef.two_sided_shadow` (ADR-0053) nothing.
        let shadow_pipelines = [false, true].map(|two_sided| {
            [false, true].map(|cutout| {
                [false, true].map(|skinned| {
                    let (layout, shader, fragment) = match (cutout, skinned) {
                        (false, false) => (&shadow_pipeline_layout, &shadow_shader, None),
                        (false, true) => (&skinned_shadow_pipeline_layout, &shadow_shader, None),
                        (true, false) => (
                            &shadow_cutout_pipeline_layout,
                            &shadow_cutout_shader,
                            Some("fs_cutout"),
                        ),
                        (true, true) => (
                            &skinned_shadow_cutout_pipeline_layout,
                            &shadow_cutout_shader,
                            Some("fs_cutout"),
                        ),
                    };
                    let (entry_point, vertex_layout) = match skinned {
                        false => ("vs_main", vertex_layout()),
                        true => ("vs_main_skinned", skinned_vertex_layout()),
                    };
                    build_shadow_pipeline(
                        device,
                        "weft-shadow-pipeline",
                        layout,
                        shader,
                        entry_point,
                        fragment,
                        vertex_layout,
                        shadow_bias,
                        (!two_sided).then_some(wgpu::Face::Back),
                    )
                })
            })
        });
        let impostor_shadow_pipeline = build_shadow_pipeline(
            device,
            "weft-impostor-shadow-pipeline",
            &shadow_cutout_pipeline_layout,
            &shadow_cutout_shader,
            "vs_impostor_shadow",
            Some("fs_impostor_shadow"),
            vertex_layout(),
            shadow_bias,
            None,
        );
        // The sun's cascades (ADR-0052), one layer each.
        let (shadow_map_view, cascade_layers) = shadow_map_array(
            device,
            "weft-shadow-cascades",
            SHADOW_MAP_SIZE,
            SHADOW_CASCADES as u32,
        );
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("weft-shadow-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });

        let cube_buffers = upload_mesh(device, &mesh::cube());
        let impostor_buffers = upload_mesh(device, &mesh::impostor_card());
        let plane_buffers = upload_mesh(device, &mesh::plane());
        let sphere_buffers = upload_mesh(device, &mesh::sphere());

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("weft-sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            address_mode_w: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            // Trilinear, plus 16x anisotropic for surfaces seen at grazing
            // angles (floors, roads). wgpu quietly drops this to 1x on
            // adapters without anisotropic filtering.
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 16,
            ..Default::default()
        });
        // Untextured drawables sample a shared 1x1 white texture rather than
        // branching in the shader — white * color reproduces the flat-color
        // look exactly, and white as a rough/metal multiplier is likewise a
        // no-op, so one shader code path covers both cases.
        let white_view = upload_white_texture_view(device, &core.queue);
        let flat_normal_view = upload_flat_normal_view(device, &core.queue);
        let white_bind_group = create_white_texture_bind_group(
            device,
            &texture_bind_group_layout,
            &sampler,
            &white_view,
            &flat_normal_view,
        );

        let ui_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("weft-ui-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("ui_shader.wgsl").into()),
        });

        let ui_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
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

        let ui_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("weft-ui-pipeline-layout"),
            bind_group_layouts: &[
                Some(&ui_bind_group_layout),
                Some(&texture_bind_group_layout),
            ],
            immediate_size: 0,
        });

        let ui_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("weft-ui-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let default_atlas = GlyphAtlas::build(
            device,
            &core.queue,
            &texture_bind_group_layout,
            &ui_sampler,
            text::DEFAULT_FONT_BYTES,
        )?;

        // Built once, not per `draw()` call (Phase 6) — sized for the
        // `LightingUniforms` struct up front and filled via
        // `queue.write_buffer` every frame from here on, same as every other
        // per-frame GPU resource this phase pools. The light list is sized
        // for `MAX_LIGHTS` (64 KiB) so it never has to grow and force a
        // bind-group rebuild (ADR-0030).
        let lights_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-lights-uniforms"),
            size: std::mem::size_of::<LightingUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let light_list_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-light-list"),
            size: (MAX_LIGHTS * std::mem::size_of::<GpuLight>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // IBL (ADR-0031): the specular cube starts empty (black) and is
        // filled by `draw()` for whatever environment the scene has; the
        // BRDF LUT never changes. Clamp-to-edge so the LUT's n·v = 1 and
        // roughness = 1 edges don't wrap; cube sampling is seamless anyway.
        let specular_cube = |label| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: ibl::SPECULAR_SIZE,
                    height: ibl::SPECULAR_SIZE,
                    depth_or_array_layers: 6,
                },
                mip_level_count: ibl::SPECULAR_LEVELS,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgb9e5Ufloat,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };
        let ibl_specular = specular_cube("weft-ibl-specular");
        // The crossfade's second environment (ADR-0040): the same shape,
        // left black until a scene sets `map_b`.
        let ibl_specular_b = specular_cube("weft-ibl-specular-b");
        let brdf_lut_view = upload_brdf_lut(device, &core.queue);
        let ibl_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("weft-ibl-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let (local_shadow_array_view, local_shadow_layers) = local_shadow_maps(device, 0);
        let shadow_views_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-shadow-views"),
            size: (MAX_LOCAL_SHADOW_VIEWS * std::mem::size_of::<GpuShadowView>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let probe_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-light-probes"),
            size: (MAX_LIGHT_PROBES * std::mem::size_of::<GpuProbe>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let probe_cubes = probe_cube_array(device, 0);
        let lights_bind_group = build_lights_bind_group(
            device,
            &lights_bind_group_layout,
            &LightsBindings {
                lights_buffer: &lights_buffer,
                shadow_map_view: &shadow_map_view,
                shadow_sampler: &shadow_sampler,
                light_list_buffer: &light_list_buffer,
                ibl_specular: &ibl_specular,
                brdf_lut_view: &brdf_lut_view,
                ibl_sampler: &ibl_sampler,
                ibl_specular_b: &ibl_specular_b,
                local_shadow_maps: &local_shadow_array_view,
                shadow_views_buffer: &shadow_views_buffer,
                probe_buffer: &probe_buffer,
                probe_cubes: &probe_cubes,
            },
        );
        // A probe's capture (ADR-0054) draws with the mesh shaders and the
        // same group 0 (ADR-0055), into its own draw buffers: six faces of
        // every probe draw the scene.
        let capture_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-capture-pipeline-layout"),
                bind_group_layouts: &[
                    Some(&draw_layout),
                    Some(&texture_bind_group_layout),
                    Some(&lights_bind_group_layout),
                ],
                immediate_size: 0,
            });
        let terrain = TerrainGpu::new(device, &draw_layout, &lights_bind_group_layout);
        let skinned_capture_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-skinned-capture-pipeline-layout"),
                bind_group_layouts: &[
                    Some(&draw_layout),
                    Some(&texture_bind_group_layout),
                    Some(&joint_bind_group_layout),
                    Some(&lights_bind_group_layout),
                ],
                immediate_size: 0,
            });

        let tonemap_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("weft-tonemap-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("tonemap_shader.wgsl").into()),
        });
        let tonemap_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("weft-tonemap-layout"),
                entries: &[
                    // Read with `textureLoad` (one HDR texel per output
                    // pixel, same size), so no sampler and no filtering.
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: false },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    // The bloom chain's level 0, sampled bilinearly.
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 3,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });
        let tonemap_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-tonemap-pipeline-layout"),
                bind_group_layouts: &[Some(&tonemap_bind_group_layout)],
                immediate_size: 0,
            });
        let tonemap_params_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-tonemap-params"),
            size: std::mem::size_of::<TonemapParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let bloom_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("weft-bloom-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("bloom_shader.wgsl").into()),
        });
        let bloom_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("weft-bloom-layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });
        let bloom_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-bloom-pipeline-layout"),
                bind_group_layouts: &[Some(&bloom_bind_group_layout)],
                immediate_size: 0,
            });
        // Bilinear and clamped, so the 13-tap and tent filters' taps
        // between texels are hardware-averaged and the frame's edges
        // repeat rather than wrap or darken.
        let bloom_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("weft-bloom-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let bloom_pipeline = |label, entry_point, blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&bloom_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &bloom_shader,
                    entry_point: Some("vs_main"),
                    buffers: &[],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &bloom_shader,
                    entry_point: Some(entry_point),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: HDR_FORMAT,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let bloom_downsample_karis = bloom_pipeline(
            "weft-bloom-downsample-karis-pipeline",
            "fs_downsample_karis",
            None,
        );
        let bloom_downsample =
            bloom_pipeline("weft-bloom-downsample-pipeline", "fs_downsample", None);
        // Additive: each upsample lands on top of the level's own
        // downsample, which the pass loads rather than clears.
        let additive = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let bloom_upsample = bloom_pipeline(
            "weft-bloom-upsample-pipeline",
            "fs_upsample",
            Some(wgpu::BlendState {
                color: additive,
                alpha: additive,
            }),
        );

        let sky_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("weft-sky-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("sky_shader.wgsl").into()),
        });
        let sky_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("weft-sky-layout"),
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
                    // The crossfade's second map (ADR-0040).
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
                ],
            });
        let sky_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("weft-sky-pipeline-layout"),
            bind_group_layouts: &[Some(&sky_bind_group_layout)],
            immediate_size: 0,
        });
        // Horizontal wrap across the equirect's u = 0/1 seam; clamp at the
        // poles.
        let sky_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("weft-sky-sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let sky_params_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-sky-params"),
            size: std::mem::size_of::<SkyParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let particle_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("weft-particle-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("particle_shader.wgsl").into()),
        });
        let particle_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("weft-particle-layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::VERTEX,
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
                ],
            });
        let particle_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-particle-pipeline-layout"),
                bind_group_layouts: &[Some(&particle_bind_group_layout)],
                immediate_size: 0,
            });
        // A sprite is one image across the quad: clamp, so its edge texels
        // don't wrap around.
        let particle_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("weft-particle-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let particle_frame_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-particle-frame"),
            size: std::mem::size_of::<ParticleFrameUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let msaa_supported = supported_msaa_counts(&core.adapter, device);

        Ok(Self {
            draw_layout,
            draw_stride,
            main_draws: None,
            capture_draws: None,
            stats: RenderStats::default(),
            drawable_cache: DrawableCache::default(),
            assets_evicted: false,
            shadow_layers: HashMap::new(),
            shadow_passes_drawn: 0,
            texture_bind_group_layout,
            shader,
            pipeline_layout,
            skinned_shader,
            skinned_pipeline_layout,
            sky_shader,
            sky_pipeline_layout,
            main_pipelines: HashMap::new(),
            msaa_supported,
            sampler,
            ui_sampler,
            white_view,
            flat_normal_view,
            white_bind_group,
            cube_buffers,
            impostor_buffers,
            plane_buffers,
            sphere_buffers,
            mesh_cache: LruCache::new(CACHE_CAPACITY),
            texture_cache: LruCache::new(CACHE_CAPACITY),
            joint_bind_group_layout,
            skin_cache: LruCache::new(CACHE_CAPACITY),
            joint_pool: HashMap::new(),
            ui_shader,
            ui_bind_group_layout,
            ui_pipeline_layout,
            ui_pipelines: HashMap::new(),
            default_atlas,
            font_cache: LruCache::new(CACHE_CAPACITY),
            lights_buffer,
            light_list_buffer,
            lights_bind_group,
            lights_bind_group_layout,
            shadow_sampler,
            brdf_lut_view,
            ibl_sampler,
            local_shadow_layers,
            local_shadow_array_view,
            shadow_views_buffer,
            shadow_pipelines,
            impostor_shadow_pipeline,
            shadow_map_view,
            cascade_layers,
            tonemap_shader,
            tonemap_bind_group_layout,
            tonemap_pipeline_layout,
            tonemap_pipelines: HashMap::new(),
            tonemap_params_buffer,
            bloom_bind_group_layout,
            bloom_sampler,
            bloom_downsample_karis,
            bloom_downsample,
            bloom_upsample,
            sky_bind_group_layout,
            sky_sampler,
            sky_params_buffer,
            sky_views: LruCache::new(SKY_VIEW_CAPACITY),
            sky_cache: None,
            particle_shader,
            particle_bind_group_layout,
            particle_pipeline_layout,
            particle_sampler,
            particle_frame_buffer,
            particle_bind_groups: LruCache::new(CACHE_CAPACITY),
            particle_instances: None,
            ibl_specular,
            ibl_source: None,
            ibl_irradiance_sh: [[0.0; 4]; 9],
            ibl_sky_up: [0.0; 3],
            ibl_specular_b,
            ibl_source_b: None,
            ibl_irradiance_sh_b: [[0.0; 4]; 9],
            ibl_sky_up_b: [0.0; 3],
            ibl_haze_sky: Vec::new(),
            ibl_haze_sky_b: Vec::new(),
            probe_buffer,
            probe_cubes,
            probe_capacity: 0,
            probe_key: None,
            capture_pipeline_layout,
            skinned_capture_pipeline_layout,
            capture_pipelines: HashMap::new(),
            terrain,
            targets: None,
            core,
        })
    }

    /// The `Camera.msaa` sample counts this context's adapter can render
    /// the main pass at (ADR-0032). Always includes 1 and 4.
    pub fn supported_msaa(&self) -> &[u32] {
        &self.msaa_supported
    }

    /// What the last frame drew (ADR-0055): mesh draw calls, instances and
    /// culled drawables, per kind of pass.
    pub fn last_stats(&self) -> RenderStats {
        self.stats
    }

    pub(crate) fn device(&self) -> &wgpu::Device {
        &self.core.device
    }

    pub(crate) fn queue(&self) -> &wgpu::Queue {
        &self.core.queue
    }

    /// The UI/text pipeline variant: alpha-blended (the 3D pipeline never
    /// blends — `blend: None` there), with no depth attachment at all. It
    /// draws in its own pass after tone mapping, straight onto the output
    /// target, so HUD text always lands on top of the 3D scene and its
    /// colors are never run through the tone-map curve.
    fn ui_pipeline_for(&mut self, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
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

    /// One main-pass mesh pipeline (ADR-0048): static or skinned, with the
    /// alpha mode's fragment entry point and the material's culling.
    fn build_mesh_pipeline(
        &self,
        label: &str,
        skinned: bool,
        entry_point: &str,
        cull_mode: Option<wgpu::Face>,
        samples: u32,
        haze: bool,
    ) -> wgpu::RenderPipeline {
        let (layout, shader, vertex_layout) = if skinned {
            (
                &self.skinned_pipeline_layout,
                &self.skinned_shader,
                skinned_vertex_layout(),
            )
        } else {
            (&self.pipeline_layout, &self.shader, vertex_layout())
        };
        build_pipeline(
            &self.core.device,
            label,
            layout,
            shader,
            entry_point,
            vertex_layout,
            HDR_FORMAT,
            None,
            cull_mode,
            Some((true, wgpu::CompareFunction::Less)),
            samples,
            haze,
        )
    }

    /// The main pass's pipelines for `samples` samples per pixel, with a
    /// double-sided pipeline (ADR-0049) for every alpha mode and skinning
    /// `drawables` need. Each is built on first use and kept.
    fn main_pipelines_for_drawables(
        &mut self,
        samples: u32,
        haze: bool,
        drawables: &[Drawable],
    ) -> MainPipelines {
        let mut pipelines = self.main_pipelines_for(samples, haze);
        let mut built = false;
        for drawable in drawables.iter().filter(|d| d.double_sided) {
            // Skinned exactly when the draw below takes the skinned path.
            let skinned = matches!(
                (&drawable.mesh, &drawable.skin, &drawable.joint_matrices),
                (MeshKind::Asset(_), Some(_), Some(_))
            );
            let key = (drawable.alpha_mode, skinned);
            if pipelines.two_sided.contains_key(&key) {
                continue;
            }
            let entry_point = match drawable.alpha_mode {
                AlphaMode::Opaque => "fs_main",
                AlphaMode::Mask => "fs_main_mask",
                AlphaMode::Blend => "fs_main_blend",
            };
            let pipeline = self.build_mesh_pipeline(
                "weft-two-sided-pipeline",
                skinned,
                entry_point,
                None,
                samples,
                haze,
            );
            pipelines.two_sided.insert(key, pipeline);
            built = true;
        }
        // The crossfade's dithered pipelines (ADR-0068), for every alpha
        // mode and sidedness a level of detail needs.
        for drawable in drawables
            .iter()
            .filter(|d| d.lod.is_some() && d.impostor.is_none() && d.terrain.is_none())
        {
            let key = (drawable.alpha_mode, drawable.double_sided);
            if pipelines.faded.contains_key(&key) {
                continue;
            }
            let entry_point = match drawable.alpha_mode {
                AlphaMode::Opaque => "fs_main_faded",
                AlphaMode::Mask => "fs_main_mask_faded",
                AlphaMode::Blend => "fs_main_blend_faded",
            };
            let cull = (!drawable.double_sided).then_some(wgpu::Face::Back);
            let pipeline = self.build_mesh_pipeline(
                "weft-faded-pipeline",
                false,
                entry_point,
                cull,
                samples,
                haze,
            );
            pipelines.faded.insert(key, pipeline);
            built = true;
        }
        if pipelines.impostor.is_none() && drawables.iter().any(|d| d.impostor.is_some()) {
            pipelines.impostor = Some(self.build_mesh_pipeline(
                "weft-impostor-pipeline",
                false,
                "fs_impostor",
                None,
                samples,
                haze,
            ));
            built = true;
        }
        if pipelines.terrain.is_none() && drawables.iter().any(|d| d.terrain.is_some()) {
            let device = &self.core.device;
            let shader = self.terrain.shader(device).clone();
            let layout = &self.terrain.pipeline_layout;
            let build = |label, entry_point| {
                build_pipeline(
                    device,
                    label,
                    layout,
                    &shader,
                    entry_point,
                    vertex_layout(),
                    HDR_FORMAT,
                    None,
                    Some(wgpu::Face::Back),
                    Some((true, wgpu::CompareFunction::Less)),
                    samples,
                    haze,
                )
            };
            pipelines.terrain = Some(build("weft-terrain-pipeline", "fs_terrain"));
            pipelines.terrain_faded =
                Some(build("weft-terrain-faded-pipeline", "fs_terrain_faded"));
            built = true;
        }
        if built {
            self.main_pipelines
                .insert((samples, haze), pipelines.clone());
        }
        pipelines
    }

    /// The static, skinned, and sky pipelines for a main pass with
    /// `samples` samples per pixel, built on first use (ADR-0032), with or
    /// without haze (ADR-0071).
    fn main_pipelines_for(&mut self, samples: u32, haze: bool) -> MainPipelines {
        let device = &self.core.device;
        if let Some(pipelines) = self.main_pipelines.get(&(samples, haze)) {
            return pipelines.clone();
        }
        // One opaque, depth-tested static and skinned pipeline per alpha
        // mode (ADR-0048), differing only in the fragment entry point: the
        // skinned ones use their own shader, vertex layout, and a third
        // (joint-matrix storage buffer) bind group — see
        // `skinned_shader.wgsl`. A mask's uncovered samples write nothing
        // (its sample mask), and the blend stand-in is opaque, so none of
        // them blends.
        let mesh_pipeline = |label, skinned: bool, entry_point| {
            self.build_mesh_pipeline(
                label,
                skinned,
                entry_point,
                Some(wgpu::Face::Back),
                samples,
                haze,
            )
        };
        let static_mesh = mesh_pipeline("weft-pipeline", false, "fs_main");
        let skinned = mesh_pipeline("weft-skinned-pipeline", true, "fs_main");
        let static_mask = mesh_pipeline("weft-mask-pipeline", false, "fs_main_mask");
        let skinned_mask = mesh_pipeline("weft-skinned-mask-pipeline", true, "fs_main_mask");
        let static_blend = mesh_pipeline("weft-blend-pipeline", false, "fs_main_blend");
        let skinned_blend = mesh_pipeline("weft-skinned-blend-pipeline", true, "fs_main_blend");
        let sky = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("weft-sky-pipeline"),
            layout: Some(&self.sky_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &self.sky_shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &self.sky_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: HDR_FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            // Far-plane triangle: passes only where the cleared depth (1.0)
            // was never overwritten by geometry — per sample, so the sky
            // fills exactly the samples a silhouette edge left uncovered.
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(false),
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
        });
        // Additive billboards (ADR-0039): one instance per particle, no
        // culling (a quad faces the camera anyway), depth-tested against
        // the scene but never writing depth, so particles don't hide each
        // other and need no sorting. Color adds `One + One`; alpha keeps
        // the target's.
        let additive = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let keep = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::Zero,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let particles = build_pipeline(
            device,
            "weft-particle-pipeline",
            &self.particle_pipeline_layout,
            &self.particle_shader,
            "fs_main",
            particle_instance_layout(),
            HDR_FORMAT,
            Some(wgpu::BlendState {
                color: additive,
                alpha: keep,
            }),
            None,
            Some((false, wgpu::CompareFunction::Less)),
            samples,
            haze,
        );
        let pipelines = MainPipelines {
            static_mesh,
            skinned,
            static_mask,
            skinned_mask,
            static_blend,
            skinned_blend,
            two_sided: HashMap::new(),
            faded: HashMap::new(),
            impostor: None,
            terrain: None,
            terrain_faded: None,
            sky,
            particles,
        };
        self.main_pipelines
            .insert((samples, haze), pipelines.clone());
        pipelines
    }

    /// The fullscreen tone-map pipeline for an output `format`: no vertex
    /// buffer (the triangle comes from `vertex_index`), no depth, no blend.
    fn tonemap_pipeline_for(&mut self, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
        let device = &self.core.device;
        let shader = &self.tonemap_shader;
        let layout = &self.tonemap_pipeline_layout;
        self.tonemap_pipelines
            .entry(format)
            .or_insert_with(|| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("weft-tonemap-pipeline"),
                    layout: Some(layout),
                    vertex: wgpu::VertexState {
                        module: shader,
                        entry_point: Some("vs_main"),
                        buffers: &[],
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: shader,
                        entry_point: Some("fs_main"),
                        targets: &[Some(wgpu::ColorTargetState {
                            format,
                            blend: None,
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                    }),
                    primitive: wgpu::PrimitiveState::default(),
                    depth_stencil: None,
                    multisample: wgpu::MultisampleState::default(),
                    multiview_mask: None,
                    cache: None,
                })
            })
            .clone()
    }

    /// Uploads this frame's particles (ADR-0039) and returns the instance
    /// buffer plus one `(bind group, instance range)` per emitter, or
    /// `None` when nothing is alive, in which case the main pass draws no
    /// particles at all. The per-frame uniform carries the camera's right
    /// and up vectors, so every quad faces the camera.
    #[allow(clippy::type_complexity)]
    fn prepare_particles(
        &mut self,
        particles: &ExtractedParticles,
        view_proj: Mat4,
        lighting: &LightingUniforms,
        store: &engine_assets::AssetStore,
    ) -> Result<Option<(wgpu::Buffer, Vec<(wgpu::BindGroup, std::ops::Range<u32>)>)>, RenderError>
    {
        if particles.batches.is_empty() {
            return Ok(None);
        }
        let mut draws = Vec::with_capacity(particles.batches.len());
        for (texture, range) in &particles.batches {
            if !self.particle_bind_groups.contains(texture) {
                let view = match texture {
                    Some(hash) => load_rgba_view(
                        hash,
                        &self.core.device,
                        &self.core.queue,
                        store,
                        mipmap::TextureKind::SrgbColor,
                        None,
                    )?,
                    None => self.white_view.clone(),
                };
                let bind_group = self
                    .core
                    .device
                    .create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("weft-particle-bind-group"),
                        layout: &self.particle_bind_group_layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: self.particle_frame_buffer.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(&view),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::Sampler(&self.particle_sampler),
                            },
                        ],
                    });
                self.particle_bind_groups.put(texture.clone(), bind_group);
            }
            let bind_group = self.particle_bind_groups.get(texture).unwrap().clone();
            draws.push((bind_group, range.clone()));
        }

        let frame = ParticleFrameUniform {
            view_proj: view_proj.to_cols_array_2d(),
            right: particles.right,
            up: particles.up,
            haze: lighting.haze,
            haze_origin: lighting.haze_origin,
        };
        self.core
            .queue
            .write_buffer(&self.particle_frame_buffer, 0, bytemuck::bytes_of(&frame));
        let bytes: &[u8] = bytemuck::cast_slice(&particles.instances);
        let needed = bytes.len() as u64;
        let too_small = self
            .particle_instances
            .as_ref()
            .is_none_or(|buffer| buffer.size() < needed);
        if too_small {
            self.particle_instances =
                Some(self.core.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("weft-particle-instances"),
                    size: needed.next_power_of_two().max(4096),
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
        }
        let instances = self.particle_instances.clone().unwrap();
        self.core.queue.write_buffer(&instances, 0, bytes);
        Ok(Some((instances, draws)))
    }

    /// The uploaded sky texture for environment map `key` (hash and
    /// clamp), decoding it, taking its sun out (`sun::remove_sun`,
    /// ADR-0042) and uploading it only when it isn't one of the cached
    /// pair.
    fn sky_view_for(
        &mut self,
        key: &SkyKey,
        store: &engine_assets::AssetStore,
    ) -> Result<wgpu::TextureView, RenderError> {
        if let Some(view) = self.sky_views.get(key) {
            return Ok(view.clone());
        }
        let mut map = engine_assets::environment_map::decode(&store.get(&key.0)?)?;
        crate::sun::remove_sun(&mut map, f32::from_bits(key.1));
        let view = upload_environment_map(&self.core.device, &self.core.queue, &map);
        self.sky_views.put(key.clone(), view.clone());
        Ok(view)
    }

    /// The sky bind group for environment map `map`, plus the crossfade's
    /// `map_b` (ADR-0040; `map` is bound again in its slot when there's
    /// none), each with its clamp. Rebuilt only when either changes.
    fn sky_bind_group_for(
        &mut self,
        map: &(String, f32),
        map_b: Option<&(String, f32)>,
        store: &engine_assets::AssetStore,
    ) -> Result<wgpu::BindGroup, RenderError> {
        let key = (map.0.clone(), map.1.to_bits());
        let key_b = map_b.map(|(hash, clamp)| (hash.clone(), clamp.to_bits()));
        if let Some(((cached, cached_b), bind_group)) = &self.sky_cache {
            if *cached == key && *cached_b == key_b {
                return Ok(bind_group.clone());
            }
        }
        // Both are fetched before either is used, so the second fetch
        // can't evict the first from the two-entry cache.
        let view = self.sky_view_for(&key, store)?;
        let view_b = match &key_b {
            Some(key_b) => self.sky_view_for(key_b, store)?,
            None => view.clone(),
        };
        let bind_group = self
            .core
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("weft-sky-bind-group"),
                layout: &self.sky_bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.sky_params_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&self.sky_sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(&view_b),
                    },
                ],
            });
        self.sky_cache = Some(((key, key_b), bind_group.clone()));
        Ok(bind_group)
    }

    /// Makes the IBL resources match `source`: on a change, computes the
    /// irradiance SH and prefiltered specular cube on the CPU (`ibl.rs`)
    /// and rewrites the cube's texels in place. A no-op when the scene's
    /// environment is the one already loaded.
    ///
    /// `slot_b` picks the crossfade's second environment (ADR-0040), which
    /// has its own cube, SH and cached source.
    fn ensure_ibl(
        &mut self,
        source: &IblSource,
        slot_b: bool,
        store: &engine_assets::AssetStore,
    ) -> Result<(), RenderError> {
        let cached = if slot_b {
            &self.ibl_source_b
        } else {
            &self.ibl_source
        };
        if cached.as_ref() == Some(source) {
            return Ok(());
        }
        let ibl = match source {
            IblSource::Map {
                hash,
                clamp,
                ground,
            } => {
                let map = engine_assets::environment_map::decode(&store.get(hash)?)?;
                ibl::from_map(&map, *clamp, *ground)
            }
            IblSource::Gradient { sky, ground } => ibl::from_gradient(*sky, *ground),
        };
        for (level, texels) in ibl.specular.iter().enumerate() {
            let size = ibl::SPECULAR_SIZE >> level;
            self.core.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: if slot_b {
                        &self.ibl_specular_b
                    } else {
                        &self.ibl_specular
                    },
                    mip_level: level as u32,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                bytemuck::cast_slice(texels),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4 * size),
                    rows_per_image: Some(size),
                },
                wgpu::Extent3d {
                    width: size,
                    height: size,
                    depth_or_array_layers: 6,
                },
            );
        }
        if slot_b {
            self.ibl_irradiance_sh_b = ibl.irradiance_sh;
            self.ibl_sky_up_b = ibl.sky_up;
            self.ibl_haze_sky_b = ibl.haze_sky;
            self.ibl_source_b = Some(source.clone());
        } else {
            self.ibl_irradiance_sh = ibl.irradiance_sh;
            self.ibl_sky_up = ibl.sky_up;
            self.ibl_haze_sky = ibl.haze_sky;
            self.ibl_source = Some(source.clone());
        }
        Ok(())
    }

    /// Returns this frame's depth/HDR targets at `width`x`height` with
    /// `samples` samples per pixel, reusing the cached set when neither has
    /// changed.
    fn targets_for(&mut self, width: u32, height: u32, samples: u32) -> &FrameTargets {
        let stale = !matches!(&self.targets,
            Some(t) if t.width == width && t.height == height && t.samples == samples);
        if stale {
            let device = &self.core.device;
            let make = |label, format, usage, sample_count| {
                device
                    .create_texture(&wgpu::TextureDescriptor {
                        label: Some(label),
                        size: wgpu::Extent3d {
                            width,
                            height,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count,
                        dimension: wgpu::TextureDimension::D2,
                        format,
                        usage,
                        view_formats: &[],
                    })
                    .create_view(&wgpu::TextureViewDescriptor::default())
            };
            let depth_view = make(
                "weft-depth-target",
                DEPTH_FORMAT,
                wgpu::TextureUsages::RENDER_ATTACHMENT,
                samples,
            );
            // Never sampled: the main pass resolves it into `hdr_view`.
            let msaa_view = (samples > 1).then(|| {
                make(
                    "weft-hdr-msaa-target",
                    HDR_FORMAT,
                    wgpu::TextureUsages::RENDER_ATTACHMENT,
                    samples,
                )
            });
            let hdr_view = make(
                "weft-hdr-target",
                HDR_FORMAT,
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                1,
            );
            // The bloom chain: one texture, one mip per level, so each
            // level is its own view (a render target and a sampled source).
            let level_count = bloom_level_count(width, height);
            let (bloom_width, bloom_height) = bloom_level_size(width, height, 0);
            let bloom_texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("weft-bloom-chain"),
                size: wgpu::Extent3d {
                    width: bloom_width,
                    height: bloom_height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: level_count,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: HDR_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let bloom_levels: Vec<_> = (0..level_count)
                .map(|level| {
                    bloom_texture.create_view(&wgpu::TextureViewDescriptor {
                        label: Some("weft-bloom-level"),
                        base_mip_level: level,
                        mip_level_count: Some(1),
                        ..Default::default()
                    })
                })
                .collect();
            let bloom_source = |view: &wgpu::TextureView| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("weft-bloom-bind-group"),
                    layout: &self.bloom_bind_group_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(&self.bloom_sampler),
                        },
                    ],
                })
            };
            let bloom_down = std::iter::once(&hdr_view)
                .chain(&bloom_levels[..bloom_levels.len() - 1])
                .map(bloom_source)
                .collect();
            let bloom_up = bloom_levels[1..].iter().map(bloom_source).collect();
            let tonemap_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("weft-tonemap-bind-group"),
                layout: &self.tonemap_bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&hdr_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: self.tonemap_params_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&bloom_levels[0]),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::Sampler(&self.bloom_sampler),
                    },
                ],
            });
            self.targets = Some(FrameTargets {
                width,
                height,
                samples,
                depth_view,
                msaa_view,
                hdr_view,
                tonemap_bind_group,
                bloom_levels,
                bloom_down,
                bloom_up,
            });
        }
        self.targets.as_ref().unwrap()
    }

    /// Grows the local shadow maps (ADR-0051) to hold `views` layers, if
    /// they don't yet: to the next power of two, at most
    /// `MAX_LOCAL_SHADOW_VIEWS`, and rebuilds the lighting bind group around
    /// the new texture. Never shrinks them.
    fn ensure_local_shadow_capacity(&mut self, views: usize) {
        if views <= self.local_shadow_layers.len() {
            return;
        }
        let layers = views.next_power_of_two().min(MAX_LOCAL_SHADOW_VIEWS) as u32;
        let (array, targets) = local_shadow_maps(&self.core.device, layers);
        self.local_shadow_array_view = array;
        self.local_shadow_layers = targets;
        self.shadow_layers.clear();
        self.rebuild_lights_bind_group();
    }

    /// Grows the light probes' cube array (ADR-0054) to hold `probes`
    /// probes, if it doesn't yet (to the next power of two), and rebuilds
    /// the lighting bind group around it. Never shrinks it.
    fn ensure_probe_capacity(&mut self, probes: usize) {
        if probes <= self.probe_capacity {
            return;
        }
        let capacity = probes.next_power_of_two().min(MAX_LIGHT_PROBES);
        self.probe_cubes = probe_cube_array(&self.core.device, capacity);
        self.probe_capacity = capacity;
        self.rebuild_lights_bind_group();
    }

    /// Rebuilds the lighting bind group around this context's current
    /// resources, after one of them was replaced.
    fn rebuild_lights_bind_group(&mut self) {
        self.lights_bind_group = build_lights_bind_group(
            &self.core.device,
            &self.lights_bind_group_layout,
            &LightsBindings {
                lights_buffer: &self.lights_buffer,
                shadow_map_view: &self.shadow_map_view,
                shadow_sampler: &self.shadow_sampler,
                light_list_buffer: &self.light_list_buffer,
                ibl_specular: &self.ibl_specular,
                brdf_lut_view: &self.brdf_lut_view,
                ibl_sampler: &self.ibl_sampler,
                ibl_specular_b: &self.ibl_specular_b,
                local_shadow_maps: &self.local_shadow_array_view,
                shadow_views_buffer: &self.shadow_views_buffer,
                probe_buffer: &self.probe_buffer,
                probe_cubes: &self.probe_cubes,
            },
        );
    }

    /// Grows the shadow draws' uniform buffer (ADR-0052) to hold `draws`
    /// draws, if it doesn't yet (to the next power of two), and returns
    /// the bind group that binds it.
    /// A drawable's vertex and index buffers, index count and bounds in its
    /// own space (`MeshBuffers`), loading its mesh on first use, plus a
    /// skinned mesh's joint matrices, written into the entity's pooled
    /// joint buffer.
    #[allow(clippy::type_complexity)]
    fn mesh_buffers_for(
        &mut self,
        drawable: &Drawable,
        asset_store: &engine_assets::AssetStore,
    ) -> Result<
        (
            wgpu::Buffer,
            wgpu::Buffer,
            u32,
            Option<Aabb>,
            Option<wgpu::BindGroup>,
        ),
        RenderError,
    > {
        Ok(
            match (&drawable.mesh, &drawable.skin, &drawable.joint_matrices) {
                (MeshKind::Asset(mesh_hash), Some(skin_hash), Some(matrices)) => {
                    let key = (
                        mesh_hash.clone(),
                        skin_hash.clone(),
                        drawable.tangent.clone(),
                    );
                    if !self.skin_cache.contains(&key) {
                        let buffers = load_skinned_mesh_buffers(
                            &key.0,
                            &key.1,
                            key.2.as_deref(),
                            &self.core.device,
                            asset_store,
                        )?;
                        self.assets_evicted |= self.skin_cache.push(key.clone(), buffers).is_some();
                    }
                    let (vb, ib, count, skin_bounds) = self.skin_cache.get(&key).unwrap().clone();
                    // The box this pose fills (ADR-0065), or none (never
                    // culled) when the bound can't hold.
                    let bounds = skin_bounds.posed(matrices);
                    // Shared with the main pass (Phase 6): both fill
                    // the same entity's slot from the identical
                    // `matrices`, so whichever runs first creates it
                    // and the other rewrites it.
                    let joints = write_pooled_buffer(
                        &self.core.device,
                        &self.core.queue,
                        &self.joint_bind_group_layout,
                        &mut self.joint_pool,
                        drawable.entity,
                        "weft-joint-matrices",
                        bytemuck::cast_slice(matrices.as_slice()),
                        wgpu::BufferUsages::STORAGE,
                    )
                    .clone();
                    (vb, ib, count, bounds, Some(joints))
                }
                (_, _, _) if drawable.impostor.is_some() => {
                    let (vb, ib, count, bounds) = self.impostor_buffers.clone();
                    (vb, ib, count, bounds, None)
                }
                (mesh, _, _) => {
                    let (vb, ib, count, bounds) = match mesh {
                        MeshKind::Cube => self.cube_buffers.clone(),
                        MeshKind::Plane => self.plane_buffers.clone(),
                        MeshKind::Sphere => self.sphere_buffers.clone(),
                        MeshKind::Asset(hash) => {
                            let key = (hash.clone(), drawable.tangent.clone());
                            if !self.mesh_cache.contains(&key) {
                                let buffers = load_mesh_buffers(
                                    hash,
                                    drawable.tangent.as_deref(),
                                    &self.core.device,
                                    asset_store,
                                )?;
                                self.assets_evicted |=
                                    self.mesh_cache.push(key.clone(), buffers).is_some();
                            }
                            self.mesh_cache.get(&key).unwrap().clone()
                        }
                    };
                    (vb, ib, count, bounds, None)
                }
            },
        )
    }

    /// Every drawable's GPU state for this frame (ADR-0055): its buffers,
    /// loaded on first use, its material textures, a skinned mesh's joints,
    /// and its bounds in the world. Loaded once, whatever the number of
    /// views that draw it.
    fn prepare<'d>(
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

    /// Each prepared drawable's class in the shadow views (ADR-0051,
    /// ADR-0055), `None` for one that casts no shadow (`shadow_key`).
    fn shadow_classes<'p>(
        &self,
        prepared: impl Iterator<Item = (&'p Drawable, &'p Prepared)>,
        frame: &mut FrameDraws,
        classes: &mut Classes,
    ) -> Vec<Option<u32>> {
        prepared
            .map(|(d, p)| {
                let material = frame.material(d.material_uniform());
                Some(classes.id(self.shadow_key(d, p, material, 0)?))
            })
            .collect()
    }

    /// A drawable's draw key in the shadow views (ADR-0051, ADR-0055),
    /// `None` for one that casts no shadow: depth only (`depth_only` for
    /// its material), so every caster of a mesh is one class whatever its
    /// material, or a cutout's alpha test with its textures and `material`
    /// (ADR-0048); unculled when two-sided (ADR-0049, ADR-0053).
    fn shadow_key(
        &self,
        d: &Drawable,
        p: &Prepared,
        material: u32,
        depth_only: u32,
    ) -> Option<DrawKey> {
        if !d.casts_shadow {
            return None;
        }
        let cutout = d.alpha_mode == AlphaMode::Mask;
        let two_sided = d.double_sided || d.two_sided_shadow;
        let sided = &self.shadow_pipelines[two_sided as usize];
        let pipeline = match d.impostor {
            Some(_) => &self.impostor_shadow_pipeline,
            None => &sided[cutout as usize][p.joints.is_some() as usize],
        };
        Some(DrawKey {
            pipeline: pipeline.clone(),
            vertex: p.vertex.clone(),
            index: p.index.clone(),
            count: p.count,
            textures: cutout.then(|| p.textures.clone()),
            joints: p.joints.clone(),
            material: if cutout { material } else { depth_only },
        })
    }

    /// The capture pipeline (ADR-0054) for terrain (ADR-0070), built on
    /// first use.
    fn terrain_capture_pipeline(&mut self) -> wgpu::RenderPipeline {
        if let Some(pipeline) = &self.terrain.capture {
            return pipeline.clone();
        }
        let device = &self.core.device;
        let shader = self.terrain.shader(device).clone();
        let target = Some(wgpu::ColorTargetState {
            format: PROBE_FORMAT,
            blend: None,
            write_mask: wgpu::ColorWrites::ALL,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("weft-terrain-capture-pipeline"),
            layout: Some(&self.terrain.pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_terrain"),
                buffers: &[Some(vertex_layout())],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_capture_terrain"),
                targets: &[target.clone(), target],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: Some(wgpu::Face::Back),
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
        });
        self.terrain.capture = Some(pipeline.clone());
        pipeline
    }

    /// The capture pipeline (ADR-0054) for an alpha mode, skinned or not,
    /// double-sided or not, built on first use.
    fn capture_pipeline(&mut self, key: (AlphaMode, bool, bool)) -> wgpu::RenderPipeline {
        if let Some(pipeline) = self.capture_pipelines.get(&key) {
            return pipeline.clone();
        }
        let (alpha_mode, skinned, two_sided) = key;
        let entry_point = match alpha_mode {
            AlphaMode::Opaque => "fs_capture",
            AlphaMode::Mask => "fs_capture_mask",
            AlphaMode::Blend => "fs_capture_blend",
        };
        let (layout, shader, vertex_layout) = if skinned {
            (
                &self.skinned_capture_pipeline_layout,
                &self.skinned_shader,
                skinned_vertex_layout(),
            )
        } else {
            (&self.capture_pipeline_layout, &self.shader, vertex_layout())
        };
        let target = Some(wgpu::ColorTargetState {
            format: PROBE_FORMAT,
            blend: None,
            write_mask: wgpu::ColorWrites::ALL,
        });
        let pipeline = self
            .core
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("weft-capture-pipeline"),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: shader,
                    entry_point: Some("vs_main"),
                    buffers: &[Some(vertex_layout)],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: shader,
                    entry_point: Some(entry_point),
                    targets: &[target.clone(), target],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: (!two_sided).then_some(wgpu::Face::Back),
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
            });
        self.capture_pipelines.insert(key, pipeline.clone());
        pipeline
    }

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
    fn ensure_probes(
        &mut self,
        probes: &[ProbeVolume],
        cache: &DrawableCache,
        lights: &Lights,
        asset_store: &engine_assets::AssetStore,
    ) -> Result<(), RenderError> {
        let key = probe_capture_key(probes, cache.probe_seen, lights);
        if self.probe_key.as_ref() == Some(&key) {
            return Ok(());
        }
        // Until this capture is complete, nothing is. It draws its own
        // shadow maps into the frame's layers, so none holds what the frame
        // last drew there (ADR-0058).
        self.probe_key = None;
        self.shadow_layers.clear();
        let drawables = &cache.drawables;
        self.ensure_probe_capacity(probes.len());
        let mut gpu_probes: Vec<GpuProbe> = probes.iter().map(ProbeVolume::gpu).collect();
        self.core
            .queue
            .write_buffer(&self.probe_buffer, 0, bytemuck::cast_slice(&gpu_probes));
        for level in 0..ibl::SPECULAR_LEVELS {
            let size = ibl::PROBE_SIZE >> level;
            let zeros = vec![0u8; (size * size * 8 * 12) as usize * probes.len()];
            self.core.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.probe_cubes,
                    mip_level: level,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &zeros,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(8 * size),
                    rows_per_image: Some(size),
                },
                wgpu::Extent3d {
                    width: size,
                    height: size,
                    depth_or_array_layers: 12 * probes.len() as u32,
                },
            );
        }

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
            shadow_targets.push((
                self.cascade_layers[0].clone(),
                Mat4::from_cols_array_2d(&view.view_proj),
                None,
                ShadowLayer::Cascade(0),
            ));
        }
        self.ensure_local_shadow_capacity(lights.shadow_views.len());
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
        self.core
            .queue
            .write_buffer(&self.lights_buffer, 0, bytemuck::bytes_of(&uniforms));
        self.core.queue.write_buffer(
            &self.light_list_buffer,
            0,
            bytemuck::cast_slice(&lights.list),
        );
        if !lights.shadow_views.is_empty() {
            self.core.queue.write_buffer(
                &self.shadow_views_buffer,
                0,
                bytemuck::cast_slice(&lights.shadow_views),
            );
        }
        // Everything the capture draws (ADR-0055), in its own draw
        // buffers: the shadow views' casters and each face's meshes, each
        // view culled to its own frustum. The same for every pass.
        let prepared = self.prepare(seen.iter().copied(), asset_store)?;
        let models = prepared.iter().map(|p| p.model.to_cols_array_2d());
        let mut frame = FrameDraws::new(self.draw_stride, models.collect());
        let mut shadow_classes = Classes::default();
        let shadow_class = match shadow_targets.is_empty() {
            true => Vec::new(),
            false => self.shadow_classes(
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
                eye: &shadow_eye,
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
                Some(_) => self.terrain_capture_pipeline(),
                None => self.capture_pipeline((d.alpha_mode, p.joints.is_some(), d.double_sided)),
            };
            class.push(classes.id(DrawKey {
                pipeline,
                vertex: p.vertex.clone(),
                index: p.index.clone(),
                count: p.count,
                textures: Some(p.textures.clone()),
                joints: p.joints.clone(),
                material: frame.material(d.material_uniform()),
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
                stats.add_view(&batches, entities, count_view(&visible, &level, &span));
                face_draws.push((view, batches));
            }
        }
        self.stats.probes = stats;
        let draw_bind_group = DrawBuffers::upload(
            &mut self.capture_draws,
            &self.core.device,
            &self.core.queue,
            &self.draw_layout,
            &frame,
        );
        let device = &self.core.device;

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
            size: probe_bytes * probes.len() as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        for pass in 0..PROBE_CAPTURE_PASSES {
            let mut encoder =
                self.core
                    .device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("weft-capture-encoder"),
                    });
            if pass == 0 {
                self.encode_shadow_passes(
                    &mut encoder,
                    &draw_bind_group,
                    &shadow_classes.keys,
                    &shadow_views,
                );
            }
            for (i, faces) in face_draws.chunks(6).enumerate() {
                for (face, (view, batches)) in faces.iter().enumerate() {
                    let clear = wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    };
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("weft-capture-pass"),
                        color_attachments: &[
                            Some(wgpu::RenderPassColorAttachment {
                                view: &local_faces[face],
                                resolve_target: None,
                                depth_slice: None,
                                ops: clear,
                            }),
                            Some(wgpu::RenderPassColorAttachment {
                                view: &bounce_faces[face],
                                resolve_target: None,
                                depth_slice: None,
                                ops: clear,
                            }),
                        ],
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: &depth_view,
                            depth_ops: Some(wgpu::Operations {
                                load: wgpu::LoadOp::Clear(1.0),
                                store: wgpu::StoreOp::Discard,
                            }),
                            stencil_ops: None,
                        }),
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    let mut state = PassState::default();
                    for batch in batches {
                        let key = &classes.keys[batch.class as usize];
                        state.pipeline(&mut pass, &key.pipeline);
                        state.bind(&mut pass, 0, &draw_bind_group, &[*view, key.material]);
                        state.bind(&mut pass, 1, key.textures.as_ref().unwrap(), &[]);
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
            self.core.queue.submit(std::iter::once(encoder.finish()));
            let captured = map_readback(&self.core.device, &readback)?;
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
            for (i, probe) in filtered.iter().enumerate() {
                gpu_probes[i].sh_local = probe.sh_local;
                gpu_probes[i].sh_bounce = probe.sh_bounce;
                for (cube, levels) in [&probe.local, &probe.bounce].into_iter().enumerate() {
                    for (level, texels) in levels.iter().enumerate() {
                        let size = ibl::PROBE_SIZE >> level;
                        self.core.queue.write_texture(
                            wgpu::TexelCopyTextureInfo {
                                texture: &self.probe_cubes,
                                mip_level: level as u32,
                                origin: wgpu::Origin3d {
                                    x: 0,
                                    y: 0,
                                    z: 6 * (2 * i + cube) as u32,
                                },
                                aspect: wgpu::TextureAspect::All,
                            },
                            bytemuck::cast_slice(texels),
                            wgpu::TexelCopyBufferLayout {
                                offset: 0,
                                bytes_per_row: Some(8 * size),
                                rows_per_image: Some(size),
                            },
                            wgpu::Extent3d {
                                width: size,
                                height: size,
                                depth_or_array_layers: 6,
                            },
                        );
                    }
                }
            }
            self.core
                .queue
                .write_buffer(&self.probe_buffer, 0, bytemuck::cast_slice(&gpu_probes));
        }
        self.probe_key = Some(key);
        Ok(())
    }

    /// Records one depth pass per shadow view (ADR-0051, ADR-0052), each
    /// its batches' instanced draws (ADR-0055), from `shadow_view_batches`.
    fn encode_shadow_passes(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        bind_group: &wgpu::BindGroup,
        classes: &[DrawKey],
        views: &[ShadowViewDraws],
    ) {
        for (target, view, batches) in views {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("weft-shadow-pass"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: target,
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

    /// Records one frame into `encoder`: the shadow pass, the main 3D pass
    /// into the cached HDR target, the tone-map pass from there into
    /// `color_view` (of `color_format`), then the UI pass on top. Doesn't
    /// submit or present — that's the caller's job, since the offscreen
    /// path needs to append a copy-to-buffer step to the same encoder
    /// before submitting, while the windowed path just submits and
    /// presents.
    #[allow(clippy::too_many_arguments)]
    fn draw(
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
struct PassState {
    pipeline: Option<wgpu::RenderPipeline>,
    groups: [Option<(wgpu::BindGroup, [u32; 2], usize)>; 4],
    buffers: Option<(wgpu::Buffer, wgpu::Buffer)>,
}

impl PassState {
    fn pipeline(&mut self, pass: &mut wgpu::RenderPass, pipeline: &wgpu::RenderPipeline) {
        if self.pipeline.as_ref() != Some(pipeline) {
            pass.set_pipeline(pipeline);
            self.pipeline = Some(pipeline.clone());
        }
    }

    fn bind(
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

    fn buffers(&mut self, pass: &mut wgpu::RenderPass, key: &DrawKey) {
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

/// A shadow view's depth target, its view's dynamic offset, and its
/// batches (ADR-0055).
type ShadowViewDraws = (wgpu::TextureView, u32, Vec<Batch>);

/// One layer of the shadow maps: a cascade of the sun's, or a local
/// light's view (ADR-0051, ADR-0052).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ShadowLayer {
    Cascade(usize),
    Local(usize),
}

/// What a shadow layer holds (ADR-0058): one view's (and cone's) depth of
/// the casters it sees, each by its stamp, in drawable order. A depth-only
/// pass with a `Less` test keeps the nearest depth whatever order its
/// casters draw in, so this is all its content depends on.
type ShadowLayerKey = (ViewKey, Vec<u64>);

/// A shadow view's target (ADR-0051, ADR-0052): its layer's render view,
/// its view-projection, a spot's cone, and which layer it is.
type ShadowTarget = (wgpu::TextureView, Mat4, Option<SpotCone>, ShadowLayer);

/// The casters a set of shadow views draws from: each drawable's bounds
/// and class (`None` for one that casts no shadow), and its level of
/// detail's band, level and entity (ADR-0068), chosen from `eye`.
struct ShadowCasters<'a> {
    bounds: &'a [Option<WorldBounds>],
    classes: &'a [Option<u32>],
    class_count: usize,
    lod: &'a [Option<WorldLod>],
    level: &'a [u8],
    span: &'a [u32],
    eye: &'a LodEye,
}

/// Every shadow view's batches (ADR-0051, ADR-0052, ADR-0055): each
/// target's view entry, and the casters whose bounds reach its own
/// frustum and, for a spot's view, its cone, at the level of detail the
/// casters' `eye` picks (ADR-0068). Never the camera's frustum: a caster
/// out of sight still shadows what's in it. With `memo`, the views' memos
/// and what they cull from (ADR-0058), each view is its memo brought up
/// to date, and comes with its casters' stamps.
fn shadow_view_batches(
    casters: &ShadowCasters,
    targets: &[ShadowTarget],
    frame: &mut FrameDraws,
    stats: &mut PassStats,
    mut memo: Option<(&mut HashMap<ViewSlot, ViewMemo>, &CullInput)>,
) -> Vec<(ShadowViewDraws, Vec<u64>)> {
    let candidates = candidates(casters.classes, casters.level);
    let has_lod = casters.lod.iter().any(Option::is_some);
    targets
        .iter()
        .enumerate()
        .map(|(i, (target, view_proj, cone, _))| {
            let view = frame.view(ViewUniform {
                view_proj: view_proj.to_cols_array_2d(),
                camera_pos: [0.0; 4],
            });
            let planes = frustum_planes(*view_proj);
            let test = |b: &WorldBounds| {
                b.in_frustum(&planes) && cone.is_none_or(|cone| cone.reaches(b.sphere))
            };
            let (batches, stamps, count) = match memo.as_mut() {
                Some((memos, input)) => {
                    let key = ViewKey::new(*view_proj, cone.map(|c| c.words()))
                        .with_lod(has_lod.then_some(casters.eye));
                    let (batches, memo) =
                        ViewMemo::batches(memos, ViewSlot::Shadow(i), key, input, test, frame);
                    let count = count_view(&memo.seen, casters.level, casters.span);
                    (batches, memo.stamps.clone(), count)
                }
                None => {
                    let seen: Vec<u32> = (0..casters.classes.len())
                        .filter_map(|i| {
                            casters.classes[i]?;
                            let fade = lod_select(&casters.lod[i], casters.eye)?;
                            let shown = casters.bounds[i].is_none_or(|b| test(&b));
                            shown.then(|| encode_visible(i, fade))
                        })
                        .collect();
                    let items = seen.iter().map(|&v| {
                        let class = casters.classes[(v & INDEX_MASK) as usize];
                        (v, class.expect("selected only when cast"))
                    });
                    let batches = frame.batch(casters.class_count, items);
                    let count = count_view(&seen, casters.level, casters.span);
                    (batches, Vec::new(), count)
                }
            };
            stats.add_view(&batches, candidates, count);
            ((target.clone(), view, batches), stamps)
        })
        .collect()
}

/// Whether a view whose levels of detail are chosen from `eye` draws a
/// drawable with the band `lod` (ADR-0068), and its fade code: always
/// drawn whole without one.
fn lod_select(lod: &Option<WorldLod>, eye: &LodEye) -> Option<u8> {
    match lod {
        None => Some(0),
        Some(lod) => lod.select(eye),
    }
}

/// How many entities a pass could draw: those whose own mesh (level 0)
/// it has a class for (ADR-0068).
fn candidates(classes: &[Option<u32>], level: &[u8]) -> u32 {
    classes
        .iter()
        .zip(level)
        .filter(|(class, &level)| class.is_some() && level == 0)
        .count() as u32
}

/// Each prepared drawable's main-pass pipeline: its alpha mode's
/// (ADR-0048), skinned or not, unculled for a double-sided material
/// (ADR-0049), which `main_pipelines_for_drawables` built.
fn main_pipeline<'p>(
    pipelines: &'p MainPipelines,
    drawable: &Drawable,
    skinned: bool,
) -> &'p wgpu::RenderPipeline {
    if drawable.impostor.is_some() {
        return pipelines.impostor.as_ref().expect("built for impostors");
    }
    if drawable.terrain.is_some() {
        return pipelines.terrain.as_ref().expect("built for terrain");
    }
    let (static_pipeline, skinned_pipeline) = match drawable.alpha_mode {
        AlphaMode::Opaque => (&pipelines.static_mesh, &pipelines.skinned),
        AlphaMode::Mask => (&pipelines.static_mask, &pipelines.skinned_mask),
        AlphaMode::Blend => (&pipelines.static_blend, &pipelines.skinned_blend),
    };
    let pipeline = if skinned {
        skinned_pipeline
    } else {
        static_pipeline
    };
    match drawable.double_sided {
        false => pipeline,
        true => pipelines
            .two_sided
            .get(&(drawable.alpha_mode, skinned))
            .unwrap_or(pipeline),
    }
}

/// Everything `draw()` needs from the ECS world for one frame, but the
/// drawables, which `extract_scene` syncs into the context's
/// `DrawableCache` (ADR-0058).
struct ExtractedScene {
    view_proj: Mat4,
    camera_pos: Vec3,
    /// The projection's vertical scale, `1 / tan(fov_y / 2)`: how levels
    /// of detail measure screen size (ADR-0068).
    lod_scale: f32,
    texts: Vec<TextDrawable>,
    lights: Lights,
    ibl_source: IblSource,
    /// The crossfade's second environment (ADR-0040), when `map_b` is set.
    ibl_source_b: Option<IblSource>,
    sky: Option<SkySettings>,
    particles: ExtractedParticles,
    tonemap: TonemapSettings,
    msaa: u32,
    /// The scene's light probes (ADR-0054), validated, in entity order.
    probes: Vec<ProbeVolume>,
}

/// The camera's view as the sun's cascades are fitted to it (ADR-0052).
#[derive(Debug, Clone, Copy, PartialEq)]
struct CascadeCamera {
    position: Vec3,
    /// Unit view direction.
    forward: Vec3,
    /// `tan` of half the vertical field of view.
    tan_half_fov_y: f32,
    /// Width over height.
    aspect: f32,
    near: f32,
    /// Where the shadows end: `Camera.shadow_distance`, or `far` if nearer.
    distance: f32,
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
fn cascades_for(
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

/// Packs a `Material`'s UV transform for the shader, rejecting values that
/// can't tile sensibly (ADR-0028). A scene file can't spell NaN or infinity
/// in a way that survives loading (TOML `nan` reaches serde as JSON null, a
/// `SCENE_COMPONENT_ERROR`), so the finiteness checks guard programmatically
/// built worlds and script writes; the positivity check is the one a scene
/// author hits. Zero would collapse the texture to one texel, and negative
/// (mirrored) tiling would need the tangent frame flipped to keep normal
/// maps correct, which nothing needs yet.
fn validate_uv_transform(
    entity: hecs::Entity,
    material: &Material,
) -> Result<[f32; 4], RenderError> {
    let invalid = |reason: String| RenderError::InvalidMaterial {
        entity: format!("{entity:?}"),
        reason,
    };
    let [su, sv] = material.uv_scale;
    if !(su.is_finite() && sv.is_finite() && su > 0.0 && sv > 0.0) {
        return Err(invalid(format!(
            "uv_scale must be two finite, positive numbers (got {:?})",
            material.uv_scale
        )));
    }
    let [ou, ov] = material.uv_offset;
    if !(ou.is_finite() && ov.is_finite()) {
        return Err(invalid(format!(
            "uv_offset must be two finite numbers (got {:?})",
            material.uv_offset
        )));
    }
    Ok([su, sv, ou, ov])
}

/// The cosine and sine of a `Material`'s `uv_rotation` (ADR-0049), which
/// must be finite. No rotation is exactly `[1, 0]`, which the shaders read
/// as "unrotated" and skip, so unrotated materials draw as they did before
/// the field existed. Computed in `f64` and rounded once, so the pair is
/// the same on every platform's libm to within that rounding.
fn validate_uv_rotation(
    entity: hecs::Entity,
    material: &Material,
) -> Result<[f32; 2], RenderError> {
    let rotation = material.uv_rotation;
    if !rotation.is_finite() {
        return Err(RenderError::InvalidMaterial {
            entity: format!("{entity:?}"),
            reason: format!("uv_rotation must be a finite number of radians (got {rotation:?})"),
        });
    }
    if rotation == 0.0 {
        return Ok([1.0, 0.0]);
    }
    let (sin, cos) = f64::from(rotation).sin_cos();
    Ok([cos as f32, sin as f32])
}

/// Checks a `Material`'s `color`, `roughness`, `metallic` and
/// `normal_scale` are finite: NaN or infinity would poison shading and tone
/// mapping. No range is imposed beyond that.
fn validate_material_factors(entity: hecs::Entity, material: &Material) -> Result<(), RenderError> {
    let reason = if !material.color.iter().all(|c| c.is_finite()) {
        format!(
            "color must be three finite numbers (got {:?})",
            material.color
        )
    } else if !material.roughness.is_finite() {
        format!("roughness must be finite (got {:?})", material.roughness)
    } else if !material.metallic.is_finite() {
        format!("metallic must be finite (got {:?})", material.metallic)
    } else if !material.normal_scale.is_finite() {
        format!(
            "normal_scale must be finite (got {:?})",
            material.normal_scale
        )
    } else {
        return Ok(());
    };
    Err(RenderError::InvalidMaterial {
        entity: format!("{entity:?}"),
        reason,
    })
}

/// `RENDER_INVALID_TRANSFORM` for a drawn mesh whose `Transform` isn't
/// finite: its bounds would be NaN, and it would be culled from every view
/// without a word.
fn validate_drawable_transform(entity: hecs::Entity, t: &Transform) -> Result<(), RenderError> {
    if t.position.is_finite() && t.rotation.is_finite() && t.scale.is_finite() {
        return Ok(());
    }
    Err(RenderError::InvalidTransform {
        entity: format!("{entity:?}"),
        reason: format!(
            "position {:?}, rotation {:?} and scale {:?} must all be finite",
            t.position.to_array(),
            t.rotation.to_array(),
            t.scale.to_array()
        ),
    })
}

/// Checks a `Material`'s emissive radiance (ADR-0037): each component
/// finite and non-negative. Above 1 is fine — emissive is HDR radiance,
/// not a reflectance — but negative light would subtract from the lit
/// result, and NaN or infinity would poison tone mapping (and bloom).
fn validate_emissive(entity: hecs::Entity, material: &Material) -> Result<[f32; 3], RenderError> {
    let emissive = material.emissive;
    if !emissive.iter().all(|c| c.is_finite() && *c >= 0.0) {
        return Err(RenderError::InvalidMaterial {
            entity: format!("{entity:?}"),
            reason: format!(
                "emissive must be three finite, non-negative numbers (got {emissive:?})"
            ),
        });
    }
    Ok(emissive)
}

/// Checks a `Material`'s `alpha` or `alpha_cutoff` (ADR-0048), named by
/// `field`: finite and in `[0, 1]`, glTF's range. Checked in every alpha
/// mode, so a typo fails before the mode that reads it is set.
fn validate_alpha(entity: hecs::Entity, field: &str, value: f32) -> Result<f32, RenderError> {
    if !(value.is_finite() && (0.0..=1.0).contains(&value)) {
        return Err(RenderError::InvalidMaterial {
            entity: format!("{entity:?}"),
            reason: format!("{field} must be a finite number from 0 to 1 (got {value:?})"),
        });
    }
    Ok(value)
}

/// Checks a `Material`'s `occlusion_strength` (ADR-0043) and returns the
/// strength the shader sees. glTF's range: finite, in `[0, 1]` (0 ignores
/// the map, 1 applies it fully); above 1 would push occlusion past black,
/// and below 0 would brighten the very cavities it's meant to darken.
/// Without an `occlusion_texture` the result is 0 whatever the field says,
/// which the shader reads as "no occlusion" and skips.
fn occlusion_strength_for(entity: hecs::Entity, material: &Material) -> Result<f32, RenderError> {
    let strength = material.occlusion_strength;
    if !(strength.is_finite() && (0.0..=1.0).contains(&strength)) {
        return Err(RenderError::InvalidMaterial {
            entity: format!("{entity:?}"),
            reason: format!(
                "occlusion_strength must be a finite number from 0 to 1 (got {strength:?})"
            ),
        });
    }
    Ok(match material.occlusion_texture {
        Some(_) => strength,
        None => 0.0,
    })
}

/// What image-based lighting is built from this frame (ADR-0031), plus
/// the crossfade's second environment (ADR-0040).
struct EnvironmentLighting {
    source: IblSource,
    /// The shader's `LightingUniforms::ibl` vector.
    params: [f32; 4],
    /// `map_b`'s source, when there is one.
    source_b: Option<IblSource>,
    /// The shader's `LightingUniforms::ibl_b` vector; `w` is the blend.
    params_b: [f32; 4],
    /// `ground_albedo`, validated (ADR-0045).
    ground_albedo: Option<[f32; 3]>,
    /// The haze, validated, when its density is above 0 (ADR-0071).
    haze: Option<Haze>,
}

/// `ibl::ground_lobe()` packed four to a vec4 for the lighting uniform,
/// built on first use (only scenes with a ground pay for it).
fn ground_lobe_vec4s() -> &'static [[f32; 4]; GROUND_LOBE_VEC4S] {
    static PACKED: std::sync::OnceLock<[[f32; 4]; GROUND_LOBE_VEC4S]> = std::sync::OnceLock::new();
    PACKED.get_or_init(|| {
        let lobe = ibl::ground_lobe();
        std::array::from_fn(|i| std::array::from_fn(|j| lobe[4 * i + j]))
    })
}

/// The ground's radiance this frame (ADR-0045): its albedo times the
/// irradiance over π an open horizontal plane gets, from the directional
/// lights and from the environment above the horizon, weighted exactly as
/// the shader weights the two maps' lighting (each map's intensity, and
/// `map_blend` when it's above 0).
fn ground_radiance(
    ground: &GroundLighting,
    uniforms: &LightingUniforms,
    sky_up: [f32; 3],
    sky_up_b: [f32; 3],
) -> [f32; 3] {
    let sky = sky_irradiance(uniforms, sky_up, sky_up_b);
    std::array::from_fn(|i| ground.albedo[i] * (ground.direct[i] + sky[i]))
}

/// Validates one environment map's settings (`map` or `map_b`, named by
/// `prefix`) and returns its IBL source and its `[intensity, cos, sin]`.
fn map_lighting(
    prefix: &str,
    hash: &str,
    intensity: f32,
    rotation: f32,
    clamp: f32,
    ground: bool,
) -> Result<(IblSource, [f32; 3]), RenderError> {
    let invalid = |reason: String| Err(RenderError::InvalidEnvironment(reason));
    if !(intensity.is_finite() && intensity >= 0.0) {
        return invalid(format!(
            "{prefix}_intensity must be a finite, non-negative number (got {intensity})"
        ));
    }
    if !rotation.is_finite() {
        return invalid(format!(
            "{prefix}_rotation must be a finite number of degrees (got {rotation})"
        ));
    }
    if !(clamp.is_finite() && clamp > 0.0) {
        return invalid(format!(
            "{prefix}_lighting_clamp must be a finite, positive radiance (got {clamp})"
        ));
    }
    let rotation = rotation.to_radians();
    Ok((
        IblSource::Map {
            hash: hash.to_string(),
            clamp,
            ground,
        },
        [intensity, rotation.cos(), rotation.sin()],
    ))
}

/// Validates `[environment]` and picks what image-based lighting is built
/// from (ADR-0031): the map when there is one, otherwise the hemisphere
/// sky/ground gradient scaled by `intensity`. A `map_b` adds a second map
/// that `map_blend` fades toward (ADR-0040).
fn environment_lighting(
    environment: &EnvironmentSettings,
) -> Result<EnvironmentLighting, RenderError> {
    let invalid = |reason: String| Err(RenderError::InvalidEnvironment(reason));
    let non_negative = |value: f32| value.is_finite() && value >= 0.0;
    let max_lod = (ibl::SPECULAR_LEVELS - 1) as f32;
    let haze = validate_haze(&environment.haze)?;
    let size = environment.sun_disc_size;
    if !(size.is_finite() && (0.0..=MAX_SUN_DISC_SIZE).contains(&size)) {
        return invalid(format!(
            "sun_disc_size must be a finite angular diameter from 0 (no disc) to \
             {MAX_SUN_DISC_SIZE} degrees (got {size})"
        ));
    }
    if !non_negative(environment.sun_disc_intensity) {
        return invalid(format!(
            "sun_disc_intensity must be a finite, non-negative number (got {})",
            environment.sun_disc_intensity
        ));
    }
    if let Some(albedo) = environment.ground_albedo {
        if environment.map.is_none() {
            return invalid(
                "ground_albedo is set without a `map`: the fallback environment already has \
                 its own `ground_color`"
                    .to_string(),
            );
        }
        if !albedo
            .iter()
            .all(|&c| c.is_finite() && (0.0..=1.0).contains(&c))
        {
            return invalid(format!(
                "ground_albedo must be three finite reflectances from 0 to 1 (got {albedo:?})"
            ));
        }
    }
    let ground = environment.ground_albedo.is_some();
    let blend = environment.map_blend;
    if !(blend.is_finite() && (0.0..=1.0).contains(&blend)) {
        return invalid(format!(
            "map_blend must be a finite number from 0 (only `map`) to 1 (only `map_b`) \
             (got {blend})"
        ));
    }
    let (source_b, params_b) = match (&environment.map, &environment.map_b) {
        (None, Some(_)) => {
            return invalid("map_b is set without a `map` to crossfade from".to_string())
        }
        (_, None) if blend > 0.0 => {
            return invalid(format!(
                "map_blend is {blend}, but there's no `map_b` to crossfade toward"
            ))
        }
        (_, None) => (None, [1.0, 1.0, 0.0, 0.0]),
        (Some(_), Some(map_b)) => {
            let (source, [intensity, cos, sin]) = map_lighting(
                "map_b",
                map_b,
                environment.map_b_intensity,
                environment.map_b_rotation,
                environment.map_b_lighting_clamp,
                ground,
            )?;
            (Some(source), [intensity, cos, sin, blend])
        }
    };
    match &environment.map {
        Some(map) => {
            let (source, [intensity, cos, sin]) = map_lighting(
                "map",
                map,
                environment.map_intensity,
                environment.map_rotation,
                environment.map_lighting_clamp,
                ground,
            )?;
            Ok(EnvironmentLighting {
                source,
                params: [intensity, cos, sin, max_lod],
                source_b,
                params_b,
                ground_albedo: environment.ground_albedo,
                haze,
            })
        }
        None => {
            if !non_negative(environment.intensity) {
                return invalid(format!(
                    "intensity must be a finite, non-negative number (got {})",
                    environment.intensity
                ));
            }
            for (name, color) in [
                ("sky_color", environment.sky_color),
                ("ground_color", environment.ground_color),
            ] {
                if !color.iter().all(|&c| non_negative(c)) {
                    return invalid(format!(
                        "{name} must be three finite, non-negative numbers (got {color:?})"
                    ));
                }
            }
            Ok(EnvironmentLighting {
                source: IblSource::Gradient {
                    sky: environment.sky_color,
                    ground: environment.ground_color,
                },
                params: [environment.intensity, 1.0, 0.0, max_lod],
                source_b,
                params_b,
                ground_albedo: None,
                haze,
            })
        }
    }
}

/// Validates `[environment.haze]` (ADR-0071), and returns it when it's on.
fn validate_haze(haze: &Haze) -> Result<Option<Haze>, RenderError> {
    let invalid = |reason: String| Err(RenderError::InvalidEnvironment(reason));
    let non_negative = |value: f32| value.is_finite() && value >= 0.0;
    for (name, value) in [
        ("density", haze.density),
        ("height_falloff", haze.height_falloff),
        ("start_distance", haze.start_distance),
        ("sun_scatter", haze.sun_scatter),
    ] {
        if !non_negative(value) {
            return invalid(format!(
                "haze.{name} must be a finite, non-negative number (got {value})"
            ));
        }
    }
    if !haze.base_height.is_finite() {
        return invalid(format!(
            "haze.base_height must be a finite height in metres (got {})",
            haze.base_height
        ));
    }
    let g = haze.sun_anisotropy;
    if !(g.is_finite() && g > -1.0 && g < 1.0) {
        return invalid(format!(
            "haze.sun_anisotropy must be a finite number strictly between -1 and 1 (got {g})"
        ));
    }
    if let HazeColor::Linear(color) = haze.color {
        if !color.iter().all(|&c| non_negative(c)) {
            return invalid(format!(
                "haze.color must be \"sky\" or three finite, non-negative radiances \
                 (got {color:?})"
            ));
        }
    }
    Ok((haze.density > 0.0).then(|| haze.clone()))
}

/// The haze's part of the lighting uniform (ADR-0071), all but the sky's
/// table: the extinction at the camera's height (the exponent clamped, so
/// a camera far below `base_height` can't overflow it), and the sun's
/// scattered light from the shadow-casting directional light, if any.
fn haze_uniforms(
    haze: &Haze,
    camera: Vec3,
    sun: Option<(Vec3, [f32; 3])>,
) -> ([f32; 4], [f32; 4], [f32; 4], [f32; 4]) {
    let exponent = (-haze.height_falloff * (camera.y - haze.base_height)).clamp(-80.0, 80.0);
    let at_camera = haze.density * exponent.exp();
    let (sun_light, toward) = match sun {
        Some((direction, irradiance)) if direction.length_squared() > 0.0 => (
            irradiance.map(|e| e * haze.sun_scatter),
            -direction.normalize(),
        ),
        _ => ([0.0; 3], Vec3::ZERO),
    };
    (
        [at_camera, haze.height_falloff, haze.start_distance, 1.0],
        camera.extend(0.0).to_array(),
        [
            sun_light[0],
            sun_light[1],
            sun_light[2],
            haze.sun_anisotropy,
        ],
        toward.extend(0.0).to_array(),
    )
}

/// The haze's inscattered color by world direction this frame (ADR-0071):
/// a fixed color everywhere, or the sky's, each map's own table turned by
/// its rotation and weighted exactly as the shader weights the two maps'
/// lighting (`sky_irradiance`'s weights).
fn haze_sky_table(
    color: &HazeColor,
    uniforms: &LightingUniforms,
    sky: &[[f32; 3]],
    sky_b: &[[f32; 3]],
) -> [[f32; 4]; HAZE_SKY_VEC4S] {
    if let HazeColor::Linear([r, g, b]) = *color {
        return [[r, g, b, 0.0]; HAZE_SKY_VEC4S];
    }
    let blend = uniforms.ibl_b[3];
    let (weight, weight_b) = if blend > 0.0 {
        (uniforms.ibl[0] * (1.0 - blend), uniforms.ibl_b[0] * blend)
    } else {
        (uniforms.ibl[0], 0.0)
    };
    // `environment_dir` in pbr_fragment.wgsl: the world direction in a
    // map's own frame.
    let turn = |d: [f32; 3], c: f32, s: f32| [c * d[0] - s * d[2], d[1], s * d[0] + c * d[2]];
    let mut table = [[0.0; 4]; HAZE_SKY_VEC4S];
    for (row, &elevation) in ibl::HAZE_ELEVATIONS.iter().enumerate() {
        for k in 0..HAZE_AZIMUTHS {
            let dir = ibl::haze_direction(ibl::haze_azimuth(k, HAZE_AZIMUTHS), elevation);
            let a = ibl::haze_lookup(
                sky,
                ibl::HAZE_MAP_AZIMUTHS,
                row,
                turn(dir, uniforms.ibl[1], uniforms.ibl[2]),
            );
            let mut rgb = a.map(|c| c * weight);
            if weight_b > 0.0 {
                let b = ibl::haze_lookup(
                    sky_b,
                    ibl::HAZE_MAP_AZIMUTHS,
                    row,
                    turn(dir, uniforms.ibl_b[1], uniforms.ibl_b[2]),
                );
                for (c, v) in rgb.iter_mut().zip(b) {
                    *c += v * weight_b;
                }
            }
            table[row * HAZE_AZIMUTHS + k] = [rgb[0], rgb[1], rgb[2], 0.0];
        }
    }
    table
}

/// Irradiance over π that the directional lights give an open, upward-
/// facing plane (ADR-0045): `Σ color × intensity × max(−d.y, 0) / π`, with
/// `d` each light's normalized direction of travel. Unshadowed, since the
/// ground a surface sees is mostly open ground; point lights are local and
/// left out. A zero direction contributes nothing.
fn ground_direct_irradiance(lights: &[GpuLight]) -> [f32; 3] {
    let mut sum = [0.0f32; 3];
    for light in lights.iter().filter(|l| l.pos_or_dir[3] == 0.0) {
        let direction = Vec3::from_slice(&light.pos_or_dir[..3]).normalize_or_zero();
        let cosine = (-direction.y).max(0.0);
        for (s, c) in sum.iter_mut().zip(&light.color_intensity[..3]) {
            *s += c * light.color_intensity[3] * cosine;
        }
    }
    sum.map(|s| s / std::f32::consts::PI)
}

/// A directional or spot light's `direction` in world space (ADR-0050):
/// the authored vector, which is in the entity's own frame, turned by its
/// `Transform.rotation`. A hand-placed light's rotation is the identity,
/// and then the vector is used exactly as written (no rotation is applied
/// at all, so it isn't even rounded); a light that's a prefab part turns
/// with its instance.
fn light_direction(transform: &Transform, direction: Vec3) -> Vec3 {
    if transform.rotation == glam::Quat::IDENTITY {
        direction
    } else {
        transform.rotation * direction
    }
}

/// A spot light's cone (ADR-0050) as `KHR_lights_punctual`'s reference
/// implementation precomputes it: `[scale, offset]` with
/// `scale = 1 / max(0.001, cos inner - cos outer)` and
/// `offset = -cos outer * scale`. The shader's
/// `clamp(cos θ * scale + offset, 0, 1)²` is then 0 at the outer cone, 1
/// at the inner, and a smooth ramp between; equal angles give a hard edge
/// a thousandth of a cosine wide. Cosines are taken in `f64` and rounded
/// once, so every platform's libm agrees to that rounding.
fn spot_cone(inner_degrees: f32, outer_degrees: f32) -> [f32; 2] {
    let cos_inner = f64::from(inner_degrees).to_radians().cos();
    let cos_outer = f64::from(outer_degrees).to_radians().cos();
    let scale = 1.0 / (cos_inner - cos_outer).max(0.001);
    [scale as f32, (-cos_outer * scale) as f32]
}

/// Checks a `Light`'s values (ADR-0050): color and intensity finite and
/// non-negative, a point or spot range finite and positive, a directional
/// or spot direction finite and non-zero, and a spot's cone with
/// `0 <= inner <= outer` and `0 < outer <= 90` degrees. Every kind is
/// checked, so a NaN written by a script fails loudly instead of
/// blackening the frame.
fn validate_light(entity: hecs::Entity, light: &Light) -> Result<(), RenderError> {
    let invalid = |reason: String| RenderError::InvalidLight {
        entity: format!("{entity:?}"),
        reason,
    };
    if !light.color.iter().all(|c| c.is_finite() && *c >= 0.0) {
        return Err(invalid(format!(
            "color must be three finite, non-negative numbers (got {:?})",
            light.color
        )));
    }
    if !(light.intensity.is_finite() && light.intensity >= 0.0) {
        return Err(invalid(format!(
            "intensity must be a finite, non-negative number (got {:?})",
            light.intensity
        )));
    }
    let check_direction = |direction: Vec3| {
        if direction.is_finite() && direction != Vec3::ZERO {
            Ok(())
        } else {
            Err(invalid(format!(
                "direction must be three finite numbers, not all zero (got {:?})",
                direction.to_array()
            )))
        }
    };
    let check_range = |range: f32| {
        if range.is_finite() && range > 0.0 {
            Ok(())
        } else {
            Err(invalid(format!(
                "range must be a finite, positive distance (got {range:?})"
            )))
        }
    };
    match light.kind {
        LightKind::Directional { direction } => check_direction(direction),
        LightKind::Point { range } => check_range(range),
        LightKind::Spot {
            direction,
            range,
            inner_cone_degrees: inner,
            outer_cone_degrees: outer,
        } => {
            check_direction(direction)?;
            check_range(range)?;
            if !(outer.is_finite() && outer > 0.0 && outer <= 90.0) {
                return Err(invalid(format!(
                    "outer_cone_degrees must be a finite angle above 0 and at most 90 \
                     (got {outer:?})"
                )));
            }
            if !(inner.is_finite() && inner >= 0.0 && inner <= outer) {
                return Err(invalid(format!(
                    "inner_cone_degrees must be a finite angle from 0 to \
                     outer_cone_degrees ({outer:?}) (got {inner:?})"
                )));
            }
            Ok(())
        }
    }
}

/// The sky's sun disc (ADR-0042), as `sky_shader.wgsl`'s `sun` and
/// `sun_radiance`: the unit direction toward the shadow caster (where its
/// light comes from) with the disc's angular radius in radians, and the
/// disc's mean radiance. That's the light's `color × intensity` over the
/// disc's solid angle, so the disc delivers the light's own irradiance,
/// times `sun_disc_intensity`. A radius of 0 (no caster, a zero
/// direction, or `sun_disc_size = 0`) draws no disc.
fn sun_disc(
    environment: &EnvironmentSettings,
    light: Option<(Vec3, [f32; 3])>,
) -> ([f32; 4], [f32; 4]) {
    let none = ([0.0; 4], [0.0; 4]);
    let Some((direction, irradiance)) = light else {
        return none;
    };
    let toward = -direction.normalize_or_zero();
    let radius = (environment.sun_disc_size * 0.5).to_radians();
    if toward == Vec3::ZERO || radius <= 0.0 {
        return none;
    }
    // 2π(1 − cos r), written so a half-degree disc keeps its precision.
    let solid_angle = 4.0 * std::f32::consts::PI * (radius * 0.5).sin().powi(2);
    let scale = environment.sun_disc_intensity / solid_angle;
    let [r, g, b] = irradiance.map(|e| e * scale);
    ([toward.x, toward.y, toward.z, radius], [r, g, b, 0.0])
}

/// A spot's cone as the shadow views cull with it (ADR-0051): a draw whose
/// bounds lie wholly outside it can't shadow anything the spot lights.
#[derive(Debug, Clone, Copy, PartialEq)]
struct SpotCone {
    apex: Vec3,
    /// Unit direction the light travels.
    axis: Vec3,
    /// The outer half-angle, in radians.
    outer: f32,
}

impl SpotCone {
    /// Its apex, axis and half-angle, for a key (`ViewKey`).
    fn words(&self) -> [f32; 7] {
        let [x, y, z] = self.apex.to_array();
        let [u, v, w] = self.axis.to_array();
        [x, y, z, u, v, w, self.outer]
    }

    /// Whether a sphere is at least partly inside the cone (conservative:
    /// the sphere's angular radius as seen from the apex is added to the
    /// cone's).
    fn reaches(&self, (center, radius): (Vec3, f32)) -> bool {
        let to = center - self.apex;
        let distance = to.length();
        if distance <= radius {
            return true;
        }
        let angle = (to.dot(self.axis) / distance).clamp(-1.0, 1.0).acos();
        angle - (radius / distance).asin() <= self.outer
    }
}

/// A shadow-casting spot or point light's views (ADR-0051).
#[derive(Debug, Clone, PartialEq)]
struct LocalShadow {
    /// `GpuLight::spot_dir.w`: 0 for a spot's one view down its axis,
    /// else bit `f` set for each cube face `f` (+X, −X, +Y, −Y, +Z, −Z)
    /// that has a view.
    mask: u8,
    /// One view per set bit, in face order, or the spot's one view.
    views: Vec<GpuShadowView>,
    /// A spot's cone, which every one of its views also culls by.
    cone: Option<SpotCone>,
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
fn local_shadow(transform: &Transform, light: &Light) -> Option<LocalShadow> {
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

/// The operator's index as `tonemap_shader.wgsl` switches on it.
fn tonemap_shader_index(tonemap: Tonemap) -> u32 {
    match tonemap {
        Tonemap::Agx => 0,
        Tonemap::Aces => 1,
        Tonemap::None => 2,
    }
}

/// `RENDER_INVALID_CAMERA` for a camera that can't make a view: a
/// non-finite position or target, a target at its position, a `near` that
/// isn't positive, a `far` not beyond it, or a `fov_y_degrees` outside
/// (0, 180).
fn validate_camera(
    entity: hecs::Entity,
    t: &Transform,
    camera: &Camera,
) -> Result<(), RenderError> {
    let reason = if !(t.position.is_finite() && camera.target.is_finite()) {
        "its Transform.position and target must be finite".to_string()
    } else if camera.target == t.position {
        format!(
            "its target {} is its position: it must look somewhere",
            camera.target
        )
    } else if !(camera.near.is_finite() && camera.near > 0.0) {
        format!(
            "near = {} — it must be a finite distance above 0",
            camera.near
        )
    } else if !(camera.far.is_finite() && camera.far > camera.near) {
        format!(
            "far = {} — it must be finite and beyond near ({})",
            camera.far, camera.near
        )
    } else if !(camera.fov_y_degrees > 0.0 && camera.fov_y_degrees < 180.0) {
        format!(
            "fov_y_degrees = {} — it must be above 0 and below 180",
            camera.fov_y_degrees
        )
    } else {
        return Ok(());
    };
    Err(RenderError::InvalidCamera {
        entity: format!("{entity:?}"),
        reason,
    })
}

/// The camera's view matrix, looking from `position` at `target`. Its up is
/// `Y`, or `X` when the view is exactly parallel to `Y` (a top-down
/// camera), where `Y` gives no right vector — the fallback the shadow
/// views use (`cascades_for`).
fn camera_view(position: Vec3, target: Vec3) -> Mat4 {
    let forward = (target - position).normalize();
    let up = if forward.cross(Vec3::Y).try_normalize().is_some() {
        Vec3::Y
    } else {
        Vec3::X
    };
    glam::camera::rh::view::look_at_mat4(position, target, up)
}

/// `terrains` and `assets_dir` are where a `Terrain`'s heights are loaded
/// from (ADR-0070); without an assets dir a terrain fails to draw.
fn extract_scene(
    world: &hecs::World,
    width: u32,
    height: u32,
    environment: EnvironmentSettings,
    cache: &mut DrawableCache,
    terrains: &mut TerrainGeometries,
    assets_dir: Option<&Path>,
) -> Result<ExtractedScene, RenderError> {
    let mut cameras: Vec<_> = world
        .query::<(&Transform, &Camera)>()
        .iter()
        .map(|(e, (t, c))| (e, *t, *c))
        .collect();
    cameras.sort_by_key(|(e, _, _)| e.to_bits());
    let (camera_entity, camera_transform, camera) = match cameras.len() {
        0 => return Err(RenderError::NoCamera),
        1 => cameras[0],
        n => return Err(RenderError::MultipleCameras(n)),
    };
    validate_camera(camera_entity, &camera_transform, &camera)?;
    if !camera.exposure.is_finite() {
        return Err(RenderError::InvalidExposure(camera.exposure));
    }
    let msaa = validate_msaa(camera.msaa)?;
    if !(camera.bloom.is_finite() && (0.0..=1.0).contains(&camera.bloom)) {
        return Err(RenderError::InvalidBloom(camera.bloom));
    }
    if !(camera.shadow_distance.is_finite() && camera.shadow_distance > camera.near) {
        return Err(RenderError::InvalidShadowDistance {
            shadow_distance: camera.shadow_distance,
            near: camera.near,
        });
    }
    let aspect = width as f32 / height as f32;
    let cascade_camera = CascadeCamera {
        position: camera_transform.position,
        forward: (camera.target - camera_transform.position).normalize_or_zero(),
        tan_half_fov_y: (camera.fov_y_degrees.to_radians() * 0.5).tan(),
        aspect,
        near: camera.near,
        distance: camera.shadow_distance.min(camera.far),
    };

    // The drawables, into the context's cache (ADR-0058): only new or
    // changed ones are built and validated, in entity order.
    let store = assets_dir.map(engine_assets::AssetStore::new);
    cache.sync(world, &mut |e, t, item| {
        let (m, mat, palette) = match item {
            Item::Mesh(m, mat, palette) => (m, mat, palette),
            Item::Terrain(terrain) => {
                // A terrain (ADR-0070): a drawable per chunk and level.
                validate_terrain(e, t, terrain)?;
                let store = store.as_ref().ok_or_else(|| RenderError::InvalidTerrain {
                    entity: format!("{e:?}"),
                    reason: "there's no asset store to load its heightmap from".to_string(),
                })?;
                let geometry = terrains.get(terrain, store)?;
                return Ok(terrain_drawables(e, t, terrain, geometry));
            }
        };
        validate_drawable_transform(e, t)?;
        validate_material_factors(e, mat)?;
        let base = Drawable {
            entity: e,
            transform: *t,
            mesh: m.mesh.clone(),
            color: mat.color,
            roughness: mat.roughness,
            metallic: mat.metallic,
            texture: mat.texture.clone(),
            metallic_roughness_texture: mat.metallic_roughness_texture.clone(),
            normal_texture: mat.normal_texture.clone(),
            normal_scale: mat.normal_scale,
            emissive_texture: mat.emissive_texture.clone(),
            emissive: validate_emissive(e, mat)?,
            occlusion_texture: mat.occlusion_texture.clone(),
            occlusion_strength: occlusion_strength_for(e, mat)?,
            uv_transform: validate_uv_transform(e, mat)?,
            uv_rotation: validate_uv_rotation(e, mat)?,
            double_sided: mat.double_sided,
            // A hidden mesh (ADR-0060) is drawn by no pass.
            visible: m.visible,
            casts_shadow: m.visible && m.casts_shadow,
            two_sided_shadow: m.two_sided_shadow,
            in_light_probes: m.visible && m.in_light_probes,
            alpha_mode: mat.alpha_mode,
            alpha: validate_alpha(e, "alpha", mat.alpha)?,
            alpha_cutoff: validate_alpha(e, "alpha_cutoff", mat.alpha_cutoff)?,
            skin: m.skin.clone(),
            joint_matrices: palette.map(|p| p.matrices.clone()),
            tangent: m.tangent.clone(),
            level: 0,
            lod: None,
            impostor: None,
            terrain: None,
        };
        // Levels of detail (ADR-0068): a drawable per level with a mesh.
        if let Some(lod) = &m.lod {
            let invalid = |reason: String| RenderError::InvalidMeshLod {
                entity: format!("{e:?}"),
                reason,
            };
            lod.validate().map_err(invalid)?;
            if m.skin.is_some() {
                return Err(invalid(
                    "a skinned mesh can't have levels of detail".to_string(),
                ));
            }
        }
        Ok(expand_levels(base, m.lod.as_ref()))
    })?;

    let mut texts: Vec<_> = world
        .query::<&Text>()
        .iter()
        .map(|(e, t)| {
            (
                e,
                TextDrawable {
                    content: t.content.clone(),
                    x: t.x,
                    y: t.y,
                    size: t.size,
                    color: [t.color[0], t.color[1], t.color[2], 1.0],
                    font: t.font.clone(),
                },
            )
        })
        .collect();
    texts.sort_by_key(|(e, _)| e.to_bits());

    let mut scene_lights: Vec<_> = world
        .query::<(&Transform, &Light)>()
        .iter()
        .map(|(e, (t, l))| (e, *t, *l))
        .collect();
    scene_lights.sort_by_key(|(e, _, _)| e.to_bits());
    if scene_lights.len() > MAX_LIGHTS {
        return Err(RenderError::TooManyLights(scene_lights.len()));
    }

    for (entity, _, light) in &scene_lights {
        validate_light(*entity, light)?;
    }

    // Shadow caster validation (Phase 5, ADR-0051): at most one
    // directional light may set `casts_shadow`, and the spot and point
    // lights that do must fit the local shadow views' budget.
    let directional_casters = scene_lights
        .iter()
        .filter(|(_, _, l)| l.casts_shadow && matches!(l.kind, LightKind::Directional { .. }))
        .count();
    if directional_casters > 1 {
        return Err(RenderError::MultipleShadowCasters(directional_casters));
    }
    let local_shadows: Vec<Option<LocalShadow>> = scene_lights
        .iter()
        .map(|(_, transform, light)| local_shadow(transform, light))
        .collect();
    let local_views: usize = local_shadows.iter().flatten().map(|s| s.views.len()).sum();
    if local_views > MAX_LOCAL_SHADOW_VIEWS {
        return Err(RenderError::ShadowBudgetExceeded {
            views: local_views,
            casters: scene_lights
                .iter()
                .zip(&local_shadows)
                .filter_map(|((entity, _, light), shadow)| {
                    let kind = match light.kind {
                        LightKind::Spot { .. } => "spot",
                        _ => "point",
                    };
                    shadow
                        .as_ref()
                        .map(|s| (format!("{entity:?}"), kind, s.views.len()))
                })
                .collect(),
        });
    }
    let mut shadow_views = Vec::with_capacity(local_views);
    let mut shadow_cones = Vec::with_capacity(local_views);

    let environment_lighting = environment_lighting(&environment)?;

    let mut gpu_lights = Vec::with_capacity(scene_lights.len().max(1));
    // Index into `gpu_lights` of the shadow caster, or `-1` if none — the
    // synthesized zero-light fallback below never casts a shadow.
    let mut shadow_caster_index: i32 = -1;
    let mut cascades = [GpuShadowView {
        view_proj: Mat4::IDENTITY.to_cols_array_2d(),
        params: [0.0; 4],
    }; SHADOW_CASCADES];
    let mut cascade_blend = [0.0; 4];
    // The shadow caster's direction (the way its light travels) and
    // `color × intensity`, which the sky's sun disc is drawn from.
    let mut sun_light: Option<(Vec3, [f32; 3])> = None;
    let light_count = if scene_lights.is_empty() {
        // No `Light` entity anywhere in the scene — synthesize one fallback
        // directional light matching the pre-Phase-4 hardcoded look exactly,
        // so no existing scene file needs a `Light` added to keep rendering.
        gpu_lights.push(GpuLight {
            pos_or_dir: [LIGHT_DIR.x, LIGHT_DIR.y, LIGHT_DIR.z, LIGHT_DIRECTIONAL],
            color_intensity: [1.0, 1.0, 1.0, 0.85],
            range: [0.0; 4],
            spot_dir: [0.0; 4],
        });
        1
    } else {
        let count = scene_lights.len();
        for (i, ((_, transform, light), shadow)) in
            scene_lights.into_iter().zip(local_shadows).enumerate()
        {
            // A local caster's slot (ADR-0051): its first view plus 1, and
            // its cube-face mask; zero for every other light.
            let (slot, mask) = match shadow {
                Some(shadow) => {
                    let slot = shadow_views.len() as f32 + 1.0;
                    shadow_cones.extend(std::iter::repeat_n(shadow.cone, shadow.views.len()));
                    shadow_views.extend(shadow.views);
                    (slot, f32::from(shadow.mask))
                }
                None => (0.0, 0.0),
            };
            let color_intensity = [
                light.color[0],
                light.color[1],
                light.color[2],
                light.intensity,
            ];
            let position = transform.position;
            gpu_lights.push(match light.kind {
                LightKind::Directional { direction } => {
                    let direction = light_direction(&transform, direction);
                    GpuLight {
                        pos_or_dir: [direction.x, direction.y, direction.z, LIGHT_DIRECTIONAL],
                        color_intensity,
                        range: [0.0; 4],
                        spot_dir: [0.0; 4],
                    }
                }
                LightKind::Point { range } => GpuLight {
                    pos_or_dir: [position.x, position.y, position.z, LIGHT_POINT],
                    color_intensity,
                    range: [range, 0.0, 0.0, slot],
                    spot_dir: [0.0, 0.0, 0.0, mask],
                },
                LightKind::Spot {
                    direction,
                    range,
                    inner_cone_degrees,
                    outer_cone_degrees,
                } => {
                    let direction = light_direction(&transform, direction).normalize();
                    let [scale, offset] = spot_cone(inner_cone_degrees, outer_cone_degrees);
                    GpuLight {
                        pos_or_dir: [position.x, position.y, position.z, LIGHT_SPOT],
                        color_intensity,
                        range: [range, scale, offset, slot],
                        spot_dir: [direction.x, direction.y, direction.z, mask],
                    }
                }
            });
            // The sun's map is the directional caster's alone; a local
            // caster's shadow is its slot above (ADR-0051).
            if light.casts_shadow {
                if let LightKind::Directional { direction } = light.kind {
                    shadow_caster_index = i as i32;
                    let direction = light_direction(&transform, direction);
                    (cascades, cascade_blend) = cascades_for(direction, &cascade_camera);
                    sun_light = Some((direction, light.color.map(|c| c * light.intensity)));
                }
            }
        }
        count
    };
    let uniforms = LightingUniforms {
        cascades,
        cascade_blend,
        shadow_camera: cascade_camera.position.extend(0.0).to_array(),
        shadow_forward: cascade_camera.forward.extend(0.0).to_array(),
        count: light_count as u32,
        shadow_caster_index,
        _pad: [0; 2],
        ibl: environment_lighting.params,
        irradiance_sh: [[0.0; 4]; 9],
        ibl_b: environment_lighting.params_b,
        irradiance_sh_b: [[0.0; 4]; 9],
        ground: [0.0; 4],
        ground_lobe: [[0.0; 4]; GROUND_LOBE_VEC4S],
        probe_count: [0.0; 4],
        probe_bounce: [0.0; 4],
        haze: [0.0; 4],
        haze_origin: [0.0; 4],
        haze_sun: [0.0; 4],
        haze_sun_dir: [0.0; 4],
        haze_sky: [[0.0; 4]; HAZE_SKY_VEC4S],
    };
    let mut uniforms = uniforms;
    if let Some(haze) = &environment_lighting.haze {
        (
            uniforms.haze,
            uniforms.haze_origin,
            uniforms.haze_sun,
            uniforms.haze_sun_dir,
        ) = haze_uniforms(haze, camera_transform.position, sun_light);
    }
    let ground = environment_lighting
        .ground_albedo
        .map(|albedo| GroundLighting {
            albedo,
            direct: ground_direct_irradiance(&gpu_lights[..light_count]),
        });
    let lights = Lights {
        uniforms,
        list: gpu_lights,
        shadow_views,
        shadow_cones,
        ground,
        haze: environment_lighting.haze.as_ref().map(|h| h.color),
    };

    let projection = glam::camera::rh::proj::directx::perspective(
        camera.fov_y_degrees.to_radians(),
        aspect,
        camera.near,
        camera.far,
    );
    let view = camera_view(camera_transform.position, camera.target);
    let view_proj = projection * view;

    let sky = match &environment.map {
        None => None,
        Some(map) => {
            // Rotation only: the sky is infinitely far away, so the
            // camera's position must not move it.
            let mut view_rotation = view;
            view_rotation.w_axis = glam::Vec4::W;
            let [intensity, cos, sin, _] = environment_lighting.params;
            let (sun, sun_radiance) = sun_disc(&environment, sun_light);
            Some(SkySettings {
                map: (map.clone(), environment.map_lighting_clamp),
                map_b: environment
                    .map_b
                    .clone()
                    .map(|hash| (hash, environment.map_b_lighting_clamp)),
                params: SkyParams {
                    inv_view_proj: (projection * view_rotation).inverse().to_cols_array_2d(),
                    params: [intensity, cos, sin, 0.0],
                    params_b: environment_lighting.params_b,
                    sun,
                    sun_radiance,
                },
            })
        }
    };

    let particles = extract_particles(world, view)?;
    let probes = extract_probes(world)?;

    Ok(ExtractedScene {
        view_proj,
        camera_pos: camera_transform.position,
        lod_scale: 1.0 / cascade_camera.tan_half_fov_y,
        texts: texts.into_iter().map(|(_, t)| t).collect(),
        lights,
        ibl_source: environment_lighting.source,
        ibl_source_b: environment_lighting.source_b,
        sky,
        particles,
        tonemap: TonemapSettings {
            exposure: camera.exposure,
            operator: camera.tonemap,
            bloom: camera.bloom,
        },
        msaa,
        probes,
    })
}

/// Every `LightProbe` on an entity with a `Transform` (ADR-0054), in entity
/// order, validated: at most `MAX_LIGHT_PROBES`, each with an axis-aligned,
/// unscaled box of finite, positive size, and a blend distance that fits it.
fn extract_probes(world: &hecs::World) -> Result<Vec<ProbeVolume>, RenderError> {
    let mut probes: Vec<_> = world
        .query::<(&Transform, &LightProbe)>()
        .iter()
        .map(|(e, (t, p))| (e, *t, *p))
        .collect();
    probes.sort_by_key(|(e, _, _)| e.to_bits());
    if probes.len() > MAX_LIGHT_PROBES {
        return Err(RenderError::TooManyLightProbes(probes.len()));
    }
    probes
        .iter()
        .map(|(entity, transform, probe)| validate_probe(*entity, transform, probe))
        .collect()
}

fn validate_probe(
    entity: hecs::Entity,
    transform: &Transform,
    probe: &LightProbe,
) -> Result<ProbeVolume, RenderError> {
    let invalid = |reason: String| {
        Err(RenderError::InvalidLightProbe {
            entity: format!("{entity:?}"),
            reason,
        })
    };
    if !transform.position.is_finite() {
        return invalid(format!(
            "its Transform's position must be finite (got {})",
            transform.position
        ));
    }
    if transform.rotation != glam::Quat::IDENTITY {
        return invalid(format!(
            "a probe's box is axis-aligned, so its Transform's rotation must be the identity \
             [0, 0, 0, 1] (got {:?})",
            transform.rotation.to_array()
        ));
    }
    if transform.scale != Vec3::ONE {
        return invalid(format!(
            "`size` sets a probe's box, so its Transform's scale must be [1, 1, 1] (got {:?})",
            transform.scale.to_array()
        ));
    }
    let size = probe.size;
    if !(size.is_finite() && size.min_element() > 0.0) {
        return invalid(format!(
            "size must be three finite, positive extents in meters (got {:?})",
            size.to_array()
        ));
    }
    let blend = probe.blend_distance;
    let most = 0.5 * size;
    if !(blend.is_finite() && blend.cmpge(Vec3::ZERO).all() && blend.cmple(most).all()) {
        return invalid(format!(
            "blend_distance must be three finite distances, each from 0 to half the box's side \
             along its axis ({:?}) (got {:?})",
            most.to_array(),
            blend.to_array()
        ));
    }
    Ok(ProbeVolume {
        center: transform.position,
        half: size * 0.5,
        blend_distance: blend,
        box_projection: probe.box_projection,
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

/// The sky's irradiance over π on an upward-facing plane this frame
/// (ADR-0045, ADR-0054): each map's (or the gradient's) `sky_up`, weighted
/// exactly as the shader weights the two maps' lighting (each map's
/// intensity, and `map_blend` when it's above 0).
fn sky_irradiance(uniforms: &LightingUniforms, sky_up: [f32; 3], sky_up_b: [f32; 3]) -> [f32; 3] {
    let blend = uniforms.ibl_b[3];
    std::array::from_fn(|i| {
        if blend > 0.0 {
            sky_up[i] * uniforms.ibl[0] * (1.0 - blend) + sky_up_b[i] * uniforms.ibl_b[0] * blend
        } else {
            sky_up[i] * uniforms.ibl[0]
        }
    })
}

/// Evaluates every `ParticleEmitter` on an entity with a `Transform`
/// (ADR-0039), in entity order: validates each, checks the scene's summed
/// capacity against `MAX_PARTICLES` (so going over fails on the first
/// frame, whatever the emitters' ages), and lays the live particles out as
/// instances. `view` supplies the billboards' facing.
fn extract_particles(world: &hecs::World, view: Mat4) -> Result<ExtractedParticles, RenderError> {
    let mut emitters: Vec<_> = world
        .query::<(&Transform, &ParticleEmitter)>()
        .iter()
        .map(|(e, (t, p))| (e, t.position, p.clone()))
        .collect();
    emitters.sort_by_key(|(e, _, _)| e.to_bits());
    let mut capacity = 0usize;
    for (entity, _, emitter) in &emitters {
        emitter
            .validate()
            .map_err(|reason| RenderError::InvalidParticleEmitter {
                entity: format!("{entity:?}"),
                reason,
            })?;
        capacity = capacity.saturating_add(emitter.capacity());
    }
    if capacity > MAX_PARTICLES {
        return Err(RenderError::TooManyParticles(capacity));
    }
    let mut extracted = ExtractedParticles {
        right: view.row(0).truncate().extend(0.0).to_array(),
        up: view.row(1).truncate().extend(0.0).to_array(),
        ..ExtractedParticles::default()
    };
    for (_, origin, emitter) in &emitters {
        let start = extracted.instances.len() as u32;
        let textured = if emitter.texture.is_some() { 1.0 } else { 0.0 };
        extracted
            .instances
            .extend(
                emitter
                    .particles(*origin)
                    .into_iter()
                    .map(|p| ParticleInstance {
                        center_size: [p.position.x, p.position.y, p.position.z, p.size],
                        color_textured: [p.color[0], p.color[1], p.color[2], textured],
                    }),
            );
        let end = extracted.instances.len() as u32;
        if end > start {
            extracted
                .batches
                .push((emitter.texture.clone(), start..end));
        }
    }
    Ok(extracted)
}

/// Renders `world` at `width`x`height` and returns the pixels. Builds a
/// fresh, one-shot `RenderContext` every call — the right tradeoff for a
/// single PNG export, but not for a real-time loop (see
/// `render_scene_with_context` / `WindowRenderer` for the persisted-context
/// path a live loop should use instead).
pub fn render_scene(
    world: &hecs::World,
    width: u32,
    height: u32,
    assets_dir: &Path,
    environment: EnvironmentSettings,
) -> Result<image::RgbaImage, RenderError> {
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN)?;
    render_scene_with_context(&mut ctx, world, width, height, assets_dir, environment)
}

/// Like `render_scene`, but reuses an existing `RenderContext` (device,
/// pipelines, mesh/texture caches) instead of building a new one — the path
/// a caller rendering many frames (a live loop, a batch of scenes) should
/// use. Not itself called by `WindowRenderer` — windowed presentation has
/// no CPU pixel readback at all (see `WindowRenderer::render`), which is
/// the actual perf-relevant difference; this fn's `read_back` stall is fine
/// once per `engine render` invocation, not fine per frame.
pub fn render_scene_with_context(
    ctx: &mut RenderContext,
    world: &hecs::World,
    width: u32,
    height: u32,
    assets_dir: &Path,
    environment: EnvironmentSettings,
) -> Result<image::RgbaImage, RenderError> {
    check_size(&ctx.core.device, width, height)?;
    let scene = extract_scene(
        world,
        width,
        height,
        environment,
        &mut ctx.drawable_cache,
        &mut ctx.terrain.geometries,
        Some(assets_dir),
    )?;

    let color_texture = ctx.core.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("weft-color-target"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: COLOR_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let color_view = color_texture.create_view(&wgpu::TextureViewDescriptor::default());

    let mut encoder = ctx
        .core
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("weft-render-encoder"),
        });
    ctx.draw(
        &mut encoder,
        &scene,
        &color_view,
        COLOR_FORMAT,
        width,
        height,
        assets_dir,
    )?;
    read_back(
        &ctx.core.device,
        &ctx.core.queue,
        encoder,
        &color_texture,
        width,
        height,
    )
}

/// `RENDER_INVALID_SIZE` unless each side is from 1 to the device's
/// largest 2D texture: a zero side has no aspect ratio, and a target past
/// the limit can't be created.
pub(crate) fn check_size(
    device: &wgpu::Device,
    width: u32,
    height: u32,
) -> Result<(), RenderError> {
    let max = device.limits().max_texture_dimension_2d;
    if (1..=max).contains(&width) && (1..=max).contains(&height) {
        Ok(())
    } else {
        Err(RenderError::InvalidSize { width, height, max })
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_to_surface(
    ctx: &mut RenderContext,
    world: &hecs::World,
    color_view: &wgpu::TextureView,
    color_format: wgpu::TextureFormat,
    width: u32,
    height: u32,
    assets_dir: &Path,
    environment: EnvironmentSettings,
) -> Result<wgpu::CommandBuffer, RenderError> {
    let scene = extract_scene(
        world,
        width,
        height,
        environment,
        &mut ctx.drawable_cache,
        &mut ctx.terrain.geometries,
        Some(assets_dir),
    )?;
    let mut encoder = ctx
        .core
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("weft-window-render-encoder"),
        });
    ctx.draw(
        &mut encoder,
        &scene,
        color_view,
        color_format,
        width,
        height,
        assets_dir,
    )?;
    Ok(encoder.finish())
}

fn upload_mesh(device: &wgpu::Device, data: &mesh::MeshData) -> MeshBuffers {
    let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("weft-mesh-vertices"),
        contents: bytemuck::cast_slice(&data.vertices),
        usage: wgpu::BufferUsages::VERTEX,
    });
    let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("weft-mesh-indices"),
        contents: bytemuck::cast_slice(&data.indices),
        usage: wgpu::BufferUsages::INDEX,
    });
    let bounds = Aabb::around(data.vertices.iter().map(|v| Vec3::from(v.position)));
    (
        vertex_buffer,
        index_buffer,
        data.indices.len() as u32,
        bounds,
    )
}

fn load_mesh_buffers(
    hash: &str,
    tangent_hash: Option<&str>,
    device: &wgpu::Device,
    store: &engine_assets::AssetStore,
) -> Result<MeshBuffers, RenderError> {
    let bytes = store.get(hash)?;
    let mesh_data = engine_assets::mesh::decode(&bytes)?;
    let tangent_data = match tangent_hash {
        Some(h) => Some(engine_assets::tangent::decode(&store.get(h)?)?),
        None => None,
    };
    let render_mesh = mesh::from_asset(&mesh_data, tangent_data.as_ref())?;
    Ok(upload_mesh(device, &render_mesh))
}

fn upload_skinned_mesh(device: &wgpu::Device, data: &mesh::SkinnedMeshData) -> SkinnedBuffers {
    let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("weft-skinned-mesh-vertices"),
        contents: bytemuck::cast_slice(&data.vertices),
        usage: wgpu::BufferUsages::VERTEX,
    });
    let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("weft-skinned-mesh-indices"),
        contents: bytemuck::cast_slice(&data.indices),
        usage: wgpu::BufferUsages::INDEX,
    });
    let bounds = SkinBounds::new(
        data.vertices
            .iter()
            .map(|v| (v.position, v.joints, v.weights)),
    );
    (
        vertex_buffer,
        index_buffer,
        data.indices.len() as u32,
        Arc::new(bounds),
    )
}

fn load_skinned_mesh_buffers(
    mesh_hash: &str,
    skin_hash: &str,
    tangent_hash: Option<&str>,
    device: &wgpu::Device,
    store: &engine_assets::AssetStore,
) -> Result<SkinnedBuffers, RenderError> {
    let mesh_bytes = store.get(mesh_hash)?;
    let mesh_data = engine_assets::mesh::decode(&mesh_bytes)?;
    let skin_bytes = store.get(skin_hash)?;
    let skin_data = engine_assets::skin::decode(&skin_bytes)?;
    let tangent_data = match tangent_hash {
        Some(h) => Some(engine_assets::tangent::decode(&store.get(h)?)?),
        None => None,
    };
    let skinned_mesh = mesh::from_skinned_asset(&mesh_data, &skin_data, tangent_data.as_ref())?;
    Ok(upload_skinned_mesh(device, &skinned_mesh))
}

/// Every texture slot a material can fill, by content hash — the
/// `texture_cache` key, so two materials share a bind group only when all
/// of their textures match. All `None` bypasses the cache entirely (the
/// shared `white_bind_group`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct MaterialTextures {
    base_color: Option<String>,
    metallic_roughness: Option<String>,
    normal: Option<String>,
    /// ADR-0037.
    emissive: Option<String>,
    /// ADR-0043. May equal `metallic_roughness` (an ORM map), which
    /// `load_texture_bind_group` uploads once for both slots.
    occlusion: Option<String>,
    /// A cutout's `alpha_cutoff` as `f32` bits (ADR-0048), when it has a
    /// base color texture: its mips then keep their alpha coverage at that
    /// cutoff, so the same image under a different cutoff, or not as a
    /// cutout, is a different upload. `None` otherwise.
    coverage_cutoff: Option<u32>,
}

impl MaterialTextures {
    fn is_untextured(&self) -> bool {
        self.base_color.is_none()
            && self.metallic_roughness.is_none()
            && self.normal.is_none()
            && self.emissive.is_none()
            && self.occlusion.is_none()
    }
}

/// Uploads `rgba` with its full mip chain (see `mipmap.rs`). `kind` picks
/// both the texture format and how levels are averaged: base-color
/// textures are sRGB (sampled through an sRGB view, and averaged in linear
/// light), while the metallic-roughness and normal textures hold raw
/// linear data per the glTF spec — sampling those through an sRGB view
/// would silently skew every roughness/metallic value or normal.
///
/// `coverage_cutoff` (ADR-0048) rescales each mip's alpha to keep level 0's
/// coverage at that cutoff (`mipmap::preserve_alpha_coverage`), for a
/// cutout's base color.
fn upload_rgba_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    rgba: &image::RgbaImage,
    kind: mipmap::TextureKind,
    coverage_cutoff: Option<f32>,
) -> wgpu::TextureView {
    let format = match kind {
        mipmap::TextureKind::SrgbColor => wgpu::TextureFormat::Rgba8UnormSrgb,
        mipmap::TextureKind::Linear | mipmap::TextureKind::Normal => {
            wgpu::TextureFormat::Rgba8Unorm
        }
    };
    let mut chain = mipmap::rgba8_chain(rgba, kind);
    if let Some(cutoff) = coverage_cutoff {
        mipmap::preserve_alpha_coverage(&mut chain, cutoff);
    }
    let levels: Vec<(u32, u32, &[u8])> = chain
        .iter()
        .map(|level| (level.width(), level.height(), level.as_raw().as_slice()))
        .collect();
    upload_mip_chain(device, queue, "weft-texture", format, &levels)
}

/// Creates a texture holding every level in `levels` (level 0 first, each
/// tightly packed at 4 bytes per texel) and returns a view of all of them.
fn upload_mip_chain(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    format: wgpu::TextureFormat,
    levels: &[(u32, u32, &[u8])],
) -> wgpu::TextureView {
    let (width, height, _) = levels[0];
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: levels.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (mip_level, &(w, h, bytes)) in levels.iter().enumerate() {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: mip_level as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * w),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
    }
    texture.create_view(&wgpu::TextureViewDescriptor::default())
}

/// Uploads a decoded environment map as an `Rgb9e5Ufloat` texture with a
/// full mip chain — the stored texels are already in that packing, so
/// level 0 goes up as-is. The format is filterable and sampleable in
/// WebGPU core, at 4 bytes a texel.
fn upload_environment_map(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    map: &engine_assets::environment_map::EnvironmentMap,
) -> wgpu::TextureView {
    let chain = mipmap::rgb9e5_chain(&map.texels, map.width, map.height);
    let levels: Vec<(u32, u32, &[u8])> = chain
        .iter()
        .enumerate()
        .map(|(level, texels)| {
            (
                (map.width >> level).max(1),
                (map.height >> level).max(1),
                bytemuck::cast_slice(texels),
            )
        })
        .collect();
    upload_mip_chain(
        device,
        queue,
        "weft-environment-map",
        wgpu::TextureFormat::Rgb9e5Ufloat,
        &levels,
    )
}

/// Uploads the split-sum BRDF LUT (`ibl::brdf_lut`) as `Rg16Float`, which
/// is filterable in WebGPU core. No mips: it's always sampled at LOD 0.
fn upload_brdf_lut(device: &wgpu::Device, queue: &wgpu::Queue) -> wgpu::TextureView {
    let lut = ibl::brdf_lut();
    let size = ibl::BRDF_LUT_SIZE;
    device
        .create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("weft-brdf-lut"),
                size: wgpu::Extent3d {
                    width: size,
                    height: size,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rg16Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            bytemuck::cast_slice(lut),
        )
        .create_view(&wgpu::TextureViewDescriptor::default())
}

/// A 1x1 white view — simultaneously a no-op color tint and a no-op
/// rough/metal multiplier, so it serves as the shared default for every
/// slot in `texture_bind_group_layout`. Uploaded once and retained on
/// `RenderContext` (see its `white_view` field) rather than rebuilt per
/// bind group.
fn upload_white_texture_view(device: &wgpu::Device, queue: &wgpu::Queue) -> wgpu::TextureView {
    let white = image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 255, 255, 255]));
    upload_rgba_texture(device, queue, &white, mipmap::TextureKind::SrgbColor, None)
}

/// A 1x1 flat tangent-space-normal view `(128,128,255)` — decodes to
/// `(0,0,1)`, the "no perturbation" default for the normal-map slot (Phase
/// 3). Linear, not sRGB — its channels are packed directions, not color,
/// same reasoning as the metallic-roughness texture's `load_rgba_view`
/// call below.
fn upload_flat_normal_view(device: &wgpu::Device, queue: &wgpu::Queue) -> wgpu::TextureView {
    let flat = image::RgbaImage::from_pixel(1, 1, image::Rgba([128, 128, 255, 255]));
    upload_rgba_texture(device, queue, &flat, mipmap::TextureKind::Normal, None)
}

fn create_white_texture_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    white_view: &wgpu::TextureView,
    flat_normal_view: &wgpu::TextureView,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("weft-white-texture-bind-group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(white_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(white_view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(flat_normal_view),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(white_view),
            },
            // No occlusion (ADR-0043): white's R channel is 1, and the
            // uniform's effective strength is 0 anyway.
            wgpu::BindGroupEntry {
                binding: 5,
                resource: wgpu::BindingResource::TextureView(white_view),
            },
        ],
    })
}

/// Loads and uploads one imported texture asset by content hash. `kind`
/// selects the color space and mip filtering (see `upload_rgba_texture`).
fn load_rgba_view(
    hash: &str,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    store: &engine_assets::AssetStore,
    kind: mipmap::TextureKind,
    coverage_cutoff: Option<f32>,
) -> Result<wgpu::TextureView, RenderError> {
    let bytes = store.get(hash)?;
    // A PNG or a JPEG, whichever import stored (ADR-0066).
    let rgba = engine_assets::decode_texture(&bytes, hash)?;
    RenderError::check_texture_size(device, "texture", hash, rgba.dimensions())?;
    Ok(upload_rgba_texture(
        device,
        queue,
        &rgba,
        kind,
        coverage_cutoff,
    ))
}

#[allow(clippy::too_many_arguments)]
fn load_texture_bind_group(
    textures: &MaterialTextures,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    store: &engine_assets::AssetStore,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    white_view: &wgpu::TextureView,
    flat_normal_view: &wgpu::TextureView,
) -> Result<wgpu::BindGroup, RenderError> {
    let view = |hash: &Option<String>, kind, fallback: &wgpu::TextureView| match hash {
        Some(hash) => load_rgba_view(hash, device, queue, store, kind, None),
        None => Ok(fallback.clone()),
    };
    // A cutout's base color keeps its alpha coverage down the mip chain
    // (ADR-0048).
    let color_view = match &textures.base_color {
        Some(hash) => load_rgba_view(
            hash,
            device,
            queue,
            store,
            mipmap::TextureKind::SrgbColor,
            textures.coverage_cutoff.map(f32::from_bits),
        )?,
        None => white_view.clone(),
    };
    let mr_view = view(
        &textures.metallic_roughness,
        mipmap::TextureKind::Linear,
        white_view,
    )?;
    let normal_view = view(
        &textures.normal,
        mipmap::TextureKind::Normal,
        flat_normal_view,
    )?;
    // Emissive maps are color, sRGB-encoded like base color (glTF's
    // `emissiveTexture`). White is the no-op multiplier.
    let emissive_view = view(
        &textures.emissive,
        mipmap::TextureKind::SrgbColor,
        white_view,
    )?;
    // Occlusion (ADR-0043): linear, R channel. An ORM/ARM map (Poly Haven,
    // most glTF exporters) is the metallic-roughness texture as well; reuse
    // that view instead of decoding and uploading the same image twice.
    let occlusion_view = match &textures.occlusion {
        Some(hash) if textures.metallic_roughness.as_ref() == Some(hash) => mr_view.clone(),
        hash => view(hash, mipmap::TextureKind::Linear, white_view)?,
    };
    Ok(device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("weft-imported-texture-bind-group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&color_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(&mr_view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(&normal_view),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(&emissive_view),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: wgpu::BindingResource::TextureView(&occlusion_view),
            },
        ],
    }))
}

/// `drawable`'s material bind group (group 1), from `cache` or loaded and
/// cached: the shared white one for an untextured material. Shared by the
/// main pass and the shadow pass's cutouts (ADR-0048).
#[allow(clippy::too_many_arguments)]
fn material_bind_group(
    drawable: &Drawable,
    cache: &mut LruCache<MaterialTextures, wgpu::BindGroup>,
    evicted: &mut bool,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    store: &engine_assets::AssetStore,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    white_view: &wgpu::TextureView,
    flat_normal_view: &wgpu::TextureView,
    white_bind_group: &wgpu::BindGroup,
) -> Result<wgpu::BindGroup, RenderError> {
    let key = MaterialTextures {
        base_color: drawable.texture.clone(),
        metallic_roughness: drawable.metallic_roughness_texture.clone(),
        normal: drawable.normal_texture.clone(),
        emissive: drawable.emissive_texture.clone(),
        occlusion: drawable.occlusion_texture.clone(),
        // An impostor's alpha is a coverage to average, not a cutout's
        // (ADR-0069).
        coverage_cutoff: match (drawable.alpha_mode, &drawable.texture) {
            (AlphaMode::Mask, Some(_)) if drawable.impostor.is_none() => {
                Some(drawable.alpha_cutoff.to_bits())
            }
            _ => None,
        },
    };
    if key.is_untextured() {
        return Ok(white_bind_group.clone());
    }
    if let Some(bind_group) = cache.get(&key) {
        return Ok(bind_group.clone());
    }
    let bind_group = load_texture_bind_group(
        &key,
        device,
        queue,
        store,
        layout,
        sampler,
        white_view,
        flat_normal_view,
    )?;
    // Only pushed when missing, so anything returned was evicted
    // (`RenderContext::prepare_cached`).
    *evicted |= cache.push(key, bind_group.clone()).is_some();
    Ok(bind_group)
}

/// Maps `buffer` after the work that fills it has been submitted, waits,
/// and copies its contents out.
fn map_readback(device: &wgpu::Device, buffer: &wgpu::Buffer) -> Result<Vec<u8>, RenderError> {
    let slice = buffer.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = tx.send(result);
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|e| RenderError::ReadbackFailed(e.to_string()))?;
    rx.recv()
        .map_err(|e| RenderError::ReadbackFailed(e.to_string()))?
        .map_err(|e| RenderError::ReadbackFailed(e.to_string()))?;
    let bytes = slice
        .get_mapped_range()
        .map_err(|e| RenderError::ReadbackFailed(e.to_string()))?
        .to_vec();
    buffer.unmap();
    Ok(bytes)
}

/// Six captured `Rgba16Float` faces of `size`² (ADR-0054) as a cube level
/// in the cube's own texel layout: each face is rendered as a right-handed
/// view (`capture_face_view_proj`), mirrored left to right against it.
fn read_capture(bytes: &[u8], size: u32) -> ibl::CubeLevel<4> {
    let size_us = size as usize;
    let mut texels = Vec::with_capacity(6 * size_us * size_us);
    for face in 0..6 {
        for y in 0..size_us {
            for x in 0..size_us {
                let at = 8 * ((face * size_us + y) * size_us + (size_us - 1 - x));
                texels.push(std::array::from_fn(|c| {
                    let bits = u16::from_le_bytes([bytes[at + 2 * c], bytes[at + 2 * c + 1]]);
                    half::f16::from_bits(bits).to_f32()
                }));
            }
        }
    }
    ibl::CubeLevel { size, texels }
}

fn read_back(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    mut encoder: wgpu::CommandEncoder,
    texture: &wgpu::Texture,
    width: u32,
    height: u32,
) -> Result<image::RgbaImage, RenderError> {
    let unpadded_bytes_per_row = width * 4;
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let padded_bytes_per_row = unpadded_bytes_per_row.div_ceil(align) * align;

    let output_buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("weft-readback-buffer"),
        size: (padded_bytes_per_row * height) as wgpu::BufferAddress,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &output_buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_bytes_per_row),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );

    queue.submit(std::iter::once(encoder.finish()));

    let slice = output_buffer.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = tx.send(result);
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|e| RenderError::ReadbackFailed(e.to_string()))?;
    rx.recv()
        .map_err(|e| RenderError::ReadbackFailed(e.to_string()))?
        .map_err(|e| RenderError::ReadbackFailed(e.to_string()))?;

    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    {
        let view = slice
            .get_mapped_range()
            .map_err(|e| RenderError::ReadbackFailed(e.to_string()))?;
        for row in 0..height {
            let start = (row * padded_bytes_per_row) as usize;
            let end = start + unpadded_bytes_per_row as usize;
            pixels.extend_from_slice(&view[start..end]);
        }
    }
    output_buffer.unmap();

    image::RgbaImage::from_raw(width, height, pixels)
        .ok_or_else(|| RenderError::ReadbackFailed("pixel buffer size mismatch".to_string()))
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::batch::{sphere_in_frustum, world_sphere};
    use crate::components::MeshRef;
    use glam::Vec2;

    /// The frame's haze table (ADR-0071): a fixed color fills it; the sky
    /// is each map's table turned by its rotation and weighted by its
    /// intensity, and the crossfade mixes the two by `map_blend`.
    #[test]
    fn the_haze_table_turns_and_weights_each_maps_sky() {
        // A map's table that is 1 at azimuth 0 in its own frame, 0
        // elsewhere, and another that is 2 everywhere.
        let n = ibl::HAZE_MAP_AZIMUTHS;
        let rows = ibl::HAZE_ELEVATIONS.len();
        let spike: Vec<[f32; 3]> = (0..rows * n)
            .map(|i| if i % n == n / 2 { [1.0; 3] } else { [0.0; 3] })
            .collect();
        let flat = vec![[2.0; 3]; rows * n];
        let mut uniforms: LightingUniforms = bytemuck::Zeroable::zeroed();
        let fixed = haze_sky_table(&HazeColor::Linear([0.1, 0.2, 0.3]), &uniforms, &[], &[]);
        assert!(fixed.iter().all(|e| *e == [0.1, 0.2, 0.3, 0.0]));

        // Turned 90° (counter-clockwise from above): the map's +X is
        // the world's −Z, azimuth −90°, entry 6 of 24.
        let turn = 90f32.to_radians();
        uniforms.ibl = [0.5, turn.cos(), turn.sin(), 5.0];
        let table = haze_sky_table(&HazeColor::Sky, &uniforms, &spike, &flat);
        let lit: Vec<usize> = (0..HAZE_AZIMUTHS).filter(|&k| table[k][0] > 0.25).collect();
        assert_eq!(lit, vec![6], "{:?}", &table[..HAZE_AZIMUTHS]);
        assert!((table[6][0] - 0.5).abs() < 1e-5);

        // Halfway to the flat map at intensity 1.5.
        uniforms.ibl_b = [1.5, 1.0, 0.0, 0.5];
        let table = haze_sky_table(&HazeColor::Sky, &uniforms, &spike, &flat);
        assert!((table[6][0] - (0.25 + 1.5)).abs() < 1e-5);
        assert!((table[0][0] - 1.5).abs() < 1e-5);
    }

    /// `extract_scene` into a cache of its own.
    fn extract_scene(
        world: &hecs::World,
        width: u32,
        height: u32,
        environment: EnvironmentSettings,
    ) -> Result<ExtractedScene, RenderError> {
        super::extract_scene(
            world,
            width,
            height,
            environment,
            &mut DrawableCache::default(),
            &mut TerrainGeometries::default(),
            None,
        )
    }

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

    fn textures(
        mr: Option<&str>,
        normal: Option<&str>,
        emissive: Option<&str>,
    ) -> MaterialTextures {
        MaterialTextures {
            base_color: Some("base-color-hash".to_string()),
            metallic_roughness: mr.map(str::to_string),
            normal: normal.map(str::to_string),
            emissive: emissive.map(str::to_string),
            occlusion: None,
            coverage_cutoff: None,
        }
    }

    /// Materials sharing a base-color hash but differing in any other
    /// texture must key distinctly in `texture_cache` — otherwise the
    /// second material's draw would silently reuse the first's bind group
    /// and render with the wrong metallic-roughness, normal, or emissive
    /// map (Phase 2 / ADR-0019, ADR-0037).
    #[test]
    fn texture_cache_key_distinguishes_every_texture_slot() {
        assert_ne!(
            textures(Some("mr-a"), None, None),
            textures(Some("mr-b"), None, None)
        );
        assert_ne!(
            textures(None, Some("normal-a"), None),
            textures(None, Some("normal-b"), None)
        );
        assert_ne!(
            textures(None, None, Some("emissive-a")),
            textures(None, None, Some("emissive-b"))
        );
        assert_ne!(
            textures(None, None, None),
            textures(None, None, Some("emissive-a"))
        );
        // ADR-0043: an ARM map used for roughness alone and the same map
        // used for occlusion too are different bind groups.
        assert_ne!(
            textures(Some("arm"), None, None),
            MaterialTextures {
                occlusion: Some("arm".to_string()),
                ..textures(Some("arm"), None, None)
            }
        );
        // ADR-0048: a cutout's base color has coverage-preserving mips, so
        // the same image as a cutout, or under another cutoff, is another
        // upload.
        let cutout = |cutoff: f32| MaterialTextures {
            coverage_cutoff: Some(cutoff.to_bits()),
            ..textures(None, None, None)
        };
        assert_ne!(textures(None, None, None), cutout(0.5));
        assert_ne!(cutout(0.5), cutout(0.25));
        assert_eq!(cutout(0.5), cutout(0.5));
    }

    /// Identical texture sets must key identically so the cache hits, and
    /// only the all-`None` set counts as untextured.
    #[test]
    fn texture_cache_key_matches_when_every_hash_matches() {
        assert_eq!(textures(None, None, None), textures(None, None, None));
        assert!(!textures(None, None, None).is_untextured());
        let emissive_only = MaterialTextures {
            base_color: None,
            metallic_roughness: None,
            normal: None,
            emissive: Some("emissive-a".to_string()),
            occlusion: None,
            coverage_cutoff: None,
        };
        assert!(!emissive_only.is_untextured());
        assert!(!MaterialTextures {
            emissive: None,
            occlusion: Some("ao".to_string()),
            ..emissive_only.clone()
        }
        .is_untextured());
        assert!(MaterialTextures {
            emissive: None,
            ..emissive_only
        }
        .is_untextured());
    }

    fn camera_at(position: Vec3) -> (Transform, Camera) {
        (
            Transform::from_position(position),
            Camera {
                target: Vec3::ZERO,
                fov_y_degrees: 45.0,
                near: 0.1,
                far: 100.0,
                exposure: 0.0,
                tonemap: Tonemap::default(),
                msaa: crate::components::DEFAULT_MSAA,
                bloom: 0.0,
                shadow_distance: crate::components::DEFAULT_SHADOW_DISTANCE,
            },
        )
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
            (ctx.shadow_passes_drawn, ctx.last_stats().shadow.views)
        };
        let (drawn, views) = frame(&world);
        assert_eq!((drawn, views), (10, 10), "four cascades and six faces");
        assert_eq!(frame(&world).0, 0, "nothing changed");
        world.get::<&mut Transform>(mover).unwrap().position.y += 0.25;
        let drawn = frame(&world).0;
        assert!((1..10).contains(&drawn), "{drawn} redrawn");
        assert_eq!(frame(&world).0, 0, "nothing changed again");
    }

    /// The disc (ADR-0042) points back along the light, is `sun_disc_size`
    /// across, and spreads the light's `color × intensity` over its solid
    /// angle, so it delivers the light's own irradiance. No caster, a zero
    /// direction or a zero size draws none.
    /// The ground's direct share (ADR-0045) is what the directional lights
    /// give an upward-facing plane: `color × intensity × cos / π`, the
    /// direction normalized first. A light from below and a point light
    /// give nothing.
    #[test]
    fn the_ground_is_lit_by_the_directional_lights() {
        let light = |pos_or_dir: [f32; 4], color: [f32; 3], intensity: f32| GpuLight {
            pos_or_dir,
            color_intensity: [color[0], color[1], color[2], intensity],
            range: [0.0; 4],
            spot_dir: [0.0; 4],
        };
        let pi = std::f32::consts::PI;
        let straight_down = light([0.0, -2.0, 0.0, 0.0], [1.0, 0.5, 0.25], pi);
        assert_eq!(ground_direct_irradiance(&[straight_down]), [1.0, 0.5, 0.25]);
        let lights = [
            light([0.0, -1.0, 1.0, 0.0], [1.0; 3], pi),
            light([0.0, 1.0, 0.0, 0.0], [1.0; 3], 100.0),
            light([0.0, 5.0, 0.0, 1.0], [1.0; 3], 100.0),
            light([0.0; 4], [1.0; 3], 100.0),
        ];
        let [r, ..] = ground_direct_irradiance(&lights);
        assert!((r - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6, "{r}");
    }

    /// The ground's radiance is its albedo times direct plus sky light,
    /// the sky's share weighted like the shader weights the two maps.
    #[test]
    fn the_ground_follows_the_crossfade() {
        let ground = GroundLighting {
            albedo: [0.5, 0.25, 1.0],
            direct: [1.0, 1.0, 0.0],
        };
        let mut uniforms: LightingUniforms = bytemuck::Zeroable::zeroed();
        uniforms.ibl = [2.0, 1.0, 0.0, 5.0];
        uniforms.ibl_b = [4.0, 1.0, 0.0, 0.0];
        let (sky, sky_b) = ([1.0; 3], [0.5; 3]);
        // Blend 0: map only, at its intensity (2).
        assert_eq!(
            ground_radiance(&ground, &uniforms, sky, sky_b),
            [1.5, 0.75, 2.0]
        );
        // Blend 0.5: 0.5 × 2 × 1 + 0.5 × 4 × 0.5 = 2.
        uniforms.ibl_b[3] = 0.5;
        assert_eq!(
            ground_radiance(&ground, &uniforms, sky, sky_b),
            [1.5, 0.75, 2.0]
        );
        // Blend 1, map_b at intensity 0: only the direct light is left.
        uniforms.ibl_b = [0.0, 1.0, 0.0, 1.0];
        assert_eq!(
            ground_radiance(&ground, &uniforms, sky, sky_b),
            [0.5, 0.25, 0.0]
        );
    }

    #[test]
    fn the_sun_disc_carries_the_lights_irradiance() {
        let environment = EnvironmentSettings {
            sun_disc_size: 2.0,
            sun_disc_intensity: 0.5,
            ..EnvironmentSettings::default()
        };
        let light = Some((Vec3::new(0.0, -2.0, 0.0), [3.0, 1.5, 0.3]));
        let (sun, radiance) = sun_disc(&environment, light);
        assert_eq!(&sun[..3], &[0.0, 1.0, 0.0]);
        assert!((sun[3] - 1f32.to_radians()).abs() < 1e-7);
        let solid_angle = 2.0 * std::f64::consts::PI * (1.0 - 1f64.to_radians().cos());
        for (c, e) in radiance[..3].iter().zip([3.0, 1.5, 0.3]) {
            let expected = 0.5 * e / solid_angle;
            assert!(
                (f64::from(*c) - expected).abs() / expected < 1e-4,
                "{c} vs {expected}"
            );
        }
        let none = ([0.0; 4], [0.0; 4]);
        assert_eq!(sun_disc(&environment, None), none);
        assert_eq!(sun_disc(&environment, Some((Vec3::ZERO, [1.0; 3]))), none);
        let off = EnvironmentSettings {
            sun_disc_size: 0.0,
            ..environment
        };
        assert_eq!(sun_disc(&off, light), none);
    }

    /// The sky is infinitely far away: moving the camera without turning it
    /// must leave the sky's ray reconstruction untouched.
    #[test]
    fn sky_ignores_camera_translation() {
        let environment = EnvironmentSettings {
            map: Some("hash".to_string()),
            ..EnvironmentSettings::default()
        };
        let sky_from = |position: Vec3| {
            let mut world = hecs::World::new();
            let (transform, mut camera) = camera_at(position);
            camera.target = position + Vec3::new(0.3, 0.1, -1.0);
            world.spawn((transform, camera));
            extract_scene(&world, 16, 16, environment.clone())
                .unwrap()
                .sky
                .unwrap()
                .params
                .inv_view_proj
        };
        let a = sky_from(Vec3::ZERO);
        let b = sky_from(Vec3::new(50.0, -3.0, 20.0));
        for (col_a, col_b) in a.iter().zip(b.iter()) {
            for (x, y) in col_a.iter().zip(col_b) {
                assert!((x - y).abs() < 1e-4, "{a:?} vs {b:?}");
            }
        }
    }

    #[test]
    fn a_non_finite_map_rotation_is_invalid() {
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(0.0, 0.0, 5.0)));
        let environment = EnvironmentSettings {
            map: Some("hash".to_string()),
            map_rotation: f32::NAN,
            ..EnvironmentSettings::default()
        };
        assert!(matches!(
            extract_scene(&world, 16, 16, environment),
            Err(RenderError::InvalidEnvironment(_))
        ));
    }

    /// A scene with zero `Light` entities must keep rendering under the
    /// exact pre-Phase-4 hardcoded look, not go dark — see `extract_scene`'s
    /// own doc comment.
    #[test]
    fn bloom_chain_stops_with_a_4_to_7_texel_short_side() {
        for (w, h, levels) in [
            (256, 256, 6),
            (1280, 720, 7),
            (1920, 1080, 8),
            (4096, 4096, MAX_BLOOM_LEVELS),
            (64, 64, 4),
            (257, 131, 5),
        ] {
            assert_eq!(bloom_level_count(w, h), levels, "{w}x{h}");
            let (lw, lh) = bloom_level_size(w, h, levels - 1);
            if levels < MAX_BLOOM_LEVELS {
                assert!(
                    (4..8).contains(&lw.min(lh)),
                    "{w}x{h}: last level {lw}x{lh}"
                );
            }
        }
    }

    #[test]
    fn bloom_chain_is_never_empty_or_zero_sized() {
        for (w, h) in [(1, 1), (2, 1), (1, 2), (3, 2), (7, 7), (1, 300), (300, 1)] {
            assert_eq!(bloom_level_count(w, h), 1, "{w}x{h}");
            let (lw, lh) = bloom_level_size(w, h, 0);
            assert!(lw >= 1 && lh >= 1, "{w}x{h}: {lw}x{lh}");
        }
    }

    #[test]
    fn msaa_must_be_a_power_of_two_from_1_to_16() {
        for ok in [1, 2, 4, 8, 16] {
            assert_eq!(validate_msaa(ok).unwrap(), ok);
        }
        for bad in [0, 3, 5, 6, 12, 32, u32::MAX] {
            let err = validate_msaa(bad).unwrap_err();
            assert_eq!(err.code(), "RENDER_INVALID_MSAA", "msaa = {bad}");
        }
    }

    #[test]
    fn an_msaa_count_the_adapter_lacks_is_unsupported_never_a_fallback() {
        // lavapipe's set for Rgba16Float + Depth32Float.
        let supported = [1, 4, 8];
        assert!(check_msaa_supported(4, &supported).is_ok());
        assert!(check_msaa_supported(8, &supported).is_ok());
        match check_msaa_supported(2, &supported).unwrap_err() {
            RenderError::MsaaUnsupported {
                requested,
                supported: listed,
            } => {
                assert_eq!(requested, 2);
                assert_eq!(listed, supported);
            }
            other => panic!("expected MsaaUnsupported, got {other:?}"),
        }
    }

    #[test]
    fn an_invalid_camera_msaa_fails_extraction() {
        let mut world = hecs::World::new();
        let (transform, mut camera) = camera_at(Vec3::new(0.0, 0.0, 5.0));
        camera.msaa = 3;
        world.spawn((transform, camera));
        let err = extract_scene(&world, 8, 8, EnvironmentSettings::default())
            .err()
            .unwrap();
        assert_eq!(err.code(), "RENDER_INVALID_MSAA");
    }

    #[test]
    fn zero_light_scene_falls_back_to_the_pre_phase_4_hardcoded_light() {
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(0.0, 0.0, 5.0)));

        let lights = extract_scene(&world, 16, 16, EnvironmentSettings::default())
            .unwrap()
            .lights;
        assert_eq!(lights.uniforms.count, 1);
        assert_eq!(lights.list.len(), 1);
        let light = lights.list[0];
        assert_eq!(
            light.pos_or_dir,
            [LIGHT_DIR.x, LIGHT_DIR.y, LIGHT_DIR.z, 0.0]
        );
        assert_eq!(light.color_intensity, [1.0, 1.0, 1.0, 0.85]);
    }

    /// More than `MAX_LIGHTS` `Light` entities in one scene is a structured
    /// error, not silent truncation or a panic.
    #[test]
    fn more_than_max_lights_is_a_structured_error() {
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(0.0, 0.0, 5.0)));
        for _ in 0..(MAX_LIGHTS + 1) {
            world.spawn((
                Transform::default(),
                Light {
                    kind: LightKind::Point { range: 5.0 },
                    color: [1.0, 1.0, 1.0],
                    intensity: 1.0,
                    casts_shadow: false,
                },
            ));
        }

        let err = match extract_scene(&world, 16, 16, EnvironmentSettings::default()) {
            Err(e) => e,
            Ok(_) => panic!("expected RenderError::TooManyLights"),
        };
        assert_eq!(err.code(), "RENDER_TOO_MANY_LIGHTS");
    }

    fn point_light(intensity: f32, casts_shadow: bool) -> Light {
        Light {
            kind: LightKind::Point { range: 5.0 },
            color: [1.0, 1.0, 1.0],
            intensity,
            casts_shadow,
        }
    }

    /// Exactly `MAX_LIGHTS` lights is allowed — the cap is the last valid
    /// count, not one past it — and every one reaches the GPU list.
    #[test]
    fn exactly_max_lights_is_accepted() {
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(0.0, 0.0, 5.0)));
        for i in 0..MAX_LIGHTS {
            world.spawn((Transform::default(), point_light(i as f32, false)));
        }

        let lights = extract_scene(&world, 16, 16, EnvironmentSettings::default())
            .unwrap()
            .lights;
        assert_eq!(lights.uniforms.count as usize, MAX_LIGHTS);
        assert_eq!(lights.list.len(), MAX_LIGHTS);
        assert_eq!(
            lights.list[MAX_LIGHTS - 1].color_intensity[3],
            (MAX_LIGHTS - 1) as f32
        );
    }

    fn spot(direction: Vec3, inner: f32, outer: f32) -> Light {
        Light {
            kind: LightKind::Spot {
                direction,
                range: 10.0,
                inner_cone_degrees: inner,
                outer_cone_degrees: outer,
            },
            color: [1.0, 0.5, 0.25],
            intensity: 7.0,
            casts_shadow: false,
        }
    }

    /// A spot light (ADR-0050) reaches the GPU list tagged 2, at its
    /// position, with its unit direction and glTF's precomputed cone.
    #[test]
    fn a_spot_light_is_packed_with_its_position_direction_and_cone() {
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(0.0, 0.0, 5.0)));
        world.spawn((
            Transform::from_position(Vec3::new(1.0, 3.0, -2.0)),
            spot(Vec3::new(0.0, -2.0, 0.0), 20.0, 30.0),
        ));
        let lights = extract_scene(&world, 16, 16, EnvironmentSettings::default())
            .unwrap()
            .lights;
        let light = lights.list[0];
        assert_eq!(light.pos_or_dir, [1.0, 3.0, -2.0, LIGHT_SPOT]);
        assert_eq!(light.color_intensity, [1.0, 0.5, 0.25, 7.0]);
        assert_eq!(light.spot_dir, [0.0, -1.0, 0.0, 0.0]);
        let [scale, offset] = spot_cone(20.0, 30.0);
        assert_eq!(light.range, [10.0, scale, offset, 0.0]);
        // Spots are local, like points: no share of the ground's light.
        assert_eq!(ground_direct_irradiance(&lights.list), [0.0; 3]);
    }

    /// The cone is 1 on the inner cone and 0 on the outer, as the shader
    /// evaluates `clamp(cos θ · scale + offset, 0, 1)`; equal angles stay
    /// finite.
    #[test]
    fn the_spot_cone_ramps_from_the_outer_to_the_inner_angle() {
        let ramp = |inner: f32, outer: f32, angle: f32| {
            let [scale, offset] = spot_cone(inner, outer);
            (angle.to_radians().cos() * scale + offset).clamp(0.0, 1.0)
        };
        assert!((ramp(20.0, 30.0, 20.0) - 1.0).abs() < 1e-4);
        assert!(ramp(20.0, 30.0, 30.0).abs() < 1e-4);
        assert!(ramp(20.0, 30.0, 35.0) == 0.0);
        assert!(ramp(20.0, 30.0, 0.0) == 1.0);
        let middle = ramp(20.0, 30.0, 25.0);
        assert!(middle > 0.3 && middle < 0.7, "{middle}");
        let [scale, offset] = spot_cone(30.0, 30.0);
        assert!(scale.is_finite() && offset.is_finite());
        assert_eq!(ramp(30.0, 30.0, 29.0), 1.0);
        assert_eq!(ramp(30.0, 30.0, 31.0), 0.0);
    }

    /// A light's direction is in its entity's frame (ADR-0050): a rotated
    /// spot or directional light is turned, an unrotated one is untouched.
    #[test]
    fn light_directions_turn_with_the_entitys_rotation() {
        let quarter_turn_about_x = Transform {
            rotation: glam::Quat::from_rotation_x(std::f32::consts::FRAC_PI_2),
            ..Transform::default()
        };
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(0.0, 0.0, 5.0)));
        world.spawn((
            quarter_turn_about_x,
            spot(Vec3::new(0.0, 0.0, 1.0), 0.0, 45.0),
        ));
        world.spawn((
            quarter_turn_about_x,
            Light {
                kind: LightKind::Directional {
                    direction: Vec3::new(0.0, 0.0, 1.0),
                },
                ..point_light(1.0, false)
            },
        ));
        world.spawn((
            Transform::default(),
            spot(Vec3::new(0.3, -0.7, 0.2), 0.0, 45.0),
        ));
        let lights = extract_scene(&world, 16, 16, EnvironmentSettings::default())
            .unwrap()
            .lights;
        let close = |a: &[f32], b: [f32; 3]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-6);
        assert!(close(&lights.list[0].spot_dir[..3], [0.0, -1.0, 0.0]));
        assert!(close(&lights.list[1].pos_or_dir[..3], [0.0, -1.0, 0.0]));
        let unrotated = Vec3::new(0.3, -0.7, 0.2).normalize();
        assert_eq!(lights.list[2].spot_dir[..3], unrotated.to_array());
    }

    /// Bad light values are `RENDER_INVALID_LIGHT`, naming the entity and
    /// the field.
    #[test]
    fn invalid_light_values_are_structured_errors() {
        let down = Vec3::NEG_Y;
        let cases: Vec<(Light, &str)> = vec![
            (spot(down, 0.0, 0.0), "outer_cone_degrees"),
            (spot(down, 0.0, 91.0), "outer_cone_degrees"),
            (spot(down, 0.0, f32::NAN), "outer_cone_degrees"),
            (spot(down, 31.0, 30.0), "inner_cone_degrees"),
            (spot(down, -1.0, 30.0), "inner_cone_degrees"),
            (spot(Vec3::ZERO, 0.0, 30.0), "direction"),
            (
                spot(Vec3::new(0.0, f32::INFINITY, 0.0), 0.0, 30.0),
                "direction",
            ),
            (
                Light {
                    kind: LightKind::Spot {
                        direction: down,
                        range: 0.0,
                        inner_cone_degrees: 0.0,
                        outer_cone_degrees: 30.0,
                    },
                    ..spot(down, 0.0, 30.0)
                },
                "range",
            ),
            (
                Light {
                    intensity: -1.0,
                    ..spot(down, 0.0, 30.0)
                },
                "intensity",
            ),
            (
                Light {
                    color: [1.0, f32::NAN, 1.0],
                    ..point_light(1.0, false)
                },
                "color",
            ),
            (
                Light {
                    kind: LightKind::Point { range: -2.0 },
                    ..point_light(1.0, false)
                },
                "range",
            ),
            (
                Light {
                    kind: LightKind::Directional {
                        direction: Vec3::ZERO,
                    },
                    ..point_light(1.0, false)
                },
                "direction",
            ),
        ];
        for (light, field) in cases {
            let mut world = hecs::World::new();
            world.spawn(camera_at(Vec3::new(0.0, 0.0, 5.0)));
            world.spawn((Transform::default(), light));
            let err = match extract_scene(&world, 16, 16, EnvironmentSettings::default()) {
                Err(e) => e,
                Ok(_) => panic!("{light:?} should be invalid"),
            };
            assert_eq!(err.code(), "RENDER_INVALID_LIGHT", "{light:?}");
            assert!(err.to_string().contains(field), "{light:?}: {err}");
        }
        // The edges of the valid range are fine: a hard-edged spot, and a
        // full hemisphere.
        for light in [spot(down, 30.0, 30.0), spot(down, 0.0, 90.0)] {
            let mut world = hecs::World::new();
            world.spawn(camera_at(Vec3::new(0.0, 0.0, 5.0)));
            world.spawn((Transform::default(), light));
            assert!(extract_scene(&world, 16, 16, EnvironmentSettings::default()).is_ok());
        }
    }

    /// The light list's fixed allocation must fit the storage-binding limit
    /// of the weakest adapters wgpu supports, not just the default limits.
    #[test]
    fn light_list_capacity_fits_downlevel_storage_binding_limit() {
        let bytes = (MAX_LIGHTS * std::mem::size_of::<GpuLight>()) as u64;
        assert_eq!(std::mem::size_of::<GpuLight>(), 64);
        assert!(bytes <= wgpu::Limits::downlevel_defaults().max_storage_buffer_binding_size);
    }

    /// The shadow caster is still found by its position in the list when
    /// it sits past the old 4-light cap.
    #[test]
    fn a_shadow_caster_past_the_old_four_light_cap_keeps_its_index() {
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(0.0, 0.0, 5.0)));
        for _ in 0..6 {
            world.spawn((Transform::default(), point_light(1.0, false)));
        }
        world.spawn((Transform::default(), directional_light(true)));

        let lights = extract_scene(&world, 16, 16, EnvironmentSettings::default())
            .unwrap()
            .lights;
        assert_eq!(lights.list.len(), 7);
        assert_eq!(lights.uniforms.shadow_caster_index, 6);
        assert_eq!(lights.list[6].pos_or_dir[3], 0.0);
    }

    /// Lights must be collected in deterministic entity-id order (per
    /// ADR-0002), matching cameras/drawables/texts' existing convention —
    /// not hecs' unspecified query iteration order.
    #[test]
    fn lights_are_collected_in_deterministic_entity_order() {
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(0.0, 0.0, 5.0)));
        world.spawn((
            Transform::default(),
            Light {
                kind: LightKind::Point { range: 1.0 },
                color: [1.0, 0.0, 0.0],
                intensity: 1.0,
                casts_shadow: false,
            },
        ));
        world.spawn((
            Transform::default(),
            Light {
                kind: LightKind::Point { range: 2.0 },
                color: [0.0, 1.0, 0.0],
                intensity: 2.0,
                casts_shadow: false,
            },
        ));

        let lights = extract_scene(&world, 16, 16, EnvironmentSettings::default())
            .unwrap()
            .lights;
        assert_eq!(lights.uniforms.count, 2);
        assert_eq!(lights.list[0].color_intensity, [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(lights.list[1].color_intensity, [0.0, 1.0, 0.0, 2.0]);
    }

    fn directional_light(casts_shadow: bool) -> Light {
        Light {
            kind: LightKind::Directional {
                direction: Vec3::new(-0.2, -1.0, -0.1),
            },
            color: [1.0, 1.0, 1.0],
            intensity: 1.0,
            casts_shadow,
        }
    }

    /// More than one directional `casts_shadow: true` `Light` in one scene
    /// is a structured error, not "last one wins" or a silent pick.
    #[test]
    fn more_than_one_shadow_caster_is_a_structured_error() {
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(0.0, 0.0, 5.0)));
        world.spawn((Transform::default(), directional_light(true)));
        world.spawn((Transform::default(), directional_light(true)));

        let err = match extract_scene(&world, 16, 16, EnvironmentSettings::default()) {
            Err(e) => e,
            Ok(_) => panic!("expected RenderError::MultipleShadowCasters"),
        };
        assert_eq!(err.code(), "RENDER_MULTIPLE_SHADOW_CASTERS");
    }

    /// Local shadow casters (ADR-0051): a spot no wider than
    /// `MAX_SINGLE_VIEW_CONE_DEGREES` takes one view (mask 0), a wider one
    /// the cube faces its cone reaches, a point light all six. Each light's
    /// slot is its first view plus 1, in light order, and none of them is
    /// the sun's shadow caster.
    #[test]
    fn local_casters_get_their_views_and_slots_in_light_order() {
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(0.0, 0.0, 5.0)));
        let caster = |light: Light| Light {
            casts_shadow: true,
            ..light
        };
        world.spawn((Transform::default(), caster(spot(Vec3::NEG_Y, 0.0, 60.0))));
        world.spawn((Transform::default(), caster(spot(Vec3::NEG_Y, 50.0, 80.0))));
        world.spawn((Transform::default(), point_light(1.0, false)));
        world.spawn((Transform::default(), caster(point_light(1.0, false))));
        let lights = extract_scene(&world, 16, 16, EnvironmentSettings::default())
            .unwrap()
            .lights;
        assert_eq!(lights.uniforms.shadow_caster_index, -1);
        let slots: Vec<[f32; 2]> = lights
            .list
            .iter()
            .map(|l| [l.range[3], l.spot_dir[3]])
            .collect();
        // +X, -X, -Y, +Z, -Z: everything but +Y, which an 80-degree cone
        // straight down never reaches.
        let down_wide = 0b11_1011;
        assert_eq!(
            slots,
            [[1.0, 0.0], [2.0, down_wide as f32], [0.0, 0.0], [7.0, 63.0]]
        );
        assert_eq!(lights.shadow_views.len(), 1 + 5 + 6);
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

    /// The scene's local casters may take `MAX_LOCAL_SHADOW_VIEWS` views
    /// and no more (ADR-0051): over it is a structured error listing every
    /// local caster and its views, never a dropped shadow.
    #[test]
    fn the_local_shadow_budget_is_a_structured_error() {
        let scene = |points: usize, spots: usize| {
            let mut world = hecs::World::new();
            world.spawn(camera_at(Vec3::new(0.0, 0.0, 5.0)));
            world.spawn((Transform::default(), directional_light(true)));
            for _ in 0..points {
                world.spawn((Transform::default(), point_light(1.0, true)));
            }
            for _ in 0..spots {
                world.spawn((
                    Transform::default(),
                    Light {
                        casts_shadow: true,
                        ..spot(Vec3::NEG_Y, 0.0, 30.0)
                    },
                ));
            }
            extract_scene(&world, 16, 16, EnvironmentSettings::default())
        };
        let lights = scene(5, 2).unwrap().lights;
        assert_eq!(lights.shadow_views.len(), MAX_LOCAL_SHADOW_VIEWS);
        // The sun is still the one directional caster.
        assert_eq!(lights.uniforms.shadow_caster_index, 0);
        let err = match scene(5, 3) {
            Err(e) => e,
            Ok(_) => panic!("expected RENDER_SHADOW_BUDGET_EXCEEDED"),
        };
        assert_eq!(err.code(), "RENDER_SHADOW_BUDGET_EXCEEDED");
        match err {
            RenderError::ShadowBudgetExceeded { views, casters } => {
                assert_eq!(views, 33);
                let kinds: Vec<_> = casters.iter().map(|(_, k, v)| (*k, *v)).collect();
                assert_eq!(kinds[..5], [("point", 6); 5]);
                assert_eq!(kinds[5..], [("spot", 1); 3]);
            }
            other => panic!("{other:?}"),
        }
    }

    /// Culling (ADR-0051): a sphere inside, straddling, or just past a
    /// frustum's edge, against the planes of a perspective view.
    #[test]
    fn spheres_are_culled_only_when_wholly_outside_a_frustum() {
        let proj = glam::camera::rh::proj::directx::perspective(90f32.to_radians(), 1.0, 0.1, 10.0);
        let view = glam::camera::rh::view::look_at_mat4(Vec3::ZERO, Vec3::NEG_Z, Vec3::Y);
        let planes = frustum_planes(proj * view);
        let inside = |c: Vec3, r: f32| sphere_in_frustum(&planes, (c, r));
        assert!(inside(Vec3::new(0.0, 0.0, -5.0), 0.1));
        assert!(inside(Vec3::new(5.5, 0.0, -5.0), 1.0)); // straddles x = -z
        assert!(!inside(Vec3::new(7.0, 0.0, -5.0), 1.0));
        assert!(!inside(Vec3::new(0.0, 0.0, 1.0), 0.5)); // behind
        assert!(!inside(Vec3::new(0.0, 0.0, -11.0), 0.5)); // past far
        assert!(inside(Vec3::new(0.0, 0.0, -10.3), 0.5));
        // A mesh's sphere follows its model matrix, scaled by its largest axis.
        let sphere = Aabb::around([Vec3::splat(-0.5), Vec3::splat(0.5)].into_iter())
            .unwrap()
            .sphere();
        assert_eq!(sphere, (Vec3::ZERO, 0.75f32.sqrt()));
        let model = Mat4::from_scale_rotation_translation(
            Vec3::new(1.0, 4.0, 1.0),
            glam::Quat::IDENTITY,
            Vec3::new(2.0, 0.0, 0.0),
        );
        assert_eq!(
            world_sphere(model, sphere),
            (Vec3::new(2.0, 0.0, 0.0), 0.75f32.sqrt() * 4.0)
        );

        // A spot's cone (straight down, 30 degrees): inside, straddling its
        // edge, wholly outside it, and around its apex.
        let cone = SpotCone {
            apex: Vec3::new(0.0, 3.0, 0.0),
            axis: Vec3::NEG_Y,
            outer: 30f32.to_radians(),
        };
        assert!(cone.reaches((Vec3::ZERO, 0.1)));
        assert!(cone.reaches((Vec3::new(1.9, 0.0, 0.0), 0.3))); // edge at x = 1.73
        assert!(!cone.reaches((Vec3::new(2.5, 0.0, 0.0), 0.3)));
        assert!(!cone.reaches((Vec3::new(0.0, 4.0, 0.0), 0.5))); // behind
        assert!(cone.reaches((Vec3::new(0.3, 3.2, 0.0), 0.5))); // holds the apex
    }

    /// A scene with no `casts_shadow: true` light (including the zero-light
    /// fallback case) must leave `shadow_caster_index` at the "none" sentinel,
    /// so the shader's shadow branch never runs.
    #[test]
    fn zero_shadow_casters_leaves_shadow_caster_index_at_minus_one() {
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(0.0, 0.0, 5.0)));
        world.spawn((Transform::default(), directional_light(false)));

        let lights = extract_scene(&world, 16, 16, EnvironmentSettings::default())
            .unwrap()
            .lights;
        assert_eq!(lights.uniforms.shadow_caster_index, -1);
    }

    fn probe(size: Vec3, blend: Vec3) -> LightProbe {
        LightProbe {
            size,
            blend_distance: blend,
            box_projection: true,
        }
    }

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
    fn read_capture_mirrors_each_row() {
        let size = 4u32;
        let mut bytes = vec![0u8; (6 * size * size * 8) as usize];
        // Face 1, row 2, pixel column 0: red 1.0.
        let at = 8 * ((size * size) + 2 * size) as usize;
        bytes[at..at + 2].copy_from_slice(&half::f16::from_f32(1.0).to_bits().to_le_bytes());
        let cube = read_capture(&bytes, size);
        let texel = (size * size + 2 * size + size - 1) as usize;
        assert_eq!(cube.texels[texel], [1.0, 0.0, 0.0, 0.0]);
        assert_eq!(cube.texels.iter().filter(|t| t[0] != 0.0).count(), 1);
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

    #[test]
    fn invalid_light_probes_are_structured_errors() {
        let ok = probe(Vec3::splat(2.0), Vec3::splat(0.5));
        let turned = Transform {
            rotation: glam::Quat::from_rotation_y(0.5),
            ..Transform::default()
        };
        let scaled = Transform {
            scale: Vec3::splat(2.0),
            ..Transform::default()
        };
        let cases = [
            (
                Transform::default(),
                probe(Vec3::new(2.0, 0.0, 2.0), Vec3::ZERO),
                "size",
            ),
            (
                Transform::default(),
                probe(Vec3::new(2.0, -1.0, 2.0), Vec3::ZERO),
                "size",
            ),
            (
                Transform::default(),
                probe(Vec3::new(f32::NAN, 1.0, 1.0), Vec3::ZERO),
                "size",
            ),
            (
                Transform::default(),
                probe(Vec3::splat(2.0), Vec3::new(0.0, -0.1, 0.0)),
                "blend_distance",
            ),
            (
                Transform::default(),
                probe(Vec3::splat(2.0), Vec3::new(0.0, 0.0, 1.5)),
                "blend_distance",
            ),
            (
                Transform::default(),
                probe(Vec3::splat(2.0), Vec3::splat(f32::INFINITY)),
                "blend_distance",
            ),
            (turned, ok, "rotation"),
            (scaled, ok, "scale"),
            (
                Transform::from_position(Vec3::new(f32::NAN, 0.0, 0.0)),
                ok,
                "position",
            ),
        ];
        for (transform, probe, field) in cases {
            let mut world = hecs::World::new();
            world.spawn((transform, probe));
            match extract_probes(&world) {
                Err(e @ RenderError::InvalidLightProbe { .. }) => {
                    assert_eq!(e.code(), "RENDER_INVALID_LIGHT_PROBE");
                    assert!(e.to_string().contains(field), "{e}");
                }
                other => panic!("{probe:?} at {transform:?}: {other:?}"),
            }
        }
        // Half the side is allowed; so is a box with no blend.
        let mut world = hecs::World::new();
        world.spawn((
            Transform::default(),
            probe(Vec3::splat(2.0), Vec3::splat(1.0)),
        ));
        world.spawn((Transform::default(), probe(Vec3::splat(0.01), Vec3::ZERO)));
        assert_eq!(extract_probes(&world).unwrap().len(), 2);
    }

    #[test]
    fn more_than_max_light_probes_is_a_structured_error() {
        let mut world = hecs::World::new();
        for i in 0..MAX_LIGHT_PROBES {
            world.spawn((
                Transform::from_position(Vec3::new(i as f32, 0.0, 0.0)),
                probe(Vec3::ONE, Vec3::ZERO),
            ));
        }
        assert_eq!(extract_probes(&world).unwrap().len(), MAX_LIGHT_PROBES);
        world.spawn((Transform::default(), probe(Vec3::ONE, Vec3::ZERO)));
        let error = extract_probes(&world).unwrap_err();
        assert!(
            matches!(error, RenderError::TooManyLightProbes(17)),
            "{error:?}"
        );
        assert_eq!(error.code(), "RENDER_TOO_MANY_LIGHT_PROBES");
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
            let scene = super::extract_scene(
                world,
                64,
                64,
                environment,
                &mut cache,
                &mut TerrainGeometries::default(),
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
