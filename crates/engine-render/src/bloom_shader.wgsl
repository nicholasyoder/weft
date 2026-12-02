// Bloom (ADR-0038): a mip chain of the resolved HDR image, after Jorge
// Jimenez's "Next Generation Post Processing in Call of Duty: Advanced
// Warfare" (SIGGRAPH 2014). Each downsample pass reads one level and writes
// the next, half-sized, with a 13-tap filter (five overlapping 2x2 boxes,
// built from bilinear taps). The upsample passes then walk back up, each
// adding a 3x3 tent-filtered copy of the smaller level onto the larger one
// (additive blending, set on the pipeline). The tone-map pass reads the
// top level, divides by the number of levels summed, and mixes it into the
// scene at `Camera.bloom`. Fixed taps, no randomness, no thresholds.
//
// Every pass draws one fullscreen triangle into the destination level, and
// samples the source level through a linear, clamp-to-edge sampler.

@group(0) @binding(0)
var src: texture_2d<f32>;
@group(0) @binding(1)
var src_sampler: sampler;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    // [0, 1] across the destination, y down (texture space).
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VertexOutput {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    var out: VertexOutput;
    out.position = vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    out.uv = uv;
    return out;
}

fn tap(uv: vec2<f32>, texel: vec2<f32>, x: f32, y: f32) -> vec3<f32> {
    return textureSampleLevel(src, src_sampler, uv + texel * vec2<f32>(x, y), 0.0).rgb;
}

fn luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

// Karis average: weight a box by 1 / (1 + luma), so one very bright texel
// (a specular "firefly") can't dominate its box and flicker as the camera
// moves. Only the first downsample uses it.
fn karis(c: vec3<f32>) -> f32 {
    return 1.0 / (1.0 + luma(c));
}

// The 13 taps, named by their offset in source texels:
//   a . b . c
//   . j . k .
//   d . e . f
//   . l . m .
//   g . h . i
// The five boxes are the four corner ones (a b d e, b c e f, d e g h,
// e f h i), weighted 0.125 each, and the centre one (j k l m), 0.5.
struct Taps {
    a: vec3<f32>, b: vec3<f32>, c: vec3<f32>,
    d: vec3<f32>, e: vec3<f32>, f: vec3<f32>,
    g: vec3<f32>, h: vec3<f32>, i: vec3<f32>,
    j: vec3<f32>, k: vec3<f32>, l: vec3<f32>, m: vec3<f32>,
};

fn taps13(uv: vec2<f32>) -> Taps {
    let texel = 1.0 / vec2<f32>(textureDimensions(src, 0));
    var t: Taps;
    t.a = tap(uv, texel, -2.0, -2.0);
    t.b = tap(uv, texel, 0.0, -2.0);
    t.c = tap(uv, texel, 2.0, -2.0);
    t.d = tap(uv, texel, -2.0, 0.0);
    t.e = tap(uv, texel, 0.0, 0.0);
    t.f = tap(uv, texel, 2.0, 0.0);
    t.g = tap(uv, texel, -2.0, 2.0);
    t.h = tap(uv, texel, 0.0, 2.0);
    t.i = tap(uv, texel, 2.0, 2.0);
    t.j = tap(uv, texel, -1.0, -1.0);
    t.k = tap(uv, texel, 1.0, -1.0);
    t.l = tap(uv, texel, -1.0, 1.0);
    t.m = tap(uv, texel, 1.0, 1.0);
    return t;
}

@fragment
fn fs_downsample(in: VertexOutput) -> @location(0) vec4<f32> {
    let t = taps13(in.uv);
    var c = (t.a + t.b + t.d + t.e) * 0.03125;
    c += (t.b + t.c + t.e + t.f) * 0.03125;
    c += (t.d + t.e + t.g + t.h) * 0.03125;
    c += (t.e + t.f + t.h + t.i) * 0.03125;
    c += (t.j + t.k + t.l + t.m) * 0.125;
    return vec4<f32>(c, 1.0);
}

// The first downsample (full-resolution HDR -> half): the same five boxes,
// each Karis-weighted, then renormalized by the sum of the weights.
@fragment
fn fs_downsample_karis(in: VertexOutput) -> @location(0) vec4<f32> {
    let t = taps13(in.uv);
    let b0 = (t.a + t.b + t.d + t.e) * 0.25;
    let b1 = (t.b + t.c + t.e + t.f) * 0.25;
    let b2 = (t.d + t.e + t.g + t.h) * 0.25;
    let b3 = (t.e + t.f + t.h + t.i) * 0.25;
    let b4 = (t.j + t.k + t.l + t.m) * 0.25;
    let w0 = 0.125 * karis(b0);
    let w1 = 0.125 * karis(b1);
    let w2 = 0.125 * karis(b2);
    let w3 = 0.125 * karis(b3);
    let w4 = 0.5 * karis(b4);
    let c = (b0 * w0 + b1 * w1 + b2 * w2 + b3 * w3 + b4 * w4) / (w0 + w1 + w2 + w3 + w4);
    return vec4<f32>(c, 1.0);
}

// 3x3 tent (1 2 1 / 2 4 2 / 1 2 1, over 16) at one source texel's radius.
// The pipeline blends it additively onto the destination level, which
// still holds that level's downsample.
@fragment
fn fs_upsample(in: VertexOutput) -> @location(0) vec4<f32> {
    let texel = 1.0 / vec2<f32>(textureDimensions(src, 0));
    let uv = in.uv;
    var c = tap(uv, texel, 0.0, 0.0) * 4.0;
    c += (tap(uv, texel, 0.0, -1.0) + tap(uv, texel, -1.0, 0.0)
        + tap(uv, texel, 1.0, 0.0) + tap(uv, texel, 0.0, 1.0)) * 2.0;
    c += tap(uv, texel, -1.0, -1.0) + tap(uv, texel, 1.0, -1.0)
        + tap(uv, texel, -1.0, 1.0) + tap(uv, texel, 1.0, 1.0);
    return vec4<f32>(c * (1.0 / 16.0), 1.0);
}
