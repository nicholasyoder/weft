// ---------------------------------------------------------------------------
// liquid_splat.wgsl — a liquid's particles and a fall's parcels
// (liquid_sim.wgsl) as ellipsoids drawn out along their way: the nearest
// of them a pixel, and how much liquid there is behind it. Then the
// narrow-range filter (Truong & Yuksel 2018) that makes one surface of
// them and of the lake they're in. gpu/liquid_draw.rs records it.
// ---------------------------------------------------------------------------

struct Splat {
    view_proj: mat4x4<f32>,
    // xyz: the camera. w: the far plane.
    eye: vec4<f32>,
    // xyz: along the view. w: pixels a metre, a metre away.
    forward: vec4<f32>,
    right: vec4<f32>,
    up: vec4<f32>,
    // xyz: the box's node 0. w: metres a cell.
    low: vec4<f32>,
    // Nodes, and whether it's a fall's foot: 1 its parcels, 2 all of it.
    n: vec4<i32>,
    // x: metres between particles at rest. y: how much of a second they're
    // drawn out over. z: the share of an ellipsoid that's its own.
    look: vec4<f32>,
    // The part of the frame it's in: low x, y, high x, y, in pixels.
    rect: vec4<i32>,
};

@group(0) @binding(0) var<uniform> s: Splat;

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

@group(1) @binding(0) var<storage, read> parts: array<Particle>;
@group(1) @binding(1) var<storage, read> parcels: array<Parcel>;
@group(1) @binding(2) var<storage, read> ctl: array<u32>;
// The scene's depth in metres, the lake's surface included.
@group(1) @binding(4) var behind: texture_2d<f32>;

struct SplatOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) at: vec2<f32>,
    // x: its center's depth. y: how far it bulges. z: its air. w: metres
    // it's smoothed over.
    @location(1) @interpolate(flat) body: vec4<f32>,
    // Where its middle is, and how flat it lies, 1 for round.
    @location(2) @interpolate(flat) middle: vec4<f32>,
    @location(3) world: vec3<f32>,
};

fn nowhere() -> SplatOutput {
    var out: SplatOutput;
    out.clip_position = vec4<f32>(0.0, 0.0, -1.0, 1.0);
    return out;
}

fn ellipse(corner: u32, center: vec3<f32>, v: vec3<f32>, radius: f32, air: f32, smoothed: f32, drawn_out: f32) -> SplatOutput {
    let depth = dot(center - s.eye.xyz, s.forward.xyz);
    if (depth < 0.06) {
        return nowhere();
    }
    // Never finer than a pixel: it'd come and go.
    let least = 0.75 * depth / s.forward.w;
    let drawn = vec2<f32>(dot(v, s.right.xyz), dot(v, s.up.xyz));
    let speed = length(drawn);
    let way = select(vec2<f32>(0.0, 1.0), drawn / max(speed, 1e-5), speed > 1e-3);
    let long = radius + 0.5 * speed * drawn_out;
    let wide = max(radius * mix(1.0, 0.72, smoothstep(0.0, 3.0 * radius, long - radius)), least);
    let c = vec2<f32>(f32(corner & 1u), f32((corner >> 1u) & 1u)) * 2.0 - 1.0;
    let off = way * (c.y * max(long, least)) + vec2<f32>(way.y, -way.x) * (c.x * wide);
    var out: SplatOutput;
    let world = center + s.right.xyz * off.x + s.up.xyz * off.y;
    out.clip_position = s.view_proj * vec4<f32>(world, 1.0);
    out.at = c;
    out.body = vec4<f32>(depth, wide, air, smoothed);
    out.middle = vec4<f32>(center, 1.0);
    out.world = world;
    return out;
}

const CORNERS = array<u32, 6>(0u, 1u, 2u, 2u, 1u, 3u);

fn random(a: u32) -> f32 {
    var h = a * 0x8da6b343u;
    h = (h ^ (h >> 15u)) * 0x2c1b3c6du;
    h = (h ^ (h >> 12u)) * 0x297a2d39u;
    return f32((h ^ (h >> 15u)) & 0xffffffu) / 16777216.0;
}

