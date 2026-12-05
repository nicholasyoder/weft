// Group 0 of every mesh pipeline (ADR-0055): the main pass, the shadow
// passes and the light probes' captures. gpu.rs puts this file in front of
// shader.wgsl, skinned_shader.wgsl, shadow_shader.wgsl and
// shadow_cutout_shader.wgsl.
//
// A draw is one batch of instances that share a mesh, a material and a
// pipeline. `view` (bound at the pass's dynamic offset) is the camera or
// light it's seen from; `u` (at the batch's dynamic offset) the material
// factors every instance shares, a uniform so the fragment stage may
// branch on them; the model matrices are the only per-instance data. Each
// view lists the drawables that survived its culling, batch by batch, in
// `visible`, so `instance_index` (which starts at the batch's
// `first_instance`) picks a drawable's matrix through it.

struct View {
    view_proj: mat4x4<f32>,
    // xyz: the world position shading reads the view vector from. w: the
    // pass's MSAA sample count, which a cutout's coverage is rounded to
    // (ADR-0048).
    camera_pos: vec4<f32>,
};

struct Material {
    // [r, g, b, alpha]: the base color factor, its alpha the material's
    // `alpha` (ADR-0048), which only the mask and blend entry points read.
    color: vec4<f32>,
    // [roughness, metallic, normal_scale, occlusion_strength]; w is 0
    // without an occlusion map (ADR-0043).
    material: vec4<f32>,
    // [scale_u, scale_v, offset_u, offset_v] (ADR-0028).
    uv_transform: vec4<f32>,
    // rgb: emissive radiance, added after lighting (ADR-0037). w: the
    // material's `alpha_cutoff` (ADR-0048).
    emissive: vec4<f32>,
    // [cos, sin] of the material's uv_rotation, exactly (1, 0) when
    // unrotated; z: 1 for a double-sided material (ADR-0049). w unused.
    uv_rotation: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> view: View;
@group(0) @binding(1)
var<uniform> u: Material;
@group(0) @binding(2)
var<storage, read> models: array<mat4x4<f32>>;
@group(0) @binding(3)
var<storage, read> visible: array<u32>;

// A visible-list entry is a drawable's index in its low 24 bits and, in
// the top eight, its fade code (ADR-0068): 0 drawn whole, else a level of
// detail crossfading with its neighbour (`fade_mask` in
// pbr_fragment.wgsl).

// The model matrix of the instance `instance_index` draws.
fn instance_model(instance: u32) -> mat4x4<f32> {
    return models[visible[instance] & 0xffffffu];
}

// The fade code of the instance `instance_index` draws.
fn instance_fade(instance: u32) -> u32 {
    return visible[instance] >> 24u;
}
