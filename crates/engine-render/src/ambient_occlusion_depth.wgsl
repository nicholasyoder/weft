// `ambient_occlusion.wgsl`'s first pass, from the main pass's depth buffer.
// `DEPTH_TEXTURE` is the texture's type, which depends on MSAA; the last
// argument of its `textureLoad` is then the sample, the first, or the level.
@group(0) @binding(1)
var depth: DEPTH_TEXTURE;

@fragment
fn fs_linear_depth(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let d = textureLoad(depth, vec2<i32>(position.xy), 0);
    return vec4<f32>(o.near * o.far / (o.far - d * (o.far - o.near)), 0.0, 0.0, 1.0);
}