@vertex
fn vs_particle(@builtin(vertex_index) index: u32, @builtin(instance_index) i: u32) -> SplatOutput {
    if (i >= ctl[0]) {
        return nowhere();
    }
    let q = parts[i];
    if (q.x.w == 0.0) {
        return nowhere();
    }
    let packed = unpack2x16unorm(bitcast<u32>(q.d.w));
    let crowded = packed.y * 2.0;
    let center = s.low.xyz + q.x.xyz * s.low.w;
    var radius = s.look.x * 1.25;
    var smoothed = s.look.x * 2.8;
    var at = center;
    var air = packed.x;
    if (s.look.w > 0.0) {
        // A film lies flat on what it's on, and what little is left of it
        // is no bead: it thins to nothing. In the air it's a drop, as fine
        // as it's far from the rest.
        let film = unpack2x16float(bitcast<u32>(q.c2.w)).y * (1.0 - smoothstep(0.55, 0.95, crowded));
        let some = smoothstep(0.05, 0.22, crowded);
        radius *= mix(mix(0.42, 1.0, some), 1.5 * some, film);
        if (radius < 0.0006) {
            return nowhere();
        }
        let flatness = mix(1.0, 0.1 + 0.35 * crowded, film);
        at.y -= film * (1.0 - flatness) * s.look.x * 0.5;
        var out = ellipse(
            CORNERS[index % 6u], at, q.d.xyz * (s.low.w / s.up.w) * (1.0 - film), radius, air, smoothed, s.look.y
        );
        out.middle.w = flatness;
        return out;
    }
    return ellipse(
        CORNERS[index % 6u], at, q.d.xyz * (s.low.w / s.up.w), radius, air, smoothed, s.look.y
    );
}

@vertex
fn vs_parcel(@builtin(vertex_index) index: u32, @builtin(instance_index) i: u32) -> SplatOutput {
    let q = parcels[i];
    if (q.v.w != 1.0) {
        return nowhere();
    }
    let r = random(i);
    // As it takes in air it swells and comes apart, some of it finer.
    let air = q.x.w;
    let apart = smoothstep(0.1, 0.45, air);
    let radius = mix(0.034, 0.007 + 0.022 * r * r * r, apart);
    return ellipse(
        CORNERS[index], q.x.xyz, q.v.xyz, radius, air, mix(0.085, 0.032, apart), mix(0.016, 0.034, apart)
    );
}

struct Front {
    @location(0) depth: vec4<f32>,
    // x: air. y: metres to smooth over. w: 1 for a particle.
    @location(1) body: vec4<f32>,
    @builtin(frag_depth) z: f32,
};

// How far along the view what lies flat begins at a pixel, and how thick
// it is there; less than 0 where it isn't.
fn lying(in: SplatOutput) -> vec2<f32> {
    let way = normalize(in.world - s.eye.xyz);
    let squash = vec3<f32>(1.0, 1.0 / in.middle.w, 1.0);
    let o = (s.eye.xyz - in.middle.xyz) * squash;
    let d = way * squash;
    let a = dot(d, d);
    let near = -dot(o, d) / a;
    let off = o + d * near;
    let left = in.body.y * in.body.y - dot(off, off);
    if (left < 0.0) {
        return vec2<f32>(-1.0);
    }
    let half_way = sqrt(left / a);
    return vec2<f32>((near - half_way) * dot(way, s.forward.xyz), 2.0 * half_way);
}

@fragment
fn fs_front(in: SplatOutput) -> Front {
    var depth = 0.0;
    if (in.middle.w < 0.99) {
        depth = lying(in).x;
    } else {
        let r = dot(in.at, in.at);
        if (r > 1.0) {
            discard;
        }
        depth = in.body.x - sqrt(1.0 - r) * in.body.y;
    }
    if (depth > textureLoad(behind, vec2<i32>(in.clip_position.xy), 0).r || depth < 0.05) {
        discard;
    }
    var out: Front;
    out.depth = vec4<f32>(depth, 0.0, 0.0, 1.0);
    out.body = vec4<f32>(in.body.z, in.body.w, 0.0, 1.0);
    out.z = clamp(depth / s.eye.w, 0.0, 1.0);
    return out;
}

// Half the frame's size. x: metres of it, y: times its air.
@fragment
fn fs_thickness(in: SplatOutput) -> @location(0) vec4<f32> {
    let flat_one = in.middle.w < 0.99;
    let r = dot(in.at, in.at);
    let lies = lying(in);
    if (select(r > 1.0, lies.y < 0.0, flat_one)) {
        discard;
    }
    let size = vec2<i32>(textureDimensions(behind)) - 1;
    if (in.body.x - in.body.y > textureLoad(behind, min(vec2<i32>(in.clip_position.xy * 2.0), size), 0).r) {
        discard;
    }
    let thick = select(2.0 * sqrt(max(1.0 - r, 0.0)) * in.body.y, lies.y, flat_one) * s.look.z;
    return vec4<f32>(thick, thick * in.body.z, 0.0, 0.0);
}
