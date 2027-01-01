@group(1) @binding(0)
var t_color: texture_2d<f32>;
@group(1) @binding(1)
var s_color: sampler;
// Metallic-roughness texture (Phase 2) — glTF's own channel convention:
// green is roughness, blue is metallic. Reuses `s_color`, same as t_color.
@group(1) @binding(2)
var t_mr: texture_2d<f32>;
// Tangent-space normal map (Phase 3). Reuses `s_color` too.
@group(1) @binding(3)
var t_normal: texture_2d<f32>;
// Emissive texture (ADR-0037), sRGB; multiplies `u.emissive`. Reuses
// `s_color` too.
@group(1) @binding(4)
var t_emissive: texture_2d<f32>;
// Occlusion map (ADR-0043), linear, R channel; darkens image-based
// lighting only. Often the metallic-roughness texture itself (ORM/ARM).
@group(1) @binding(5)
var t_occlusion: texture_2d<f32>;

// One light, GPU-side (Phase 4, ADR-0050). `pos_or_dir.w`: 0.0 =
// directional (xyz is the direction the light travels), 1.0 = point, 2.0 =
// spot (xyz is world position). `color_intensity.w` is an intensity
// multiplier. `range.x` is a point or spot light's falloff range (unused
// for directional); `range.yz` a spot's cone as glTF's angle scale and
// offset. `spot_dir.xyz` is the unit direction a spot's light travels.
// `range.w` is the light's local shadow slot (ADR-0051): 0 for none,
// else its first view in `shadow_views` plus 1. `spot_dir.w` is that
// shadow's cube-face mask: 0 for a spot's one perspective view, else bit
// f set for each cube face f (+X, -X, +Y, -Y, +Z, -Z) it has a view for.
struct GpuLight {
    pos_or_dir: vec4<f32>,
    color_intensity: vec4<f32>,
    range: vec4<f32>,
    spot_dir: vec4<f32>,
};

// One local light's shadow view (ADR-0051): a perspective depth map in one
// layer of `local_shadow_maps`. `params.x` is one texel's world size per
// meter of view depth; `params.y` and `params.z` the normal offset and
// depth bias in those texels (gpu.rs's `LOCAL_SHADOW_*_TEXELS`); w unused.
struct ShadowView {
    view_proj: mat4x4<f32>,
    params: vec4<f32>,
};

// The lighting group's fixed-size uniform (ADR-0030): everything per frame
// except the light list itself, which is the storage buffer at binding 3.
struct Lighting {
    // The directional shadow caster's cascades (ADR-0052), nearest first:
    // each one's light-space matrix, and in `params` x its texel's world
    // size, y and z the normal offset and depth bias in those texels, w the
    // view depth its slice ends at. Meaningless when `shadow_caster_index`
    // is negative.
    cascades: array<ShadowView, 4>,
    // The view depth at which each cascade starts blending into the next
    // (the last: fading out), one per lane.
    cascade_blend: vec4<f32>,
    // xyz: the camera's position, for a receiver's view depth.
    shadow_camera: vec4<f32>,
    // xyz: the camera's unit view direction.
    shadow_forward: vec4<f32>,
    // Number of valid entries in `lights` (the buffer may be larger).
    count: u32,
    // Index into `lights` of the directional shadow caster, or -1 if the
    // scene has none. Local lights' shadows are their own slots (ADR-0051).
    shadow_caster_index: i32,
    // Image-based lighting (ADR-0031). x: environment intensity. y, z:
    // cos/sin of the map's rotation around +Y. w: the specular cube's last
    // mip, which holds roughness 1.
    ibl: vec4<f32>,
    // Diffuse irradiance divided by pi, as 9 SH coefficients with the
    // basis constants folded in (rgb) — see `irradiance` in
    // pbr_fragment.wgsl.
    irradiance_sh: array<vec4<f32>, 9>,
    // The crossfade's second environment, `map_b` (ADR-0040). x: its
    // intensity. y, z: cos/sin of its rotation. w: `map_blend`, its weight;
    // at 0 nothing below is read.
    ibl_b: vec4<f32>,
    // `map_b`'s irradiance SH, like `irradiance_sh`.
    irradiance_sh_b: array<vec4<f32>, 9>,
    // The ground standing in below the horizon (ADR-0045). rgb: its
    // radiance. w: 1 with a ground; at 0 nothing below is read.
    ground: vec4<f32>,
    // The share of each prefiltered level's lobe below the horizon,
    // GROUND_LOBE_ENTRIES per level, four to a vec4 — see `ground_lobe`
    // in pbr_fragment.wgsl and ibl.rs.
    ground_lobe: array<vec4<f32>, 96>,
    // Light probes (ADR-0054). x: how many entries of `probes` are live;
    // at 0 nothing below or in `probes` is read. y, z, w: unused.
    probe_count: vec4<f32>,
    // rgb: how bright the sky is this frame for the probes' bounce layer
    // (the environment's upward irradiance over pi). w: unused.
    probe_bounce: vec4<f32>,
    // Distance haze (ADR-0071). x: extinction per metre at the camera's
    // height. y: its height falloff per metre. z: the distance it starts
    // at. w: 1 with haze. Only pipelines built with the `HAZE` override
    // read any of this; see `apply_haze` in pbr_fragment.wgsl.
    haze: vec4<f32>,
    // xyz: the camera's position.
    haze_origin: vec4<f32>,
    // rgb: the sun's irradiance times its scatter. w: its lobe's g.
    haze_sun: vec4<f32>,
    // xyz: the unit direction toward the sun.
    haze_sun_dir: vec4<f32>,
    // The inscattered color by world direction: HAZE_AZIMUTHS entries per
    // row, one row per HAZE_ELEVATIONS (gpu.rs, ibl.rs).
    haze_sky: array<vec4<f32>, 120>,
    // Clusters (ADR-0109): how many across, down and deep, and the words
    // each takes in `clusters`.
    cluster_grid: vec4<u32>,
    // xy: tiles a pixel. z, w: the scale and bias that take log2 of a view
    // depth to a slice.
    cluster_scale: vec4<f32>,
    // x: how many of `decals` are live. y: the lights' words in a cluster.
    decal_count: vec4<u32>,
};

