// The surface liquid_splat.wgsl's particles and the lake make together:
// `merge`, and then `across` and `down` a few times over.
struct Splat {
    view_proj: mat4x4<f32>,
    eye: vec4<f32>,
    forward: vec4<f32>,
    right: vec4<f32>,
    up: vec4<f32>,
    low: vec4<f32>,
    n: vec4<i32>,
    look: vec4<f32>,
    rect: vec4<i32>,
};

@group(0) @binding(0) var<uniform> s: Splat;
@group(0) @binding(1) var front: texture_2d<f32>;
@group(0) @binding(2) var body: texture_2d<f32>;
// The scene's depth with the lake's surface in it, and without.
@group(0) @binding(3) var behind: texture_2d<f32>;
@group(0) @binding(4) var opaque: texture_2d<f32>;
// x: metres away, 0 for none. y: how much of it is particles.
@group(0) @binding(5) var from_surface: texture_2d<f32>;
@group(0) @binding(6) var to_surface: texture_storage_2d<rg32float, write>;

@compute @workgroup_size(8, 8)
fn merge(@builtin(global_invocation_id) id: vec3<u32>) {
    let c = vec2<i32>(id.xy) + s.rect.xy;
    if (any(c >= s.rect.zw)) {
        return;
    }
    let drawn = textureLoad(body, c, 0).w > 0.5;
    var out = vec2<f32>(0.0);
    if (drawn) {
        out = vec2<f32>(textureLoad(front, c, 0).r, 1.0);
    } else if (s.n.w > 0) {
        let lake = textureLoad(behind, c, 0).r;
        if (lake < textureLoad(opaque, c, 0).r - 0.002) {
            out = vec2<f32>(lake, 0.0);
        }
    }
    textureStore(to_surface, c, vec4<f32>(out, 0.0, 0.0));
}

// Pixels from sample to sample, of the widest.
override STRIDE: i32 = 1;

fn smoothed(c: vec2<i32>, way: vec2<i32>) -> vec2<f32> {
    let here = textureLoad(from_surface, c, 0).xy;
    if (here.x == 0.0) {
        return here;
    }
    let b = textureLoad(body, c, 0);
    // The lake by what's in it is smoothed into it.
    let reach = select(select(0.0, s.look.x * 1.2, s.n.w == 2), b.y, b.w > 0.5);
    // Wide ones first take every few pixels, and then what's between.
    let wide = min(reach * s.forward.w / here.x, 42.0);
    let pixels = min(i32(wide) / STRIDE, 14);
    if (pixels < 1) {
        return here;
    }
    // What's farther in front or behind than it reaches is another
    // surface; the same on both sides, or edges would tilt.
    let apart = -0.5 / (reach * reach * 0.6);
    var sum = vec2<f32>(here);
    var all = 1.0;
    let fall = -2.0 / f32(pixels * pixels);
    for (var i = 1; i <= pixels; i++) {
        let a = textureLoad(from_surface, c + way * (i * STRIDE), 0).xy;
        let z = textureLoad(from_surface, c - way * (i * STRIDE), 0).xy;
        // A slope's the same surface.
        let off = vec2<f32>(a.x, z.x) - here.x;
        let bend = 0.5 * (off.x + off.y);
        let tilt = 0.5 * (off.x - off.y) / f32(i * STRIDE) * s.forward.w / here.x;
        let w = exp(f32(i * i) * fall + bend * bend * apart - 0.02 * tilt * tilt)
            * step(0.001, min(a.x, z.x));
        sum += w * (a + z);
        all += 2.0 * w;
    }
    return sum / all;
}

@compute @workgroup_size(8, 8)
fn across(@builtin(global_invocation_id) id: vec3<u32>) {
    let c = vec2<i32>(id.xy) + s.rect.xy;
    if (all(c < s.rect.zw)) {
        textureStore(to_surface, c, vec4<f32>(smoothed(c, vec2<i32>(1, 0)), 0.0, 0.0));
    }
}

@compute @workgroup_size(8, 8)
fn down(@builtin(global_invocation_id) id: vec3<u32>) {
    let c = vec2<i32>(id.xy) + s.rect.xy;
    if (all(c < s.rect.zw)) {
        textureStore(to_surface, c, vec4<f32>(smoothed(c, vec2<i32>(0, 1)), 0.0, 0.0));
    }
}
