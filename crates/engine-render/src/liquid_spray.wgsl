// ---------------------------------------------------------------------------
// liquid_spray.wgsl — the drops a fall, its pool and a stream throw up
// (liquid_sim.wgsl), each by itself: too small to see into, they're as
// bright as the light round them, and drawn out as far as they go while a
// shutter is open. Appended to water.wgsl, whose light they're in.
// ---------------------------------------------------------------------------

struct Spray {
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

@group(0) @binding(21) var<uniform> spray: Spray;

struct Particle {
    x: vec4<f32>,
    d: vec4<f32>,
    c0: vec4<f32>,
    c1: vec4<f32>,
    c2: vec4<f32>,
};

struct Parcel {
    x: vec4<f32>,
    v: vec4<f32>,
};

@group(1) @binding(0) var<storage, read> spray_parts: array<Particle>;
@group(1) @binding(1) var<storage, read> spray_parcels: array<Parcel>;
@group(1) @binding(2) var<storage, read> spray_ctl: array<u32>;
@group(1) @binding(3) var<storage, read> spray_ex: array<vec4<f32>>;

struct SprayOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) at: vec2<f32>,
    @location(1) @interpolate(flat) middle: vec3<f32>,
    // How much it hides.
    @location(2) @interpolate(flat) cover: f32,
    @location(3) @interpolate(flat) long: f32,
};

fn no_spray() -> SprayOutput {
    var out: SprayOutput;
    out.clip_position = vec4<f32>(0.0, 0.0, -1.0, 1.0);
    return out;
}

const SPRAY_CORNERS = array<u32, 6>(0u, 1u, 2u, 2u, 1u, 3u);

fn spray_random(a: u32) -> f32 {
    var h = a * 0x8da6b343u;
    h = (h ^ (h >> 15u)) * 0x2c1b3c6du;
    h = (h ^ (h >> 12u)) * 0x297a2d39u;
    return f32((h ^ (h >> 15u)) & 0xffffffu) / 16777216.0;
}

fn drop_at(corner: u32, center: vec3<f32>, v: vec3<f32>, radius: f32, cover: f32) -> SprayOutput {
    let depth = dot(center - spray.eye.xyz, spray.forward.xyz);
    if (depth < 0.12) {
        return no_spray();
    }
    let pixel = depth / spray.forward.w;
    // One finer than a pixel hides as much less of it.
    let wide = max(1.3 * radius, 0.9 * pixel);
    let drawn = vec2<f32>(dot(v, spray.right.xyz), dot(v, spray.up.xyz));
    let speed = length(drawn);
    let way = select(vec2<f32>(0.0, 1.0), drawn / max(speed, 1e-5), speed > 1e-3);
    let runs = min(0.5 * speed * 0.011, 0.028);
    let c = vec2<f32>(f32(corner & 1u), f32((corner >> 1u) & 1u)) * 2.0 - 1.0;
    let off = way * (c.y * (wide + runs)) + vec2<f32>(way.y, -way.x) * (c.x * wide);
    var out: SprayOutput;
    let world = center + spray.right.xyz * off.x + spray.up.xyz * off.y;
    out.clip_position = spray.view_proj * vec4<f32>(world, 1.0);
    out.at = c;
    out.middle = center;
    out.long = (wide + runs) / wide;
    // Smeared out it's thinner, if not by as much as it's longer.
    out.cover = cover * min(radius * radius / (wide * wide), 1.0) * smoothstep(0.4, 1.9, depth) / sqrt(out.long);
    return out;
}

@vertex
fn vs_spray(@builtin(vertex_index) index: u32, @builtin(instance_index) i: u32) -> SprayOutput {
    let q = spray_parcels[i];
    if (q.v.w < 2.0) {
        return no_spray();
    }
    // Most are fine.
    let r = spray_random(i);
    var radius = 0.0020 + 0.0075 * r * r * r * r;
    if (q.v.w >= 3.0) {
        // What a stream throws off a stone is heavier.
        let s = q.v.w - 3.0;
        radius = 0.0026 + 0.0074 * s * s * s;
    }
    return drop_at(SPRAY_CORNERS[index], q.x.xyz, q.v.xyz, radius, 0.95);
}

// What's alone of the pool's own, over it.
@vertex
fn vs_spray_particle(@builtin(vertex_index) index: u32, @builtin(instance_index) i: u32) -> SprayOutput {
    if (i >= spray_ctl[0]) {
        return no_spray();
    }
    let q = spray_parts[i];
    if (q.x.w == 0.0) {
        return no_spray();
    }
    let crowded = unpack2x16unorm(bitcast<u32>(q.d.w)).y * 2.0;
    let c = vec2<i32>(round(q.x.xz));
    let center = spray.low.xyz + q.x.xyz * spray.low.w;
    let column = spray_ex[spray.n.x * spray.n.z + c.y * spray.n.x + c.x];
    let lake = spray_ex[c.y * spray.n.x + c.x];
    let over = select(max(center.y - column.x, center.y - lake.x - 0.08), 1.0, lake.x - lake.w < 0.02);
    let alone = (1.0 - smoothstep(0.06, 0.38 + 1.6 * smoothstep(0.03, 0.16, over), crowded)) * smoothstep(0.02, 0.1, over);
    if (alone < 0.12) {
        return no_spray();
    }
    let id = u32(q.c0.w * 16777216.0) * 16u + index / 6u;
    let r = vec3<f32>(spray_random(id), spray_random(id + 5051u), spray_random(id + 9001u));
    let at = center + (r - 0.5) * (spray.look.x * mix(2.5, 5.5, alone));
    return drop_at(
        SPRAY_CORNERS[index % 6u], at, q.d.xyz * (spray.low.w / spray.up.w),
        // Where many go together each is fainter: a veil of them, no lump.
        0.0018 + 0.0075 * r.x * r.y * r.z, mix(0.8, 0.4, smoothstep(0.1, 0.8, crowded)) * smoothstep(0.1, 0.4, alone)
    );
}

@fragment
fn fs_spray(in: SprayOutput) -> @location(0) vec4<f32> {
    // Round ends on a streak.
    let along = max(abs(in.at.y) * in.long - (in.long - 1.0), 0.0);
    let r = in.at.x * in.at.x + along * along;
    if (r > 1.0) {
        discard;
    }
    let a = in.cover * (1.0 - r);
    let day = daylight(in.middle, true);
    let v = normalize(water.eye.xyz - in.middle);
    // Drops send most of the sun's light on, and a little of it round.
    let toward = max(dot(-v, water.sun.xyz), 0.0);
    let sun = day.sun / max(water.sun.y, 0.2) * (0.55 + 1.6 * pow(toward, 6.0));
    let white = vec3<f32>(dot(day.sky, vec3<f32>(0.25, 0.6, 0.15)));
    // The whole sky's in each, whichever way it's seen.
    let color = apply_haze(mix(day.sky, white, 0.5) * 1.15 + sun, in.middle);
    return vec4<f32>(color * a, a);
}
