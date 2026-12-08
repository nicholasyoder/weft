// Group 0 of every mesh pipeline (ADR-0055): the main pass, the shadow
// passes and the light probes' captures. gpu.rs puts this file in front of
// shader.wgsl, skinned_shader.wgsl, shadow_shader.wgsl and
// shadow_cutout_shader.wgsl.
//
// A draw is one batch of instances that share a mesh, a material and a
// pipeline. `view` (bound at the pass's dynamic offset) is the camera or
// light it's seen from; `u` (at the batch's dynamic offset) the material
// factors every instance shares, a uniform so the fragment stage may
// branch on them; the model matrices are the only per-instance data. Each
// view lists the drawables that survived its culling, batch by batch, in
// `visible`, so `instance_index` (which starts at the batch's
// `first_instance`) picks a drawable's matrix through it.

struct View {
    view_proj: mat4x4<f32>,
    // xyz: the world position shading reads the view vector from. w: the
    // pass's MSAA sample count, which a cutout's coverage is rounded to
    // (ADR-0048).
    camera_pos: vec4<f32>,
    // The wind (ADR-0082), read only by pipelines built with `WIND`
    // (`sway` below). xy: the unit direction it blows toward, in the
    // world's x and z; z: its strength, 0 to 1; w: its gust share.
    wind: vec4<f32>,
    // The two gust waves: xy their spatial frequencies (radians a metre
    // downwind), zw their phases now (radians).
    wind_gusts: vec4<f32>,
    // x: the sim's time in seconds, modulo a period every sway's
    // frequencies divide.
    wind_time: vec4<f32>,
};

struct Material {
    // [r, g, b, alpha]: the base color factor, its alpha the material's
    // `alpha` (ADR-0048), which only the mask and blend entry points read.
    color: vec4<f32>,
    // [roughness, metallic, normal_scale, occlusion_strength]; w is 0
    // without an occlusion map (ADR-0043).
    material: vec4<f32>,
    // [scale_u, scale_v, offset_u, offset_v] (ADR-0028).
    uv_transform: vec4<f32>,
    // rgb: emissive radiance, added after lighting (ADR-0037). w: the
    // material's `alpha_cutoff` (ADR-0048).
    emissive: vec4<f32>,
    // [cos, sin] of the material's uv_rotation, exactly (1, 0) when
    // unrotated; z: 1 for a double-sided material (ADR-0049). w unused.
    uv_rotation: vec4<f32>,
    // A `Sway` (ADR-0082), in the drawn mesh's space: [base, 1 / height,
    // bend, flutter].
    sway: vec4<f32>,
    // x: its frequency in hertz. yzw: its entity's origin, in the mesh's
    // space over the model's scale, from the model's (an impostor's card
    // is moved to its sphere); zero for a mesh.
    sway_origin: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> view: View;
@group(0) @binding(1)
var<uniform> u: Material;
@group(0) @binding(2)
var<storage, read> models: array<mat4x4<f32>>;
@group(0) @binding(3)
var<storage, read> visible: array<u32>;

// A visible-list entry is a drawable's index in its low 24 bits and, in
// the top eight, its fade code (ADR-0068): 0 drawn whole, else a level of
// detail crossfading with its neighbour (`fade_mask` in
// pbr_fragment.wgsl).

// The model matrix of the instance `instance_index` draws.
fn instance_model(instance: u32) -> mat4x4<f32> {
    return models[visible[instance] & 0xffffffu];
}

// The fade code of the instance `instance_index` draws.
fn instance_fade(instance: u32) -> u32 {
    return visible[instance] >> 24u;
}

// Wind sway (ADR-0082). Pipelines that draw a `Sway`'s mesh while the
// scene has wind are built with `WIND`; every other pipeline compiles as
// if wind didn't exist, so a frame without it is what it was before.
override WIND: bool = false;

const SWAY_TAU: f32 = 6.2831853;

// A number in [0, 1) for a place, a few per metre: each swaying thing's
// own phase, from where its entity stands, so neighbours don't rock in
// step (and a scatter's placement rocks as an entity there would).
fn sway_hash(p: vec2<f32>) -> f32 {
    let q = bitcast<vec2<u32>>(vec2<i32>(floor(p * 4.0)));
    var h = q.x * 1664525u + q.y * 22695477u + 1013904223u;
    h = (h ^ (h >> 16u)) * 2246822519u;
    h = (h ^ (h >> 13u)) * 3266489917u;
    h = h ^ (h >> 16u);
    return f32(h & 0xffffffu) / 16777216.0;
}

// sin(2π · fract(x)): a wave of `x` cycles, exact however large `x` grows
// within the time period.
fn sway_wave(x: f32) -> f32 {
    return sin(SWAY_TAU * fract(x));
}

// How far the wind moves a point of the drawn instance `model`, `local`
// in its mesh's space, in the world (ADR-0082). The lean grows with the
// square of the height above the sway's base, downwind and a little
// across it, rising and falling at the sway's frequency within the
// gusts passing over its entity's origin; `flutter` (with `flutter`
// set) shakes the point on a phase of its own at five times the
// frequency; and the point drops as it leans, so a stem keeps its length.
// `Sway::reach` bounds it.
fn sway(model: mat4x4<f32>, local: vec3<f32>, flutter: bool) -> vec3<f32> {
    let linear = mat3x3<f32>(model[0].xyz, model[1].xyz, model[2].xyz);
    let origin = model[3].xyz - linear * u.sway_origin.yzw;
    let scale = length(model[1].xyz);
    let h = max(local.y - u.sway.x, 0.0) * u.sway.y;
    let dir = view.wind.xy;
    let across = vec2<f32>(-dir.y, dir.x);
    // Two gust fronts, slanted differently, travelling downwind.
    let along = dot(origin.xz, dir);
    let side = dot(origin.xz, across);
    let gusts = 0.5 + 0.25 * (
        sin(view.wind_gusts.x * (along + 0.35 * side) - view.wind_gusts.z)
        + sin(view.wind_gusts.y * (along - 0.6 * side) - view.wind_gusts.w)
    );
    let strength = view.wind.z * (1.0 - view.wind.w * (1.0 - gusts));
    let phase = sway_hash(origin.xz);
    let cycles = view.wind_time.x * u.sway_origin.x;
    let lean = strength * (0.65 + 0.35 * sway_wave(cycles + phase));
    let rock = strength * 0.2 * sway_wave(cycles * 1.375 + phase * 1.7);
    let bend = u.sway.z * h * h;
    var d = vec3<f32>(0.0);
    let horizontal = bend * (lean * dir + rock * across);
    d.x = horizontal.x;
    d.z = horizontal.y;
    if (flutter && u.sway.w > 0.0) {
        let f = cycles * 5.0 + phase + dot(local, vec3<f32>(0.53, 0.37, 0.61));
        d += u.sway.w * h * strength * vec3<f32>(
            sway_wave(f), 0.5 * sway_wave(f * 1.25 + 0.3), sway_wave(f * 0.875 + 0.6)
        );
    }
    // The drop that keeps a stem's length, `lean² / 2y`, at most half
    // the lean.
    let lean_length = length(horizontal);
    let up = max(h / u.sway.y, 1e-4);
    d.y -= min(lean_length * lean_length / (2.0 * up), 0.5 * lean_length);
    return d * scale;
}
