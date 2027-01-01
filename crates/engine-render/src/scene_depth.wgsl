// The opaque scene's depth in metres along the view direction (ADR-0107),
// of each pixel's first sample, for what's drawn over it. DEPTH_TEXTURE is
// the main pass's depth buffer's type, which depends on MSAA; the last
// argument of its `textureLoad` is then the sample, or the level.
@group(0) @binding(0)
var<uniform> near_far: vec4<f32>;
@group(0) @binding(1)
var depth: DEPTH_TEXTURE;

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs_scene_depth(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let d = textureLoad(depth, vec2<i32>(position.xy), 0);
    let near = near_far.x;
    let far = near_far.y;
    return vec4<f32>(near * far / (far - d * (far - near)), 0.0, 0.0, 1.0);
}
