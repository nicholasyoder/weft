// Impostors (ADR-0069), shared by the main module (impostor.wgsl) and the
// shadow cutout module: the hemi-octahedral grid of baked views and a
// view's frame, exactly as `engine_assets::impostor` bakes them.

// A view's `right` for the direction `d` toward the viewer: up is as close
// to +Y as `d` allows; straight down from above, right is +X.
fn impostor_right(d: vec3<f32>) -> vec3<f32> {
    let c = cross(vec3<f32>(0.0, 1.0, 0.0), d);
    if (dot(c, c) < 1e-8) {
        return vec3<f32>(1.0, 0.0, 0.0);
    }
    return normalize(c);
}

// Where the direction `d` falls on the grid of `views` x `views` views, in
// grid units (0 to views - 1). Below the horizon it's the horizon's.
fn impostor_grid(d_in: vec3<f32>, views: f32) -> vec2<f32> {
    let d = vec3<f32>(d_in.x, max(d_in.y, 0.0), d_in.z);
    let s = max(abs(d.x) + abs(d.y) + abs(d.z), 1e-6);
    let p = vec2<f32>(d.x, d.z) / s;
    let ab = vec2<f32>(p.x + p.y, p.x - p.y);
    return (ab * 0.5 + 0.5) * (views - 1.0);
}

// The direction of grid point `cell`.
fn impostor_view(cell: vec2<f32>, views: f32) -> vec3<f32> {
    let ab = cell / (views - 1.0) * 2.0 - 1.0;
    let x = (ab.x + ab.y) * 0.5;
    let z = (ab.x - ab.y) * 0.5;
    return normalize(vec3<f32>(x, 1.0 - abs(x) - abs(z), z));
}

// The atlas coordinates of the point `p` (relative to the sphere's centre,
// in radii) as grid point `cell`'s view saw it: projected onto that view,
// inside its tile.
fn impostor_uv(p: vec3<f32>, cell: vec2<f32>, views: f32, inset: f32) -> vec2<f32> {
    let d = impostor_view(cell, views);
    let right = impostor_right(d);
    let up = cross(d, right);
    let local = vec2<f32>(dot(p, right), -dot(p, up)) * 0.5 + 0.5;
    return (cell + clamp(local, vec2<f32>(inset), vec2<f32>(1.0 - inset))) / views;
}

// A baked normal (the normal atlas's red and green) back in the mesh's
// space: hemi-octahedral in the frame of the view `d` it was baked from.
fn impostor_normal(e: vec2<f32>, d: vec3<f32>) -> vec3<f32> {
    let a = e * 2.0 - 1.0;
    let x = (a.x + a.y) * 0.5;
    let y = (a.x - a.y) * 0.5;
    let right = impostor_right(d);
    let up = cross(d, right);
    return right * x + up * y + d * max(1.0 - abs(x) - abs(y), 0.0);
}

// A fixed 4x4 ordered threshold in (0, 1), as `bayer4` in pbr_fragment.wgsl.
fn impostor_bayer(p: vec2<u32>) -> f32 {
    let m = array<u32, 16>(0u, 8u, 2u, 10u, 12u, 4u, 14u, 6u, 3u, 11u, 1u, 9u, 15u, 7u, 13u, 5u);
    return (f32(m[(p.y & 3u) * 4u + (p.x & 3u)]) + 0.5) / 16.0;
}

// The direction toward the viewer in the instance's own space, and the
// card's corner in the world: `model` takes the unit sphere to the
// impostor's, `toward` is the world direction toward the viewer.
struct ImpostorCard {
    dir: vec3<f32>,
    world: vec3<f32>,
};

fn impostor_card(model: mat4x4<f32>, toward: vec3<f32>, corner: vec2<f32>) -> ImpostorCard {
    let m = mat3x3<f32>(model[0].xyz, model[1].xyz, model[2].xyz);
    var out: ImpostorCard;
    out.dir = normalize(transpose(m) * toward);
    let right = impostor_right(out.dir);
    let up = cross(out.dir, right);
    out.world = model[3].xyz + m * (right * corner.x + up * corner.y);
    return out;
}

// How far the wind moves an impostor's card corner at `world` (ADR-0083):
// as `sway_bend` moves the mesh's point at the corner's height in the
// placement, the card's unit space being its mesh's sphere, without the
// pieces' detail, which a card can't show. Its bottom stays put and its
// top leans with the mesh's top, so the far copies move with the near
// ones.
fn impostor_sway(model: mat4x4<f32>, world: vec3<f32>) -> vec3<f32> {
    let m = mat3x3<f32>(model[0].xyz, model[1].xyz, model[2].xyz);
    // The corner in the card's unit space: the model is a rotation and a
    // uniform scale.
    let local = transpose(m) * (world - model[3].xyz) / dot(model[1].xyz, model[1].xyz);
    return sway_bend(sway_place(model), dot(u.sway_up.xyz, local) + u.sway_up.w);
}
