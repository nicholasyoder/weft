// Shadow-map pass for `alpha_mode = "mask"` cutouts (ADR-0048): the same
// light-space depth as shadow_shader.wgsl, plus a fragment stage that
// drops texels whose alpha is under the material's cutoff, so a fence's
// wire or a leaf's outline casts its own shape rather than its quad's.
// A separate module from the depth-only one, which has no fragment stage
// and stays that way for every other drawable.
//
// Group 0 is the per-draw uniforms (the light's `view_proj`), group 1 the
// material textures (only the base color is read), group 2 the skinned
// variant's joint matrices.

struct Uniforms {
    view_proj: mat4x4<f32>,
    model: mat4x4<f32>,
    // a: the material's `alpha` factor (ADR-0048).
    color: vec4<f32>,
    material: vec4<f32>,
    camera_pos: vec4<f32>,
    // [scale_u, scale_v, offset_u, offset_v] (ADR-0028).
    uv_transform: vec4<f32>,
    // w: the material's `alpha_cutoff` (ADR-0048).
    emissive: vec4<f32>,
    // [cos, sin] of the material's uv_rotation, exactly (1, 0) when
    // unrotated; z: 1 for a double-sided material (ADR-0049). w unused.
    uv_rotation: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> u: Uniforms;

@group(1) @binding(0)
var t_color: texture_2d<f32>;
@group(1) @binding(1)
var s_color: sampler;

@group(2) @binding(0)
var<storage, read> joint_matrices: array<mat4x4<f32>>;

// The material's UV transform, as pbr_fragment.wgsl's `material_uv`.
fn material_uv(uv: vec2<f32>) -> vec2<f32> {
    let r = u.uv_rotation.xy;
    if (r.x == 1.0 && r.y == 0.0) {
        return uv * u.uv_transform.xy + u.uv_transform.zw;
    }
    let scaled = uv * u.uv_transform.xy;
    return vec2<f32>(r.x * scaled.x + r.y * scaled.y, r.x * scaled.y - r.y * scaled.x)
        + u.uv_transform.zw;
}

struct CutoutVertex {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@location(0) position: vec3<f32>, @location(2) uv: vec2<f32>) -> CutoutVertex {
    var out: CutoutVertex;
    out.clip_position = u.view_proj * u.model * vec4<f32>(position, 1.0);
    out.uv = material_uv(uv);
    return out;
}

struct SkinnedCutoutInput {
    @location(0) position: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) joints: vec4<u32>,
    @location(4) weights: vec4<f32>,
};

@vertex
fn vs_main_skinned(in: SkinnedCutoutInput) -> CutoutVertex {
    let skin = joint_matrices[in.joints.x] * in.weights.x
        + joint_matrices[in.joints.y] * in.weights.y
        + joint_matrices[in.joints.z] * in.weights.z
        + joint_matrices[in.joints.w] * in.weights.w;
    var out: CutoutVertex;
    out.clip_position = u.view_proj * u.model * (skin * vec4<f32>(in.position, 1.0));
    out.uv = material_uv(in.uv);
    return out;
}

// glTF's test, alpha >= cutoff, one sample per texel. The base color's
// mips keep its coverage at the cutoff (mipmap.rs), so a distant cutout's
// shadow doesn't erode either.
@fragment
fn fs_cutout(in: CutoutVertex) {
    let alpha = textureSample(t_color, s_color, in.uv).a * u.color.a;
    if (alpha < u.emissive.w) {
        discard;
    }
}
