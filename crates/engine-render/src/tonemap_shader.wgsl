// Fullscreen tone-map pass (rendering design doc, step 1): reads the HDR
// (`Rgba16Float`) main-pass target, applies exposure and a tone-mapping
// curve, and writes the result into the output format. Runs after the main
// pass (and bloom, when it's on) and before the UI overlay, so UI colors are
// never tone-mapped.

struct TonemapParams {
    // `2^exposure` — precomputed on the CPU from `Camera.exposure` (stops).
    exposure_scale: f32,
    // 0 = AgX, 1 = ACES (Hill fit), 2 = none (clamp). See `Tonemap`.
    curve: u32,
    // 1 when the output format is *not* sRGB, so this shader must apply the
    // sRGB transfer function itself. An `*Srgb` target encodes in hardware,
    // so it gets linear values (0).
    encode_srgb: u32,
    // `Camera.bloom`, in [0, 1]: how much of the blurred image replaces the
    // sharp one (ADR-0038). 0 skips the bloom read entirely.
    bloom_strength: f32,
    // 1 / the number of levels summed into the bloom chain's top level,
    // which turns that sum back into an average.
    bloom_scale: f32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
};

@group(0) @binding(0)
var hdr: texture_2d<f32>;
@group(0) @binding(1)
var<uniform> params: TonemapParams;
// The top (half-resolution) level of the bloom chain, after upsampling.
@group(0) @binding(2)
var bloom: texture_2d<f32>;
@group(0) @binding(3)
var bloom_sampler: sampler;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
};

// One oversized triangle covering the whole viewport — no vertex buffer.
@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VertexOutput {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    var out: VertexOutput;
    out.position = vec4<f32>(uv * 2.0 - vec2<f32>(1.0), 0.0, 1.0);
    return out;
}

// AgX, after Benjamin Wrensch's minimal fit ("Minimal AgX implementation",
// iolite engine, 2023) of Troy Sobotka's reference. Inset matrix → log2
// encode over [-12.47, +4.03] EV → sigmoid polynomial. WGSL's `mat3x3`
// constructor is column-major, same as the GLSL original, so the constants
// are copied verbatim.
fn agx_contrast(x: vec3<f32>) -> vec3<f32> {
    let x2 = x * x;
    let x4 = x2 * x2;
    return 15.5 * x4 * x2 - 40.14 * x4 * x + 31.96 * x4 - 6.868 * x2 * x + 0.4298 * x2
        + 0.1191 * x - vec3<f32>(0.00232);
}

