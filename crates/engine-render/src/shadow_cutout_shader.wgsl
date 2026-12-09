// Shadow-map pass for `alpha_mode = "mask"` cutouts (ADR-0048): the same
// light-space depth as shadow_shader.wgsl, plus a fragment stage that
// drops texels whose alpha is under the material's cutoff, so a fence's
// wire or a leaf's outline casts its own shape rather than its quad's.
// A separate module from the depth-only one, which has no fragment stage
// and stays that way for every other drawable.
//
// Group 0 is draw_bindings.wgsl's (the light's view, the material's
// alpha, UV transform and cutoff, the instances' matrices), group 1 the
// material textures (only the base color is read), group 2 the skinned
// variant's joint matrices.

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
fn vs_main(
    @location(0) position: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @builtin(instance_index) instance: u32,
) -> CutoutVertex {
    var out: CutoutVertex;
    out.clip_position = view.view_proj * instance_model(instance) * vec4<f32>(position, 1.0);
    out.uv = material_uv(uv);
    return out;
}

// A swaying mesh's (ADR-0083), bent as the main pass bends it.
@vertex
fn vs_main_sway(
    @location(0) position: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(6) sway_reach: f32,
    @location(7) sway_piece: vec4<f32>,
    @builtin(instance_index) instance: u32,
) -> CutoutVertex {
    let model = instance_model(instance);
    let world = (model * vec4<f32>(position, 1.0)).xyz + sway(model, position, sway_reach, sway_piece);
    var out: CutoutVertex;
    out.clip_position = view.view_proj * vec4<f32>(world, 1.0);
    out.uv = material_uv(uv);
    return out;
}

struct SkinnedCutoutInput {
    @location(0) position: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) joints: vec4<u32>,
    @location(4) weights: vec4<f32>,
    @builtin(instance_index) instance: u32,
};

@vertex
fn vs_main_skinned(in: SkinnedCutoutInput) -> CutoutVertex {
    let skin = joint_matrices[in.joints.x] * in.weights.x
        + joint_matrices[in.joints.y] * in.weights.y
        + joint_matrices[in.joints.z] * in.weights.z
        + joint_matrices[in.joints.w] * in.weights.w;
    var out: CutoutVertex;
    out.clip_position = view.view_proj * instance_model(in.instance) * (skin * vec4<f32>(in.position, 1.0));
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

// An impostor's shadow (ADR-0069): its card turned to face the light, the
// nearest baked view's coverage dithered against a fixed threshold (which
// the shadow filter softens into a partial shadow), at the baked surface's
// depth, so the side of the object away from the light falls in its own
// shadow. The shared grid math is impostor_common.wgsl's.

// The normal atlas, whose alpha is the baked depth.
@group(1) @binding(3)
var t_normal: texture_2d<f32>;

struct ImpostorShadowVertex {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) corner: vec2<f32>,
    @location(1) @interpolate(flat) dir: vec3<f32>,
    @location(2) world: vec3<f32>,
    // Toward the light, one radius long, in the world.
    @location(3) @interpolate(flat) depth_axis: vec3<f32>,
};

@vertex
fn vs_impostor_shadow(
    @location(2) uv: vec2<f32>,
    @builtin(instance_index) instance: u32,
) -> ImpostorShadowVertex {
    let model = instance_model(instance);
    // The view's depth axis: a perspective view's w row, else (the sun's
    // orthographic cascades) its z row; toward the light is against it.
    let w_row = vec3<f32>(view.view_proj[0].w, view.view_proj[1].w, view.view_proj[2].w);
    let z_row = vec3<f32>(view.view_proj[0].z, view.view_proj[1].z, view.view_proj[2].z);
    let forward = select(z_row, w_row, dot(w_row, w_row) > 1e-12);
    let corner = uv * 2.0 - 1.0;
    var card = impostor_card(model, -normalize(forward), corner);
    // The card bends as its mesh would (ADR-0082).
    if (WIND) {
        card.world += impostor_sway(model, card.world);
    }
    var out: ImpostorShadowVertex;
    out.clip_position = view.view_proj * vec4<f32>(card.world, 1.0);
    out.corner = corner;
    out.dir = card.dir;
    out.world = card.world;
    out.depth_axis = mat3x3<f32>(model[0].xyz, model[1].xyz, model[2].xyz) * card.dir;
    return out;
}

struct ImpostorShadowOutput {
    @builtin(frag_depth) depth: f32,
};

@fragment
fn fs_impostor_shadow(in: ImpostorShadowVertex) -> ImpostorShadowOutput {
    let views = u.material.z;
    let d = normalize(in.dir);
    let right = impostor_right(d);
    let up = cross(d, right);
    let p = right * in.corner.x + up * in.corner.y;
    let cell = clamp(round(impostor_grid(d, views)), vec2<f32>(0.0), vec2<f32>(views - 1.0));
    let tile = f32(textureDimensions(t_color).x) / views;
    let uv = impostor_uv(p, cell, views, 0.5 / tile);
    let alpha = textureSampleLevel(t_color, s_color, uv, 1.0).a;
    if (alpha < impostor_bayer(vec2<u32>(in.clip_position.xy))) {
        discard;
    }
    let depth = textureSampleLevel(t_normal, s_color, uv, 1.0).a * 2.0 - 1.0;
    let clip = view.view_proj * vec4<f32>(in.world + in.depth_axis * depth, 1.0);
    var out: ImpostorShadowOutput;
    out.depth = clamp(clip.z / clip.w, 0.0, 1.0);
    return out;
}