// One light probe (ADR-0054): its box (`box_min`/`box_max`; `box_min.w`
// is 1 for box projection), its capture point, its blend distance along
// each axis, and its two layers' irradiance SH, folded like
// `irradiance_sh`: the local layer's in rgb with the sky visibility's in
// w, and the bounce layer's. Its cubes are 2i (local rgb, visibility a)
// and 2i + 1 (bounce) of `probe_cubes`.
struct GpuProbe {
    box_min: vec4<f32>,
    box_max: vec4<f32>,
    position: vec4<f32>,
    blend: vec4<f32>,
    sh_local: array<vec4<f32>, 9>,
    sh_bounce: array<vec4<f32>, 9>,
};

@group(2) @binding(0)
var<uniform> lighting: Lighting;
// Shadow map (Phase 5) — shares this bind group rather than adding a 4th,
// which would exceed wgpu's confirmed default `max_bind_groups` limit on
// the skinned pipeline (already at 4).
@group(2) @binding(1)
var shadow_map: texture_depth_2d_array;
// One layer per cascade of the sun's shadow (ADR-0052), indexed like
// `lighting.cascades`.
@group(2) @binding(2)
var shadow_sampler: sampler_comparison;
// The scene's lights (ADR-0030): a storage buffer, so there's no 4-light
// uniform-array cap. Only the first `lighting.count` entries are valid.
@group(2) @binding(3)
var<storage, read> lights: array<GpuLight>;
// Image-based lighting (ADR-0031): the environment prefiltered on the CPU
// for GGX, one mip per roughness step, plus the split-sum BRDF LUT
// (x: n·v, y: roughness).
@group(2) @binding(4)
var ibl_specular: texture_cube<f32>;
@group(2) @binding(5)
var brdf_lut: texture_2d<f32>;
@group(2) @binding(6)
var ibl_sampler: sampler;
// `map_b`'s prefiltered specular cube (ADR-0040), like `ibl_specular`.
@group(2) @binding(7)
var ibl_specular_b: texture_cube<f32>;
// Local lights' shadow maps (ADR-0051): one 2D layer per shadow view, a
// spot's cone or one cube face of a point light, sampled with
// `shadow_sampler`. A 1x1 placeholder when no local light casts shadows.
@group(2) @binding(8)
var local_shadow_maps: texture_depth_2d_array;
// Each local shadow view's matrix, indexed by a light's shadow slot.
@group(2) @binding(9)
var<storage, read> shadow_views: array<ShadowView>;
// Light probes (ADR-0054): the scene's probes, the first
// `lighting.probe_count.x` of them live, and their prefiltered cubes, two
// per probe, sampled with `ibl_sampler`.
@group(2) @binding(10)
var<storage, read> probes: array<GpuProbe>;
@group(2) @binding(11)
var probe_cubes: texture_cube_array<f32>;
// 12 and 13 are the see-through pass's. What clusters.wgsl found (ADR-0109):
// each cluster's walk (`light_radiance`, `wetted` in pbr_fragment.wgsl),
// then a bit per light and per decal.
@group(2) @binding(14)
var<storage, read> clusters: array<u32>;
@group(2) @binding(15)
var<storage, read> decals: array<GpuDecal>;

struct VertexInput {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) tangent: vec4<f32>,
    @builtin(instance_index) instance: u32,
};

@vertex
fn vs_main(in: VertexInput) -> VertexOutput {
    let model = instance_model(in.instance);
    return mesh_vertex(in, model, model * vec4<f32>(in.position, 1.0));
}

// A swaying mesh's vertex (ADR-0083): its pieces' data in a second
// buffer (`SwayVertex`), in a pipeline built with `WIND`.
@vertex
fn vs_main_sway(
    in: VertexInput,
    @location(6) sway_reach: f32,
    @location(7) sway_piece: vec4<f32>,
) -> VertexOutput {
    let model = instance_model(in.instance);
    let world = (model * vec4<f32>(in.position, 1.0)).xyz
        + sway(model, in.position, sway_reach, sway_piece);
    return mesh_vertex(in, model, vec4<f32>(world, 1.0));
}

fn mesh_vertex(in: VertexInput, model: mat4x4<f32>, world_pos: vec4<f32>) -> VertexOutput {
    var out: VertexOutput;
    out.clip_position = view.view_proj * world_pos;
    out.world_normal = (model * vec4<f32>(in.normal, 0.0)).xyz;
    // Material UV transform (ADR-0028, ADR-0049): one place, so every map
    // stays aligned. A rotation turns the normal map's tangent frame too,
    // which `shade` does; a positive scale alone leaves its directions be.
    out.uv = material_uv(in.uv);
    out.world_position = world_pos.xyz;
    // A tangent is an ordinary embedded direction, not a normal — it
    // transforms by the model matrix's plain linear part, not the
    // inverse-transpose `world_normal` uses.
    out.world_tangent = vec4<f32>((model * vec4<f32>(in.tangent.xyz, 0.0)).xyz, in.tangent.w);
    out.fade = instance_fade(in.instance);
    return out;
}

// The fragment stage (`fs_main`) is shared with the skinned shader:
// gpu.rs appends pbr_fragment.wgsl to this file.