fn agx(color: vec3<f32>) -> vec3<f32> {
    let inset = mat3x3<f32>(
        vec3<f32>(0.842479062253094, 0.0423282422610123, 0.0423756549057051),
        vec3<f32>(0.0784335999999992, 0.878468636469772, 0.0784336),
        vec3<f32>(0.0792237451477643, 0.0791661274605434, 0.879142973793104),
    );
    let outset = mat3x3<f32>(
        vec3<f32>(1.19687900512017, -0.0528968517574562, -0.0529716355144438),
        vec3<f32>(-0.0980208811401368, 1.15190312990417, -0.0980434501171241),
        vec3<f32>(-0.0990297440797205, -0.0989611768448433, 1.15107367264116),
    );
    let min_ev = -12.47393;
    let max_ev = 4.026069;
    var v = inset * color;
    // max() keeps log2 away from 0/negatives (-inf/NaN) before the clamp.
    v = clamp(log2(max(v, vec3<f32>(1e-10))), vec3<f32>(min_ev), vec3<f32>(max_ev));
    v = (v - vec3<f32>(min_ev)) / (max_ev - min_ev);
    v = agx_contrast(v);
    v = outset * v;
    // The curve's output is display-encoded (a 2.2 power); undo that to get
    // back to linear, which the output stage then encodes properly.
    return pow(clamp(v, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(2.2));
}

// Stephen Hill's fitted ACES (RRT + sRGB ODT). The HLSL original's row-major
// matrices are transposed here into WGSL's column-major constructor.
fn aces(color: vec3<f32>) -> vec3<f32> {
    let input_mat = mat3x3<f32>(
        vec3<f32>(0.59719, 0.07600, 0.02840),
        vec3<f32>(0.35458, 0.90834, 0.13383),
        vec3<f32>(0.04823, 0.01566, 0.83777),
    );
    let output_mat = mat3x3<f32>(
        vec3<f32>(1.60475, -0.10208, -0.00327),
        vec3<f32>(-0.53108, 1.10813, -0.07276),
        vec3<f32>(-0.07367, -0.00605, 1.07602),
    );
    let v = input_mat * color;
    let a = v * (v + vec3<f32>(0.0245786)) - vec3<f32>(0.000090537);
    let b = v * (0.983729 * v + vec3<f32>(0.4329510)) + vec3<f32>(0.238081);
    return clamp(output_mat * (a / b), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let low = c * 12.92;
    let high = 1.055 * pow(c, vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055);
    return select(high, low, c <= vec3<f32>(0.0031308));
}

// The bloom chain's last upsample, to full resolution: the same 3x3 tent
// as `bloom_shader.wgsl`'s `fs_upsample`, one bloom texel wide.
fn bloom_at(uv: vec2<f32>) -> vec3<f32> {
    let texel = 1.0 / vec2<f32>(textureDimensions(bloom, 0));
    var c = textureSampleLevel(bloom, bloom_sampler, uv, 0.0).rgb * 4.0;
    c += (textureSampleLevel(bloom, bloom_sampler, uv + texel * vec2<f32>(0.0, -1.0), 0.0).rgb
        + textureSampleLevel(bloom, bloom_sampler, uv + texel * vec2<f32>(-1.0, 0.0), 0.0).rgb
        + textureSampleLevel(bloom, bloom_sampler, uv + texel * vec2<f32>(1.0, 0.0), 0.0).rgb
        + textureSampleLevel(bloom, bloom_sampler, uv + texel * vec2<f32>(0.0, 1.0), 0.0).rgb) * 2.0;
    c += textureSampleLevel(bloom, bloom_sampler, uv + texel * vec2<f32>(-1.0, -1.0), 0.0).rgb
        + textureSampleLevel(bloom, bloom_sampler, uv + texel * vec2<f32>(1.0, -1.0), 0.0).rgb
        + textureSampleLevel(bloom, bloom_sampler, uv + texel * vec2<f32>(-1.0, 1.0), 0.0).rgb
        + textureSampleLevel(bloom, bloom_sampler, uv + texel * vec2<f32>(1.0, 1.0), 0.0).rgb;
    return c * (1.0 / 16.0);
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    var hdr_color = textureLoad(hdr, vec2<i32>(in.position.xy), 0).rgb;
    // Energy-conserving: the blurred image *replaces* a fraction of the
    // sharp one rather than adding to it, so total radiance is unchanged
    // and only what's bright enough to stand out visibly spreads. Behind a
    // branch so bloom off reads nothing and computes exactly what it did
    // before bloom existed.
    if params.bloom_strength > 0.0 {
        let uv = in.position.xy / vec2<f32>(textureDimensions(hdr, 0));
        let blurred = bloom_at(uv) * params.bloom_scale;
        hdr_color = mix(hdr_color, blurred, params.bloom_strength);
    }
    let exposed = max(hdr_color * params.exposure_scale, vec3<f32>(0.0));
    var mapped: vec3<f32>;
    switch params.curve {
        case 0u: {
            mapped = agx(exposed);
        }
        case 1u: {
            mapped = aces(exposed);
        }
        default: {
            mapped = clamp(exposed, vec3<f32>(0.0), vec3<f32>(1.0));
        }
    }
    if params.encode_srgb == 1u {
        mapped = linear_to_srgb(mapped);
    }
    return vec4<f32>(mapped, 1.0);
}
