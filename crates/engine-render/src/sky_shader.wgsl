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
    // The sun disc at the shadow-casting light (ADR-0042). xyz: unit
    // direction toward the sun. w: the disc's angular radius in radians;
    // 0 draws no disc.
    sun: vec4<f32>,
    // rgb: the disc's mean radiance, the light's color × intensity over
    // its solid angle (times `sun_disc_intensity`).
    sun_radiance: vec4<f32>,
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
    // The sun (ADR-0042): each map's own is clamped out of its texels at
    // upload, and this disc stands in for it where the light is. Behind a
    // uniform branch, so a scene without one is the old arithmetic.
    if (sky.sun.w > 0.0) {
        radiance = radiance + sun_disc(view_dir);
    }
    return vec4<f32>(radiance, 1.0);
}

// Solar limb darkening, I(mu) / I(centre) = 1 - U (1 - mu), with the
// visible-light coefficient. The profile is divided by its mean over the
// disc, 1 - U / 3, so the disc's total stays `sun_radiance` × its solid
// angle.
const LIMB_U: f32 = 0.6;
// Kept under Rgba16Float's 65504 with room for the sky beneath and the
// MSAA resolve: a half-degree sun at intensity 5 is ~75000 on average.
// Tone mapping has long since gone white by then.
const SUN_MAX_RADIANCE: f32 = 60000.0;

fn sun_disc(view_dir: vec3<f32>) -> vec3<f32> {
    let radius = sky.sun.w;
    // Angle to the sun's centre, from the chord, which keeps its precision
    // at a fraction of a degree where acos(dot) doesn't.
    let angle = 2.0 * asin(min(0.5 * length(view_dir - sky.sun.xyz), 1.0));
    // One pixel's angular size: the disc's edge is antialiased over it,
    // since the sky's fragment runs once per pixel, not per MSAA sample.
    let pixel = max(max(length(dpdx(view_dir)), length(dpdy(view_dir))), 1.0e-6);
    // A disc narrower than a pixel is drawn a pixel wide, dimmer by the
    // ratio of areas, so it neither vanishes nor flickers at low
    // resolution and still carries its energy.
    let drawn = max(radius, 0.5 * pixel);
    let energy = (radius / drawn) * (radius / drawn);
    let coverage = clamp((drawn - angle) / pixel + 0.5, 0.0, 1.0);
    let rho = min(angle / drawn, 1.0);
    let mu = sqrt(max(1.0 - rho * rho, 0.0));
    let limb = (1.0 - LIMB_U * (1.0 - mu)) / (1.0 - LIMB_U / 3.0);
    let disc = sky.sun_radiance.rgb * (energy * limb * coverage);
    let peak = max(disc.r, max(disc.g, disc.b));
    if (peak > SUN_MAX_RADIANCE) {
        return disc * (SUN_MAX_RADIANCE / peak);
    }
    return disc;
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
