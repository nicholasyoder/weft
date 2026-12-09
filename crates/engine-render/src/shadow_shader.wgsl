// Depth-only shadow-map pass (Phase 5) — records the shadow caster's
// light-space depth for every drawable. No `@fragment` entry point at all:
// a depth-only pass needs no color output, and `RenderPipelineDescriptor`'s
// `fragment` field is `Option<FragmentState>`.

@vertex
fn vs_main(
    @location(0) position: vec3<f32>,
    @builtin(instance_index) instance: u32,
) -> @builtin(position) vec4<f32> {
    return view.view_proj * instance_model(instance) * vec4<f32>(position, 1.0);
}

// A swaying mesh's (ADR-0083), bent as the main pass bends it.
@vertex
fn vs_main_sway(
    @location(0) position: vec3<f32>,
    @location(6) sway_reach: f32,
    @location(7) sway_piece: vec4<f32>,
    @builtin(instance_index) instance: u32,
) -> @builtin(position) vec4<f32> {
    let model = instance_model(instance);
    let world = (model * vec4<f32>(position, 1.0)).xyz + sway(model, position, sway_reach, sway_piece);
    return view.view_proj * vec4<f32>(world, 1.0);
}

@group(1) @binding(0)
var<storage, read> joint_matrices: array<mat4x4<f32>>;

struct SkinnedVertexInput {
    @location(0) position: vec3<f32>,
    @location(3) joints: vec4<u32>,
    @location(4) weights: vec4<f32>,
    @builtin(instance_index) instance: u32,
};

@vertex
fn vs_main_skinned(in: SkinnedVertexInput) -> @builtin(position) vec4<f32> {
    // Weighted blend of up to 4 joint matrices — identical to
    // `skinned_shader.wgsl`'s own skinning step, just applied to position
    // alone (a depth-only pass has no use for a skinned normal/tangent).
    let skin = joint_matrices[in.joints.x] * in.weights.x
        + joint_matrices[in.joints.y] * in.weights.y
        + joint_matrices[in.joints.z] * in.weights.z
        + joint_matrices[in.joints.w] * in.weights.w;
    let skinned_position = skin * vec4<f32>(in.position, 1.0);
    return view.view_proj * instance_model(in.instance) * skinned_position;
}
