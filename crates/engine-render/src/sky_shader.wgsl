// Skybox from an equirectangular HDR environment map (ADR-0025). Drawn as a
// fullscreen triangle at the far plane, last in the main pass, with depth
// test `LessEqual` and no depth write — so it only fills pixels no geometry
// covered. Writes linear radiance into the HDR target; the tone-map pass
// handles it like any other surface.

struct SkyParams {
    // Inverse of `projection * view`, with the view's translation removed:
    // turns a far-plane NDC point straight into a world-space direction.
    inv_view_proj: mat4x4<f32>,
    // x: radiance multiplier. y, z: cos/sin of the map's rotation around +Y.
    params: vec4<f32>,
    // The crossfade's second map, `map_b` (ADR-0040): x, y, z as `params`
    // for it. w: `map_blend`, its weight; at 0 `env_map_b` isn't read.
    params_b: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> sky: SkyParams;
@group(0) @binding(1)
var env_map: texture_2d<f32>;
@group(0) @binding(2)
var env_sampler: sampler;
@group(0) @binding(3)
var env_map_b: texture_2d<f32>;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VertexOutput {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    let ndc = uv * 2.0 - vec2<f32>(1.0);
    var out: VertexOutput;
    // z = w = 1: exactly on the far plane, behind everything.
    out.position = vec4<f32>(ndc, 1.0, 1.0);
    out.ndc = ndc;
    return out;
}

const PI: f32 = 3.141592653589793;

// The Blender / three.js equirect convention: the image's horizontal center
// faces +X, +Z sits three quarters of the way across, and the top row is +Y.
fn equirect_uv(dir: vec3<f32>) -> vec2<f32> {
    let u = 0.5 + atan2(dir.z, dir.x) / (2.0 * PI);
    let v = acos(clamp(dir.y, -1.0, 1.0)) / PI;
    return vec2<f32>(u, v);
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let world = sky.inv_view_proj * vec4<f32>(in.ndc, 1.0, 1.0);
    let view_dir = normalize(world.xyz / world.w);
    // Rotating the sky by +theta means looking up the unrotated map at
    // R_y(-theta) * dir.
    var radiance = sample_sky(env_map, view_dir, sky.params) * sky.params.x;
    // Crossfade toward `map_b` (ADR-0040), behind a uniform branch so
    // blend 0 is exactly the one-map arithmetic.
    let blend = sky.params_b.w;
    if (blend > 0.0) {
        let radiance_b = sample_sky(env_map_b, view_dir, sky.params_b);
        radiance = radiance * (1.0 - blend) + radiance_b * (sky.params_b.x * blend);
    }
    return vec4<f32>(radiance, 1.0);
}

// Looks `view_dir` up in `map`, turned by the rotation in `params.yz`.
fn sample_sky(map: texture_2d<f32>, view_dir: vec3<f32>, params: vec4<f32>) -> vec3<f32> {
    let c = params.y;
    let s = params.z;
    let dir = vec3<f32>(c * view_dir.x - s * view_dir.z, view_dir.y, s * view_dir.x + c * view_dir.z);
    // Implicit derivatives would jump by ~1 across the u = 0/1 seam and
    // pick the smallest mip there (a visible line), so take them
    // explicitly and wrap u's into [-0.5, 0.5).
    let uv = equirect_uv(dir);
    var ddx = dpdx(uv);
    var ddy = dpdy(uv);
    ddx.x = fract(ddx.x + 0.5) - 0.5;
    ddy.x = fract(ddy.x + 0.5) - 0.5;
    return textureSampleGrad(map, env_sampler, uv, ddx, ddy).rgb;
}
