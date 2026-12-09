// The skinning step every skinned vertex stage shares (skinned_shader.wgsl
// and the two shadow shaders; gpu/pipelines.rs appends this file to each,
// which declares its own `joint_matrices` binding).
//
// The blend of up to four joint matrices, divided by the weights' sum, so
// a vertex lands at the weighted average of its joints' poses whatever its
// weights add up to. glTF requires them to sum to 1, but quantized weights
// drift; unnormalized, the blend's last row is `(0, 0, 0, sum)`, which the
// perspective divide cancels for the clip position but which scaled the
// shaded world position (and its interpolation) by the sum. A vertex with
// no weight gets the zero matrix, `w = 0`, which clips away as before.
fn skin_matrix(joints: vec4<u32>, weights: vec4<f32>) -> mat4x4<f32> {
    let blend = joint_matrices[joints.x] * weights.x
        + joint_matrices[joints.y] * weights.y
        + joint_matrices[joints.z] * weights.z
        + joint_matrices[joints.w] * weights.w;
    let sum = weights.x + weights.y + weights.z + weights.w;
    return blend * select(0.0, 1.0 / sum, sum > 0.0);
}
