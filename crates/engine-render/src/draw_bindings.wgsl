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
    // unrotated; z: 1 for a double-sided material (ADR-0049). w: 1 for a
    // mesh that takes no decals (ADR-0109).
    uv_rotation: vec4<f32>,
    // A `Sway` (ADR-0083), read only by pipelines built with `WIND`; all
    // zero otherwise. [base, height, bend, detail], in the placement's
    // metres (no detail on an impostor's card).
    sway: vec4<f32>,
    // x: how many of the mesh's metres a placement metre is. yzw: the
    // placement's origin in the mesh's space, negated (an impostor's card
    // is its sphere's unit space).
    sway_origin: vec4<f32>,
    // A mesh point's height in the placement: dot(xyz, p) + w.
    sway_up: vec4<f32>,
    // xyz: the bend's three frequencies, in hertz.
    sway_bend: vec4<f32>,
    // xy: the detail's two frequencies, in hertz; z: 1 / detail_reach;
    // w: 1 when each piece hangs on its own base, 0 on the stem.
    sway_detail: vec4<f32>,
    // A see-through material's (ADR-0107), zero for any other, read only
    // by the see-through pass: [transmission, ior, refraction, thickness].
    see_through: vec4<f32>,
    // rgb: what a metre of it absorbs (Beer-Lambert's coefficient).
    absorption: vec4<f32>,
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

// Wind sway (ADR-0082, ADR-0083). Pipelines that draw a `Sway`'s mesh
// while the scene has wind are built with `WIND`; every other pipeline
// compiles as if wind didn't exist, so a frame without it is what it was
// before.
override WIND: bool = false;

const SWAY_TAU: f32 = 6.2831853;

// A number in [0, 1) for a place, a few per metre: each placement's own
// phase and amplitude, from where it stands, so neighbours don't sway in
// step (and a scatter's placement sways as an entity there would).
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

// One placement in the wind now: shared by every vertex of it, so its
// parts move as one.
struct SwayPlace {
    // How hard the wind blows at its origin now, gusts and its own share
    // included: 0 to 1.
    strength: f32,
    // Its own phase, in cycles.
    seed: f32,
    // World metres per placement metre.
    to_world: f32,
};

fn sway_place(model: mat4x4<f32>) -> SwayPlace {
    let linear = mat3x3<f32>(model[0].xyz, model[1].xyz, model[2].xyz);
    let origin = model[3].xyz - linear * u.sway_origin.yzw;
    let dir = view.wind.xy;
    let across = vec2<f32>(-dir.y, dir.x);
    // Two gust fronts, slanted differently, travelling downwind.
    let along = dot(origin.xz, dir);
    let side = dot(origin.xz, across);
    let gusts = 0.5 + 0.25 * (
        sin(view.wind_gusts.x * (along + 0.35 * side) - view.wind_gusts.z)
        + sin(view.wind_gusts.y * (along - 0.6 * side) - view.wind_gusts.w)
    );
    var p: SwayPlace;
    // Each placement takes 65-100% of the wind: some stand more
    // sheltered or stiffer than others.
    let share = 0.65 + 0.35 * sway_hash(origin.xz + vec2<f32>(37.25, 11.5));
    p.strength = view.wind.z * (1.0 - view.wind.w * (1.0 - gusts)) * share;
    p.seed = sway_hash(origin.xz);
    p.to_world = length(model[1].xyz) * u.sway_origin.x;
    return p;
}

// The bend (ADR-0083): the whole placement leans downwind about its
// base, a smooth function of a point's height `y` in the placement alone,
// with one phase for all of it, so a trunk stays a smooth curve. The lean
// comes and goes as three waves at unrelated frequencies, never quite
// repeating, and rocks across the wind on the same three; the point drops
// as it leans, so a stem keeps its length. In the world's metres.
fn sway_bend(p: SwayPlace, y: f32) -> vec3<f32> {
    let up = max(y - u.sway.x, 0.0);
    let h = up / u.sway.y;
    let t = view.wind_time.x;
    let f = u.sway_bend.xyz;
    let s = p.seed;
    let lean_wave = 0.5 * sway_wave(t * f.x + s)
        + 0.3 * sway_wave(t * f.y + 2.3 * s + 0.31)
        + 0.2 * sway_wave(t * f.z + 3.7 * s + 0.67);
    let rock_wave = 0.5 * sway_wave(t * f.x + s + 0.25)
        + 0.3 * sway_wave(t * f.y + 1.9 * s + 0.83)
        + 0.2 * sway_wave(t * f.z + 2.9 * s + 0.12);
    let lean = p.strength * (0.55 + 0.45 * lean_wave);
    let rock = p.strength * 0.3 * rock_wave;
    let dir = view.wind.xy;
    let across = vec2<f32>(-dir.y, dir.x);
    let horizontal = u.sway.z * h * h * (lean * dir + rock * across);
    let l = length(horizontal);
    let drop = min(l * l / (2.0 * max(up, 1e-4)), 0.5 * l);
    return vec3<f32>(horizontal.x, -drop, horizontal.y) * p.to_world;
}

// The detail (ADR-0083): a piece (a branch, a needle card, a frond, a
// blade) moves on its own phase and amplitude, `piece`, constant over it,
// by the square of `reach`, how far the point is from what the piece
// hangs on (mesh metres): from the stem it bobs and swings downwind, from
// its own base it bends over and back like a blade. In the world's
// metres.
fn sway_piece(p: SwayPlace, reach: f32, piece: vec4<f32>) -> vec3<f32> {
    let r = reach / u.sway_origin.x;
    let w = r * u.sway_detail.z;
    let t = view.wind_time.x;
    let g = u.sway_detail.xy;
    let phase = piece.x + p.seed;
    let s1 = 0.65 * sway_wave(t * g.x + phase) + 0.35 * sway_wave(t * g.y + 1.9 * phase + 0.4);
    let s2 = 0.65 * sway_wave(t * g.x + phase + 0.3) + 0.35 * sway_wave(t * g.y + 1.3 * phase + 0.8);
    let a = u.sway.w * w * w * p.strength * piece.y;
    let dir = view.wind.xy;
    let across = vec2<f32>(-dir.y, dir.x);
    var d: vec3<f32>;
    if (u.sway_detail.w > 0.5) {
        let horizontal = a * ((0.45 + 0.45 * s1) * dir + 0.4 * s2 * across);
        let l = length(horizontal);
        let drop = min(l * l / (2.0 * max(r, 1e-4)), 0.5 * l);
        d = vec3<f32>(horizontal.x, -drop, horizontal.y);
    } else {
        let swing = a * (0.3 + 0.35 * s2) * dir;
        d = vec3<f32>(swing.x, a * 0.75 * s1, swing.y);
    }
    return d * p.to_world;
}

// How far the wind moves a point of the drawn instance `model`, `local`
// in its mesh's space, `reach` and `piece` its sway data (`SwayVertex`),
// in the world (ADR-0083). `Sway::pad` bounds it.
fn sway(model: mat4x4<f32>, local: vec3<f32>, reach: f32, piece: vec4<f32>) -> vec3<f32> {
    let p = sway_place(model);
    var d = sway_bend(p, dot(u.sway_up.xyz, local) + u.sway_up.w);
    if (u.sway.w > 0.0) {
        d += sway_piece(p, reach, piece);
    }
    return d;
}
