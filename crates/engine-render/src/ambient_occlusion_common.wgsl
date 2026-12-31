// Ambient occlusion (ADR-0105): how much of the sky each pixel's surface
// sees past the surfaces around it in view, by ground-truth ambient
// occlusion (Jimenez et al. 2016), in the form of Intel's XeGTAO. The
// passes, each a fullscreen triangle:
//
//   fs_linear_depth  the depth buffer's first sample, as metres
//   fs_depth_level   half of that, down to a sixteenth, for far samples
//   fs_occlusion     the visible share, with a fixed 4x4 pattern of noise
//   fs_blur          across, then down: exactly the pattern's mean over
//                    one surface
//   fs_apply         takes what's hidden off the environment's light
//
// Nothing is random and nothing is kept between frames.

struct Occlusion {
    // The frame's size in pixels.
    size: vec2<f32>,
    // Pixels a metre covers, one metre away.
    focal: f32,
    near: f32,
    far: f32,
    radius: f32,
    strength: f32,
    slices: u32,
    steps: u32,
    // The depth chain's levels.
    levels: u32,
    pad: vec2<f32>,
};

@group(0) @binding(0)
var<uniform> o: Occlusion;
@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(uv * 2.0 - vec2<f32>(1.0), 0.0, 1.0);
}
